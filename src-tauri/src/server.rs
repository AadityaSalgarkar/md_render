//! Headless HTTP mode: serves the embedded SPA plus a small read-only API over
//! the documents named on the command line.

use axum::{
  body::Bytes,
  extract::{DefaultBodyLimit, Query, State},
  http::{header, HeaderMap, StatusCode, Uri},
  response::{IntoResponse, Response},
  routing::{get, post},
  Json, Router,
};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use crate::cli::{Document, WorkspaceSpec};
use crate::experiments::{self, DbSource, ExpError, SeriesRequest};
use crate::themes;
use crate::tikz;
use crate::state::{self, ServerRecord};

#[derive(RustEmbed)]
#[folder = "../dist"]
struct Assets;

/// Extensions `/api/asset` will serve. Anything else is refused, so the asset
/// route cannot be turned into a general file-read primitive.
const ASSET_EXTENSIONS: [&str; 9] = [
  "png", "jpg", "jpeg", "gif", "svg", "webp", "avif", "bmp", "ico",
];

/// One open document plus the id the frontend addresses it by. Ids are handed
/// out once and never reused, so closing a tab never renumbers the others.
struct OpenDocument {
  id: u64,
  document: Document,
}

/// What the server would like every page of a workspace to show: the tab to
/// focus and the theme to wear. Set by tooling, applied by the page on its
/// next poll. `seq` climbs on every change so a page applies each command
/// once and a reload does not replay it.
#[derive(Serialize, Default, Clone, Debug, PartialEq, Eq)]
struct ViewState {
  doc: Option<u64>,
  theme: Option<String>,
  seq: u64,
}

/// Why a view update was refused.
#[derive(Debug, PartialEq, Eq)]
enum ViewError {
  NoWorkspace,
  NoDocument,
  Nothing,
}

/// One URL namespace: `/<name>/` serves the SPA scoped to these documents.
struct Workspace {
  /// Unique URL segment, derived from the directory's name.
  name: String,
  /// Canonical directory this workspace represents.
  dir: PathBuf,
  /// The path arguments feeding this workspace, rescanned on refresh.
  sources: Vec<String>,
  documents: Vec<OpenDocument>,
  /// Paths the user closed. A rescan (refresh) leaves these closed; only an
  /// explicit re-add opens them again.
  closed: HashSet<PathBuf>,
  view: ViewState,
}

pub struct ServerState {
  workspaces: Vec<Workspace>,
  next_id: u64,
  /// Directories under which `/api/asset` may read: the union of every open
  /// document's parent, recomputed when a document closes.
  roots: HashSet<PathBuf>,
  token: String,
  /// Fired by `POST /api/shutdown`; `serve` stops when it does.
  shutdown: Arc<tokio::sync::Notify>,
}

impl ServerState {
  pub fn new(specs: Vec<WorkspaceSpec>, token: String) -> Self {
    let mut state = ServerState {
      workspaces: Vec::new(),
      next_id: 0,
      roots: HashSet::new(),
      token,
      shutdown: Arc::new(tokio::sync::Notify::new()),
    };
    state.add_workspaces(specs, true);
    state
  }

  fn shutdown_signal(&self) -> Arc<tokio::sync::Notify> {
    Arc::clone(&self.shutdown)
  }

  /// A URL segment not yet taken by another workspace, an API route, or a
  /// file bundled into the frontend. Collisions get a numeric suffix.
  fn unique_name(&self, hint: &str) -> String {
    let taken = |name: &str| {
      name == "api"
        || self.workspaces.iter().any(|ws| ws.name == name)
        || Assets::iter().any(|path| path.split('/').next().unwrap_or("") == name)
    };

    if !taken(hint) {
      return hint.to_string();
    }
    let mut n = 2;
    loop {
      let candidate = format!("{}-{}", hint, n);
      if !taken(&candidate) {
        return candidate;
      }
      n += 1;
    }
  }

  /// Merge workspace specs in: a spec whose canonical directory is already
  /// served joins that workspace, anything else becomes a new one. `explicit`
  /// marks paths the user named just now, which re-opens previously closed
  /// documents; a rescan leaves closed documents closed. Returns the
  /// documents actually added and the names of the workspaces touched.
  fn add_workspaces(
    &mut self,
    specs: Vec<WorkspaceSpec>,
    explicit: bool,
  ) -> (Vec<Document>, Vec<String>) {
    let mut added = Vec::new();
    let mut touched = Vec::new();

    for spec in specs {
      let index = match self.workspaces.iter().position(|ws| ws.dir == spec.dir) {
        Some(index) => index,
        None => {
          let name = self.unique_name(&spec.name_hint);
          self.workspaces.push(Workspace {
            name,
            dir: spec.dir.clone(),
            sources: Vec::new(),
            documents: Vec::new(),
            closed: HashSet::new(),
            view: ViewState::default(),
          });
          self.workspaces.len() - 1
        }
      };

      touched.push(self.workspaces[index].name.clone());
      for source in spec.sources {
        if !self.workspaces[index].sources.contains(&source) {
          self.workspaces[index].sources.push(source);
        }
      }

      for document in spec.documents {
        let workspace = &mut self.workspaces[index];
        if explicit {
          workspace.closed.remove(&document.path);
        } else if workspace.closed.contains(&document.path) {
          continue;
        }
        if workspace
          .documents
          .iter()
          .any(|d| d.document.path == document.path)
        {
          continue;
        }
        if let Some(parent) = document.path.parent() {
          self.roots.insert(parent.to_path_buf());
        }
        added.push(document.clone());
        workspace.documents.push(OpenDocument {
          id: self.next_id,
          document,
        });
        self.next_id += 1;
      }
    }

    (added, touched)
  }

  /// Close a tab wherever it lives. The path is tombstoned in its workspace
  /// so a refresh does not bring it back, and the asset roots shrink to what
  /// the remaining documents need — a directory shared with a still-open
  /// document stays served.
  fn remove_document(&mut self, id: u64) -> Option<Document> {
    let (ws_index, doc_index) = self.workspaces.iter().enumerate().find_map(|(w, ws)| {
      ws.documents
        .iter()
        .position(|d| d.id == id)
        .map(|i| (w, i))
    })?;

    let removed = self.workspaces[ws_index].documents.remove(doc_index);
    self.workspaces[ws_index]
      .closed
      .insert(removed.document.path.clone());
    self.recompute_roots();

    Some(removed.document)
  }

  /// Drop a whole workspace: its tabs, its tombstones and its URL. The name
  /// is free again afterwards, so opening the same directory later gets the
  /// plain name back rather than a `-2` suffix.
  fn remove_workspace(&mut self, name: &str) -> bool {
    let Some(index) = self.workspaces.iter().position(|ws| ws.name == name) else {
      return false;
    };
    self.workspaces.remove(index);
    self.recompute_roots();
    true
  }

  /// The asset roots are exactly the parents of the documents still open.
  fn recompute_roots(&mut self) {
    self.roots = self
      .workspaces
      .iter()
      .flat_map(|ws| ws.documents.iter())
      .filter_map(|d| d.document.path.parent().map(|p| p.to_path_buf()))
      .collect();
  }

  fn workspace(&self, name: &str) -> Option<&Workspace> {
    self.workspaces.iter().find(|ws| ws.name == name)
  }

  /// Point a workspace's pages at a tab and/or a theme. Fields given
  /// overwrite, fields omitted keep their value, and the sequence climbs.
  /// The tab must be one of that workspace's own.
  fn set_view(
    &mut self,
    name: &str,
    doc: Option<u64>,
    theme: Option<String>,
  ) -> Result<ViewState, ViewError> {
    if doc.is_none() && theme.is_none() {
      return Err(ViewError::Nothing);
    }
    let workspace = self
      .workspaces
      .iter_mut()
      .find(|ws| ws.name == name)
      .ok_or(ViewError::NoWorkspace)?;

    if let Some(id) = doc {
      if !workspace.documents.iter().any(|d| d.id == id) {
        return Err(ViewError::NoDocument);
      }
      workspace.view.doc = Some(id);
    }
    if let Some(theme) = theme {
      workspace.view.theme = Some(theme);
    }
    workspace.view.seq += 1;
    Ok(workspace.view.clone())
  }

  fn find_document(&self, id: u64) -> Option<Document> {
    self
      .workspaces
      .iter()
      .flat_map(|ws| ws.documents.iter())
      .find(|d| d.id == id)
      .map(|d| d.document.clone())
  }

  /// Whether `path` is one of the documents this server was asked to open.
  /// Reads and writes are limited to exactly these files — being inside a
  /// served directory is not enough.
  fn is_open_document(&self, path: &Path) -> bool {
    self
      .workspaces
      .iter()
      .any(|ws| ws.documents.iter().any(|doc| doc.document.path == path))
  }

  /// Whether `path` may be served as an asset: it must sit under a known root
  /// and carry an image extension.
  fn allows_asset(&self, path: &Path) -> bool {
    let has_image_extension = path
      .extension()
      .and_then(|ext| ext.to_str())
      .map(|ext| ASSET_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
      .unwrap_or(false);

    has_image_extension && self.roots.iter().any(|root| path.starts_with(root))
  }

  /// Whether an experiment database may be read: a database extension, and
  /// either inside the trackio directory or under a served root or workspace.
  /// `path` must already be canonical.
  fn allows_db(&self, path: &Path) -> bool {
    if !experiments::has_db_extension(path) {
      return false;
    }
    let in_trackio = experiments::trackio_dir()
      .canonicalize()
      .map(|dir| path.starts_with(dir))
      .unwrap_or(false);
    in_trackio
      || self.roots.iter().any(|root| path.starts_with(root))
      || self.workspaces.iter().any(|ws| path.starts_with(&ws.dir))
  }
}

type Shared = Arc<RwLock<ServerState>>;

#[derive(Serialize)]
struct DocumentMeta {
  id: u64,
  label: String,
  path: String,
  /// Name of the workspace the tab belongs to, so a caller listing every
  /// workspace at once can still build the tab's URL.
  workspace: String,
}

#[derive(Serialize)]
struct DocumentBody {
  id: u64,
  label: String,
  path: String,
  base_dir: String,
  content: String,
}

#[derive(Deserialize)]
struct IdQuery {
  id: u64,
  /// Workspace the caller is looking at, so responses that return the tab
  /// list stay scoped to that page.
  #[serde(default)]
  ws: Option<String>,
}

#[derive(Deserialize)]
struct PathQuery {
  path: String,
}

#[derive(Deserialize)]
struct AddDocuments {
  paths: Vec<String>,
  /// Workspace the paths must join. Without it every path goes to the
  /// workspace of its own directory, creating one if needed.
  #[serde(default)]
  ws: Option<String>,
}

#[derive(Deserialize)]
struct WriteBody {
  path: String,
  content: String,
}

/// Every mutating route carries the token the server handed to the page it
/// served. Anything that can reach the port can read, but a drive-by request
/// from another origin cannot read the token, so it cannot write.
fn authorised(headers: &HeaderMap, state: &Shared) -> bool {
  let presented = headers
    .get(header::AUTHORIZATION)
    .and_then(|value| value.to_str().ok())
    .and_then(|value| value.strip_prefix("Bearer "))
    .unwrap_or_default();

  !presented.is_empty() && presented == state.read().unwrap().token
}

/// Resolve a caller-supplied path and confirm it is an open document.
fn resolve_open_document(state: &Shared, raw: &str) -> Result<PathBuf, Response> {
  let path = PathBuf::from(raw)
    .canonicalize()
    .map_err(|_| (StatusCode::NOT_FOUND, "no such document").into_response())?;

  if !state.read().unwrap().is_open_document(&path) {
    return Err(
      (
        StatusCode::FORBIDDEN,
        "that file is not one of the served documents",
      )
        .into_response(),
    );
  }

  Ok(path)
}

/// The tab list, scoped to one workspace when a name is given.
fn documents_of(state: &Shared, workspace: Option<&str>) -> Vec<DocumentMeta> {
  state
    .read()
    .unwrap()
    .workspaces
    .iter()
    .filter(|ws| workspace.map(|name| ws.name == name).unwrap_or(true))
    .flat_map(|ws| ws.documents.iter().map(move |doc| (ws.name.as_str(), doc)))
    .map(|(name, doc)| DocumentMeta {
      id: doc.id,
      label: doc.document.label.clone(),
      path: doc.document.path.to_string_lossy().to_string(),
      workspace: name.to_string(),
    })
    .collect()
}

/// Rescan the sources feeding one workspace (or all of them) for markdown
/// added since. Each workspace rescans its own sources into itself, so a
/// refresh never creates a workspace. The disk walk happens outside the
/// write lock.
async fn rescan(state: &Shared, workspace: Option<&str>) {
  let targets: Vec<(PathBuf, String, Vec<String>)> = {
    let guard = state.read().unwrap();
    guard
      .workspaces
      .iter()
      .filter(|ws| workspace.map(|name| ws.name == name).unwrap_or(true))
      .filter(|ws| !ws.sources.is_empty())
      .map(|ws| (ws.dir.clone(), ws.name.clone(), ws.sources.clone()))
      .collect()
  };

  // Walking directories and re-downloading remote sources blocks; keep it
  // off the async workers so the server stays responsive meanwhile.
  let specs: Vec<WorkspaceSpec> = tokio::task::spawn_blocking(move || {
    targets
      .iter()
      .filter_map(|(dir, name, sources)| crate::cli::spec_for_workspace(dir, name, sources).ok())
      .collect()
  })
  .await
  .unwrap_or_default();

  if !specs.is_empty() {
    state.write().unwrap().add_workspaces(specs, false);
  }
}

async fn health() -> impl IntoResponse {
  Json(serde_json::json!({
    "app": "md-render",
    "version": env!("CARGO_PKG_VERSION"),
  }))
}

#[derive(Deserialize)]
struct ListQuery {
  /// Set by the refresh control. Rescanning on every poll would walk the
  /// directory tree every few seconds for no reason.
  #[serde(default)]
  refresh: bool,
  /// Workspace the caller is looking at; absent means everything.
  #[serde(default)]
  ws: Option<String>,
}

async fn list_files(State(state): State<Shared>, Query(query): Query<ListQuery>) -> impl IntoResponse {
  if query.refresh {
    // A rescan, not an explicit ask: closed tabs stay closed.
    rescan(&state, query.ws.as_deref()).await;
  }

  Json(documents_of(&state, query.ws.as_deref()))
}

async fn read_file(State(state): State<Shared>, Query(query): Query<IdQuery>) -> Response {
  let document = state.read().unwrap().find_document(query.id);

  let Some(document) = document else {
    return (StatusCode::NOT_FOUND, "no such document").into_response();
  };

  match std::fs::read_to_string(&document.path) {
    Ok(content) => Json(DocumentBody {
      id: query.id,
      label: document.label.clone(),
      path: document.path.to_string_lossy().to_string(),
      base_dir: document
        .path
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default(),
      content,
    })
    .into_response(),
    Err(err) => (
      StatusCode::INTERNAL_SERVER_ERROR,
      format!("could not read document: {}", err),
    )
      .into_response(),
  }
}

/// Read an open document by path. The desktop app refreshes this way, so
/// server mode needs it too for the two to behave identically.
async fn read_by_path(State(state): State<Shared>, Query(query): Query<PathQuery>) -> Response {
  let path = match resolve_open_document(&state, &query.path) {
    Ok(path) => path,
    Err(response) => return response,
  };

  match std::fs::read_to_string(&path) {
    Ok(content) => Json(serde_json::json!({ "content": content })).into_response(),
    Err(err) => (
      StatusCode::INTERNAL_SERVER_ERROR,
      format!("could not read document: {}", err),
    )
      .into_response(),
  }
}

/// Save an open document back to disk.
async fn write_by_path(
  State(state): State<Shared>,
  headers: HeaderMap,
  Json(body): Json<WriteBody>,
) -> Response {
  if !authorised(&headers, &state) {
    return (StatusCode::UNAUTHORIZED, "invalid token").into_response();
  }

  let path = match resolve_open_document(&state, &body.path) {
    Ok(path) => path,
    Err(response) => return response,
  };

  // A remote document's edit is also kept outside /tmp; see remote::save.
  match crate::remote::save(&path, &body.content) {
    Ok(saved_copy) => Json(serde_json::json!({
      "written": true,
      "saved_copy": saved_copy.map(|p| p.to_string_lossy().to_string()),
    }))
    .into_response(),
    Err(err) => (
      StatusCode::INTERNAL_SERVER_ERROR,
      format!("could not write document: {}", err),
    )
      .into_response(),
  }
}

/// Write the comment-stripped copy beside an open document, mirroring the
/// desktop export command.
async fn export_by_path(
  State(state): State<Shared>,
  headers: HeaderMap,
  Json(body): Json<WriteBody>,
) -> Response {
  if !authorised(&headers, &state) {
    return (StatusCode::UNAUTHORIZED, "invalid token").into_response();
  }

  let path = match resolve_open_document(&state, &body.path) {
    Ok(path) => path,
    Err(response) => return response,
  };

  let output = crate::export_path(&path.to_string_lossy());
  match std::fs::write(&output, body.content) {
    Ok(()) => {
      Json(serde_json::json!({ "path": output.to_string_lossy() })).into_response()
    }
    Err(err) => (
      StatusCode::INTERNAL_SERVER_ERROR,
      format!("could not export document: {}", err),
    )
      .into_response(),
  }
}

#[derive(Deserialize)]
struct TikzBody {
  source: String,
}

/// Compile a TikZ block. Needs the token: it runs TeX, which costs CPU and
/// time, so only the pages this server handed out may ask.
async fn render_tikz(State(state): State<Shared>, headers: HeaderMap, Json(body): Json<TikzBody>) -> Response {
  if !authorised(&headers, &state) {
    return (StatusCode::UNAUTHORIZED, "invalid token").into_response();
  }
  match tokio::task::spawn_blocking(move || tikz::render(&body.source)).await {
    Ok(Ok(rendered)) => Json(rendered).into_response(),
    Ok(Err(err)) => {
      let status = StatusCode::from_u16(err.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
      (status, Json(err)).into_response()
    }
    Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
  }
}

/// A rendered diagram by key. The key is a hash of the document, so the
/// answer never changes and the browser may keep it forever.
async fn cached_tikz(axum::extract::Path(file): axum::extract::Path<String>) -> Response {
  let key = file.strip_suffix(".svg").unwrap_or(&file);
  match tikz::cached_svg(key) {
    Some(svg) => (
      [
        (header::CONTENT_TYPE, "image/svg+xml"),
        (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
      ],
      svg,
    )
      .into_response(),
    None => (StatusCode::NOT_FOUND, "no such diagram").into_response(),
  }
}

/// The installed theme packages (themes.rs). Read-only and token-free, like
/// the rest of what the page needs to render.
async fn list_themes() -> Response {
  Json(themes::installed()).into_response()
}

/// A file of an installed theme package: its theme.css and the fonts and
/// images that refers to. No token, because `<link>` and `@font-face`
/// requests cannot send one; themes.rs keeps the path inside the package.
/// Not cached for long, so a reinstalled theme shows on the next reload.
async fn theme_file(axum::extract::Path((package, file)): axum::extract::Path<(String, String)>) -> Response {
  match themes::read_file(&package, &file) {
    Some(bytes) => {
      let mime = mime_guess::from_path(&file).first_or_octet_stream();
      ([(header::CONTENT_TYPE, mime.as_ref().to_string()), (header::CACHE_CONTROL, "no-cache".to_string())], bytes).into_response()
    }
    None => (StatusCode::NOT_FOUND, "no such theme file").into_response(),
  }
}

/// An experiments error as JSON with its status.
fn experiment_error(err: ExpError) -> Response {
  let status = StatusCode::from_u16(err.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
  let mut response = (status, Json(&err)).into_response();
  if err.error == "locked" {
    response
      .headers_mut()
      .insert(header::RETRY_AFTER, header::HeaderValue::from_static("2"));
  }
  response
}

/// Which database a request means: `project=` or `db=`, with `base=` (the
/// directory of the markdown file) to resolve a relative `db`.
#[derive(Deserialize)]
struct SourceQuery {
  #[serde(default)]
  project: Option<String>,
  #[serde(default)]
  db: Option<String>,
  #[serde(default)]
  base: Option<String>,
}

/// The source fields are repeated rather than flattened: flattening breaks
/// numeric fields in query strings.
#[derive(Deserialize)]
struct SeriesQuery {
  #[serde(default)]
  project: Option<String>,
  #[serde(default)]
  db: Option<String>,
  #[serde(default)]
  base: Option<String>,
  /// Comma-separated run names.
  runs: String,
  /// Comma-separated metric keys.
  keys: String,
  #[serde(default)]
  max_points: Option<usize>,
  #[serde(default)]
  if_version: Option<String>,
  #[serde(default)]
  keep_duplicate_steps: Option<bool>,
}

#[derive(Deserialize)]
struct SeriesBody {
  source: DbSource,
  #[serde(default)]
  base: Option<String>,
  #[serde(flatten)]
  request: SeriesRequest,
}

/// Resolve a source and check it against the allowlist. The base directory
/// only helps resolve a relative path; it never widens what may be read.
fn allowed_db(state: &Shared, source: &DbSource, base: Option<&str>) -> Result<PathBuf, ExpError> {
  let path = experiments::resolve_source(source, base.map(Path::new))?;
  if !state.read().unwrap().allows_db(&path) {
    return Err(ExpError::forbidden(
      format!(
        "{} is outside the served directories and the trackio directory; serve its folder, or move it under {}",
        path.display(),
        experiments::trackio_dir().display()
      ),
      &path,
    ));
  }
  Ok(path)
}

async fn experiment_projects() -> Response {
  match tokio::task::spawn_blocking(experiments::list_projects).await {
    Ok(projects) => Json(projects).into_response(),
    Err(err) => experiment_error(ExpError::bad_request(err.to_string())),
  }
}

async fn experiment_runs(State(state): State<Shared>, Query(query): Query<SourceQuery>) -> Response {
  let source = DbSource {
    project: query.project,
    db: query.db,
  };
  let result = tokio::task::spawn_blocking(move || {
    let path = allowed_db(&state, &source, query.base.as_deref())?;
    experiments::list_runs(&path)
  })
  .await;
  match result {
    Ok(Ok(runs)) => Json(runs).into_response(),
    Ok(Err(err)) => experiment_error(err),
    Err(err) => experiment_error(ExpError::bad_request(err.to_string())),
  }
}

async fn series_response(
  state: Shared,
  source: DbSource,
  base: Option<String>,
  request: SeriesRequest,
) -> Response {
  let result = tokio::task::spawn_blocking(move || {
    let path = allowed_db(&state, &source, base.as_deref())?;
    experiments::fetch_series(&path, &request)
  })
  .await;
  match result {
    Ok(Ok(series)) => Json(series).into_response(),
    Ok(Err(err)) => experiment_error(err),
    Err(err) => experiment_error(ExpError::bad_request(err.to_string())),
  }
}

async fn experiment_series(State(state): State<Shared>, Query(query): Query<SeriesQuery>) -> Response {
  let split = |text: &str| -> Vec<String> {
    text
      .split(',')
      .map(str::trim)
      .filter(|s| !s.is_empty())
      .map(String::from)
      .collect()
  };
  let request = SeriesRequest {
    runs: split(&query.runs),
    keys: split(&query.keys),
    max_points: query.max_points,
    keep_duplicate_steps: query.keep_duplicate_steps.unwrap_or(false),
    if_version: query.if_version,
  };
  let source = DbSource {
    project: query.project,
    db: query.db,
  };
  series_response(state, source, query.base, request).await
}

/// The same as the GET route, for run names holding commas or long lists.
async fn experiment_series_post(State(state): State<Shared>, Json(body): Json<SeriesBody>) -> Response {
  series_response(state, body.source, body.base, body.request).await
}

async fn read_asset(State(state): State<Shared>, Query(query): Query<PathQuery>) -> Response {
  // Canonicalise before checking: this resolves `..` and symlinks, so the
  // allowlist cannot be walked out of.
  let Ok(path) = PathBuf::from(&query.path).canonicalize() else {
    return (StatusCode::NOT_FOUND, "no such asset").into_response();
  };

  if !state.read().unwrap().allows_asset(&path) {
    return (StatusCode::FORBIDDEN, "asset outside the served directories").into_response();
  }

  match std::fs::read(&path) {
    Ok(bytes) => {
      let mime = mime_guess::from_path(&path).first_or_octet_stream();
      ([(header::CONTENT_TYPE, mime.to_string())], bytes).into_response()
    }
    Err(_) => (StatusCode::NOT_FOUND, "no such asset").into_response(),
  }
}

#[derive(Deserialize)]
struct ImageQuery {
  /// The open document the photo belongs to.
  path: String,
  /// Suggested file name; cleaned up and de-duplicated by `images::save_image`.
  name: String,
}

/// Largest photo the page may upload. The page downscales camera shots well
/// below this; the headroom is for an original kept when decoding fails.
const MAX_IMAGE_BYTES: usize = 25 * 1024 * 1024;

/// Save a photo (raw bytes as the body) into `<doc stem>.assets/` beside an
/// open document. The link to write into the document comes back.
async fn upload_image(
  State(state): State<Shared>,
  headers: HeaderMap,
  Query(query): Query<ImageQuery>,
  body: Bytes,
) -> Response {
  if !authorised(&headers, &state) {
    return (StatusCode::UNAUTHORIZED, "invalid token").into_response();
  }

  let doc = match resolve_open_document(&state, &query.path) {
    Ok(path) => path,
    Err(response) => return response,
  };

  match crate::images::save_image(&doc, &query.name, &body) {
    Ok(saved) => Json(serde_json::json!({
      "path": saved.path.to_string_lossy(),
      "relative": saved.relative,
    }))
    .into_response(),
    Err(err) => (StatusCode::BAD_REQUEST, err).into_response(),
  }
}

/// Add tabs to a running server. Guarded by the token from the state file, so
/// only processes running as the same user can widen what the server reads.
async fn add_documents(
  State(state): State<Shared>,
  headers: HeaderMap,
  Json(body): Json<AddDocuments>,
) -> Response {
  if !authorised(&headers, &state) {
    return (StatusCode::UNAUTHORIZED, "invalid token").into_response();
  }

  // Building the specs walks directories and may download a URL, so it
  // runs off the async workers and outside the write lock, as rescan does.
  let target = match body.ws.as_deref() {
    None => None,
    Some(name) => {
      let found = state
        .read()
        .unwrap()
        .workspace(name)
        .map(|ws| (ws.dir.clone(), ws.name.clone()));
      let Some(found) = found else {
        return (StatusCode::NOT_FOUND, "no such workspace").into_response();
      };
      Some(found)
    }
  };
  let paths = body.paths.clone();
  let specs = tokio::task::spawn_blocking(move || match target {
    None => crate::cli::group_workspaces(&paths),
    Some((dir, name)) => crate::cli::spec_for_workspace(&dir, &name, &paths).map(|spec| vec![spec]),
  })
  .await;
  let specs = match specs {
    Ok(Ok(specs)) => specs,
    Ok(Err(err)) => return (StatusCode::BAD_REQUEST, err.to_string()).into_response(),
    Err(err) => {
      return (
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("could not collect documents: {}", err),
      )
        .into_response()
    }
  };

  let requested: HashSet<PathBuf> = specs
    .iter()
    .flat_map(|spec| spec.documents.iter().map(|doc| doc.path.clone()))
    .collect();

  let (added, workspaces) = state.write().unwrap().add_workspaces(specs, true);
  let labels: Vec<String> = added.iter().map(|doc| doc.label.clone()).collect();
  let added_paths: HashSet<PathBuf> = added.into_iter().map(|doc| doc.path).collect();

  // Every document the request named, whether it just opened (with its fresh
  // id) or was open already, so a caller can address it either way.
  let documents: Vec<serde_json::Value> = documents_of(&state, None)
    .into_iter()
    .filter(|doc| requested.contains(Path::new(&doc.path)))
    .map(|doc| {
      let added = added_paths.contains(Path::new(&doc.path));
      serde_json::json!({
        "id": doc.id,
        "label": doc.label,
        "path": doc.path,
        "workspace": doc.workspace,
        "added": added,
      })
    })
    .collect();

  Json(serde_json::json!({
    "added": labels,
    "workspaces": workspaces,
    "documents": documents,
  }))
  .into_response()
}

/// The workspace list as the API reports it: name, directory, tab count.
fn workspaces_of(state: &Shared) -> Vec<serde_json::Value> {
  state
    .read()
    .unwrap()
    .workspaces
    .iter()
    .map(|ws| {
      serde_json::json!({
        "name": ws.name,
        "dir": ws.dir.to_string_lossy(),
        "documents": ws.documents.len(),
      })
    })
    .collect()
}

/// The workspaces this server hosts — what the root listing shows, and what
/// tooling can use to find its URL.
async fn list_workspaces(State(state): State<Shared>) -> impl IntoResponse {
  Json(workspaces_of(&state))
}

#[derive(Deserialize)]
struct NameQuery {
  name: String,
}

/// Close a workspace and every tab in it. Token-guarded like the other
/// mutations; the remaining workspaces come back so the caller need not
/// re-fetch.
async fn remove_workspace(
  State(state): State<Shared>,
  headers: HeaderMap,
  Query(query): Query<NameQuery>,
) -> Response {
  if !authorised(&headers, &state) {
    return (StatusCode::UNAUTHORIZED, "invalid token").into_response();
  }

  if !state.write().unwrap().remove_workspace(&query.name) {
    return (StatusCode::NOT_FOUND, "no such workspace").into_response();
  }

  Json(workspaces_of(&state)).into_response()
}

#[derive(Deserialize)]
struct WsQuery {
  ws: String,
}

#[derive(Deserialize)]
struct ViewBody {
  ws: String,
  #[serde(default)]
  doc: Option<u64>,
  #[serde(default)]
  theme: Option<String>,
}

/// What the workspace's pages should show. Polled by the page next to the
/// tab list, so it needs no token.
async fn get_view(State(state): State<Shared>, Query(query): Query<WsQuery>) -> Response {
  let view = state
    .read()
    .unwrap()
    .workspace(&query.ws)
    .map(|ws| ws.view.clone());
  match view {
    Some(view) => Json(view).into_response(),
    None => (StatusCode::NOT_FOUND, "no such workspace").into_response(),
  }
}

/// Focus a tab and/or switch the theme on every open page of a workspace.
async fn put_view(
  State(state): State<Shared>,
  headers: HeaderMap,
  Json(body): Json<ViewBody>,
) -> Response {
  if !authorised(&headers, &state) {
    return (StatusCode::UNAUTHORIZED, "invalid token").into_response();
  }

  let result = state
    .write()
    .unwrap()
    .set_view(&body.ws, body.doc, body.theme);
  match result {
    Ok(view) => Json(view).into_response(),
    Err(ViewError::NoWorkspace) => (StatusCode::NOT_FOUND, "no such workspace").into_response(),
    Err(ViewError::NoDocument) => {
      (StatusCode::NOT_FOUND, "no such document in that workspace").into_response()
    }
    Err(ViewError::Nothing) => {
      (StatusCode::BAD_REQUEST, "give a doc id, a theme, or both").into_response()
    }
  }
}

/// Stop the server the way ctrl-c would: in-flight requests finish, the
/// state record is removed, the process exits. Token-guarded so nothing that
/// merely reaches the port can take the documents away from the reader.
async fn shutdown(State(state): State<Shared>, headers: HeaderMap) -> Response {
  if !authorised(&headers, &state) {
    return (StatusCode::UNAUTHORIZED, "invalid token").into_response();
  }

  state.read().unwrap().shutdown_signal().notify_one();
  Json(serde_json::json!({ "stopping": true })).into_response()
}

/// Close a tab. Token-guarded like every other mutation; the updated tab list
/// comes back so the caller need not re-fetch, and the next poll from any
/// other browser window converges on the same list.
async fn remove_document(
  State(state): State<Shared>,
  headers: HeaderMap,
  Query(query): Query<IdQuery>,
) -> Response {
  if !authorised(&headers, &state) {
    return (StatusCode::UNAUTHORIZED, "invalid token").into_response();
  }

  if state.write().unwrap().remove_document(query.id).is_none() {
    return (StatusCode::NOT_FOUND, "no such document").into_response();
  }

  Json(documents_of(&state, query.ws.as_deref())).into_response()
}

/// Marker the frontend reads to know it is running against this server rather
/// than inside the desktop shell, plus the token it needs for saving. Injected
/// rather than probed so the very first render already knows which mode it is
/// in.
///
/// Handing the token to the page gives it exactly the trust already implied by
/// being able to reach the port. What it buys is that a page on another origin
/// cannot read the token, so it cannot forge a write.
pub fn inject_marker(html: &str, token: &str, workspace: &str) -> String {
  let marker = format!(
    "<script>window.__MD_RENDER_SERVER__=true;window.__MD_RENDER_TOKEN__={};window.__MD_RENDER_WORKSPACE__={}</script>",
    serde_json::to_string(token).unwrap_or_else(|_| "\"\"".to_string()),
    serde_json::to_string(workspace).unwrap_or_else(|_| "\"\"".to_string())
  );

  match html.find("</head>") {
    Some(index) => format!("{}{}{}", &html[..index], marker, &html[index..]),
    // No </head> to anchor to: prepending still runs before the app bundle.
    None => format!("{}{}", marker, html),
  }
}

fn escape_html(raw: &str) -> String {
  raw
    .replace('&', "&amp;")
    .replace('<', "&lt;")
    .replace('>', "&gt;")
    .replace('"', "&quot;")
}

/// Styles for the root listing: the documentation site's Warm Paper and
/// Midnight Ink tokens, picked by the system preference or by the theme
/// the app remembered in this browser, with no fonts to fetch — the page
/// has to work over an SSH forward with nothing else reachable.
const ROOT_STYLE: &str = r#"
:root, [data-mode="light"] {
  --bg-primary: #FAF9F5; --bg-secondary: #F2F0E9; --text-primary: #141413;
  --text-secondary: #52514E; --text-muted: #73726C; --accent: #C6613F;
  --accent-hover: #D97757; --accent-secondary: #9C4A21; --border: #E3E1D7;
  --border-strong: #D1CFC5; --code-bg: #F5F4ED; --btn-bg: #FFFFFF;
  --shadow: 0 1px 3px rgba(26,26,26,.08), 0 6px 24px -12px rgba(26,26,26,.18);
}
@media (prefers-color-scheme: dark) { :root { color-scheme: dark;
  --bg-primary: #262625; --bg-secondary: #2C2C2A; --text-primary: #F2F0E9;
  --text-secondary: #D6D3C8; --text-muted: #9C9A90; --accent: #E6906F;
  --accent-hover: #F0A88C; --accent-secondary: #E5B07E; --border: #3A3933;
  --border-strong: #4A4943; --code-bg: #34332E; --btn-bg: #2A2A28;
  --shadow: 0 1px 3px rgba(0,0,0,.4), 0 6px 24px -12px rgba(0,0,0,.6);
} }
[data-mode="dark"] { color-scheme: dark;
  --bg-primary: #262625; --bg-secondary: #2C2C2A; --text-primary: #F2F0E9;
  --text-secondary: #D6D3C8; --text-muted: #9C9A90; --accent: #E6906F;
  --accent-hover: #F0A88C; --accent-secondary: #E5B07E; --border: #3A3933;
  --border-strong: #4A4943; --code-bg: #34332E; --btn-bg: #2A2A28;
  --shadow: 0 1px 3px rgba(0,0,0,.4), 0 6px 24px -12px rgba(0,0,0,.6);
}
* { margin: 0; padding: 0; box-sizing: border-box; }
body { font-family: "Source Serif 4", "Iowan Old Style", Georgia, serif; font-size: 1.0625rem;
  line-height: 1.72; color: var(--text-primary); background: var(--bg-primary); }
main { max-width: 46rem; margin: 0 auto; padding: 4.5rem 1.5rem 5rem; }
.eyebrow, .mono, .dir, .count { font-family: "JetBrains Mono", "SFMono-Regular", Menlo, Consolas, monospace; }
.eyebrow { font-size: .72rem; letter-spacing: .22em; text-transform: uppercase; color: var(--text-muted); }
h1 { font-family: "Source Serif 4", "Iowan Old Style", Georgia, serif; font-weight: 400;
  font-size: 2.6rem; line-height: 1.1; letter-spacing: -.01em; margin: .5rem 0 .3rem; }
.ornament { color: var(--accent); font-size: .8rem; letter-spacing: .5em; margin: .8rem 0 1.4rem; }
.lede { color: var(--text-secondary); margin-bottom: 2.4rem; }
.ws { border: 1px solid var(--border); background: var(--btn-bg); box-shadow: var(--shadow);
  border-radius: 6px; padding: 1.2rem 1.4rem 1rem; margin-bottom: 1.2rem; }
.ws header { display: flex; align-items: baseline; justify-content: space-between; gap: 1rem; flex-wrap: wrap; }
.ws h2 { font-family: "Source Serif 4", "Iowan Old Style", Georgia, serif; font-weight: 400;
  font-size: 1.45rem; line-height: 1.2; }
.ws h2 a { color: var(--text-primary); text-decoration: none; border-bottom: 2px solid var(--border-strong); }
.ws h2 a:hover { color: var(--accent); border-bottom-color: var(--accent); }
.count { font-size: .78rem; color: var(--text-muted); }
.dir { display: block; font-size: .78rem; color: var(--text-muted); margin: .25rem 0 .8rem;
  overflow-wrap: anywhere; }
.tabs { list-style: none; display: flex; flex-wrap: wrap; gap: .4rem .5rem; }
.tabs a { display: inline-block; font-family: "JetBrains Mono", "SFMono-Regular", Menlo, Consolas, monospace;
  font-size: .8rem; color: var(--text-secondary); text-decoration: none;
  background: var(--code-bg); border: 1px solid var(--border); border-radius: 4px; padding: .12rem .55rem; }
.tabs a:hover { color: var(--accent); border-color: var(--accent); }
.empty { color: var(--text-muted); font-style: italic; font-size: .92rem; }
footer { margin-top: 3rem; padding-top: 1.2rem; border-top: 1px solid var(--border);
  color: var(--text-muted); font-size: .88rem; }
footer code { font-family: "JetBrains Mono", "SFMono-Regular", Menlo, Consolas, monospace; font-size: .8rem;
  background: var(--code-bg); padding: .1rem .35rem; border-radius: 3px; }
a:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
"#;

/// Picks light or dark from the mode of the theme the app stored in this
/// browser (useTheme keeps it beside the theme id), so the listing matches
/// the pages it links to, installed themes included.
const ROOT_SCRIPT: &str = r#"
(function(){try{var m=localStorage.getItem('md-render-theme-mode');
if(m!=='dark'&&m!=='light')return;
document.documentElement.setAttribute('data-mode',m);}catch(e){}})();
"#;

/// The root listing as HTML: every workspace with its directory and tabs.
/// Workspace names are restricted to `[A-Za-z0-9._-]`; everything else
/// that came from disk is escaped.
fn root_html(workspaces: &[Workspace]) -> String {
  let total: usize = workspaces.iter().map(|ws| ws.documents.len()).sum();
  let plural = |n: usize| if n == 1 { "" } else { "s" };

  let cards: String = if workspaces.is_empty() {
    "<p class=\"empty\">Nothing is being served. Add something with \
     <code>mdrender --port FILE</code>.</p>"
      .to_string()
  } else {
    workspaces
      .iter()
      .map(|ws| {
        let tabs: String = if ws.documents.is_empty() {
          "<p class=\"empty\">No open tabs.</p>".to_string()
        } else {
          let items: String = ws
            .documents
            .iter()
            .map(|doc| {
              format!(
                "<li><a href=\"/{name}/?doc={id}\">{label}</a></li>",
                name = ws.name,
                id = doc.id,
                label = escape_html(&doc.document.label)
              )
            })
            .collect();
          format!("<ul class=\"tabs\">{}</ul>", items)
        };
        format!(
          "<section class=\"ws\"><header><h2><a href=\"/{name}/\">{name}/</a></h2>\
           <span class=\"count\">{n} file{s}</span></header>\
           <span class=\"dir\">{dir}</span>{tabs}</section>",
          name = ws.name,
          n = ws.documents.len(),
          s = plural(ws.documents.len()),
          dir = escape_html(&ws.dir.to_string_lossy()),
          tabs = tabs
        )
      })
      .collect()
  };

  format!(
    "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
     <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
     <title>MD_RENDER · {n} workspace{ws_s}</title><style>{style}</style>\
     <script>{script}</script></head><body><main>\
     <div class=\"eyebrow\">MD_RENDER · serving {total} file{total_s}</div>\
     <h1>Workspaces</h1><div class=\"ornament\">◆</div>\
     <p class=\"lede\">Each directory is a workspace with its own tabs. Open one, \
     or jump straight to a document.</p>{cards}\
     <footer>Add more with <code>mdrender --port FILE|DIR|URL</code> — it lands \
     here without a restart.</footer></main></body></html>",
    n = workspaces.len(),
    ws_s = plural(workspaces.len()),
    style = ROOT_STYLE.trim(),
    script = ROOT_SCRIPT.trim(),
    total = total,
    total_s = plural(total),
    cards = cards
  )
}

/// The root: one workspace redirects straight to it; none or several show
/// the listing (with a 404 when there is nothing, so probes stay honest).
fn root_page(state: &Shared) -> Response {
  let guard = state.read().unwrap();
  if guard.workspaces.len() == 1 {
    let location = format!("/{}/", guard.workspaces[0].name);
    return (StatusCode::FOUND, [(header::LOCATION, location)]).into_response();
  }
  let status = if guard.workspaces.is_empty() {
    StatusCode::NOT_FOUND
  } else {
    StatusCode::OK
  };
  (
    status,
    [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
    root_html(&guard.workspaces),
  )
    .into_response()
}

/// Serve the built frontend out of the binary. `/<workspace>/…` serves the
/// SPA scoped to that workspace; exact bundled files (the JS/CSS under
/// `/assets/`, icons) are served as themselves; the root redirects or lists.
async fn static_handler(State(state): State<Shared>, uri: Uri) -> Response {
  let path = uri.path().trim_start_matches('/');

  if path.is_empty() || path == "index.html" {
    return root_page(&state);
  }

  if let Some(file) = Assets::get(path) {
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    return ([(header::CONTENT_TYPE, mime.to_string())], file.data).into_response();
  }

  let first = path.split('/').next().unwrap_or("");
  let known = state.read().unwrap().workspace(first).is_some();
  if known {
    let Some(file) = Assets::get("index.html") else {
      return (
        StatusCode::NOT_FOUND,
        "frontend assets are missing from this build",
      )
        .into_response();
    };
    let token = state.read().unwrap().token.clone();
    let html = inject_marker(&String::from_utf8_lossy(&file.data), &token, first);
    return ([(header::CONTENT_TYPE, "text/html")], html).into_response();
  }

  let names: Vec<String> = state
    .read()
    .unwrap()
    .workspaces
    .iter()
    .map(|ws| format!("/{}/", ws.name))
    .collect();
  (
    StatusCode::NOT_FOUND,
    format!("no such workspace; open one of: {}", names.join(" ")),
  )
    .into_response()
}

pub fn router(state: Shared) -> Router {
  Router::new()
    .route("/api/health", get(health))
    .route("/api/files", get(list_files))
    .route(
      "/api/file",
      get(read_file).put(write_by_path).delete(remove_document),
    )
    .route("/api/read", get(read_by_path))
    .route("/api/export", post(export_by_path))
    .route("/api/asset", get(read_asset))
    .route(
      "/api/image",
      post(upload_image).layer(DefaultBodyLimit::max(MAX_IMAGE_BYTES)),
    )
    .route("/api/documents", post(add_documents))
    .route("/api/view", get(get_view).put(put_view))
    .route("/api/shutdown", post(shutdown))
    .route("/api/tikz", post(render_tikz))
    .route("/api/tikz/{file}", get(cached_tikz))
    .route("/api/themes", get(list_themes))
    .route("/api/themes/{package}/{*file}", get(theme_file))
    .route("/api/experiments/projects", get(experiment_projects))
    .route("/api/experiments/runs", get(experiment_runs))
    .route(
      "/api/experiments/series",
      get(experiment_series).post(experiment_series_post),
    )
    .route(
      "/api/workspaces",
      get(list_workspaces).delete(remove_workspace),
    )
    .fallback(static_handler)
    .with_state(state)
}

/// Run the server until Ctrl-C. With `open`, the first document is handed to
/// the browser once the port is bound.
pub fn run(
  host: &str,
  port: u16,
  specs: Vec<WorkspaceSpec>,
  open: bool,
) -> Result<(), String> {
  let token = uuid::Uuid::new_v4().to_string();
  let shared: Shared = Arc::new(RwLock::new(ServerState::new(specs, token.clone())));

  let runtime = tokio::runtime::Builder::new_multi_thread()
    .enable_all()
    .build()
    .map_err(|err| format!("could not start async runtime: {}", err))?;

  let container = in_container();
  runtime.block_on(async move {
    let address = format!("{}:{}", bind_host(host, container), port);
    let listener = tokio::net::TcpListener::bind(&address)
      .await
      .map_err(|err| format!("could not bind {}: {}", address, err))?;

    if let Err(err) = state::write(&ServerRecord {
      port,
      token,
      // A container's pids are not the host's: 0 tells tools not to signal.
      pid: if container { 0 } else { std::process::id() },
    }) {
      eprintln!("warning: could not record server state: {}", err);
    }

    print_banner(host, port, &shared, open);

    let result = serve(listener, shared).await;

    state::remove(port);
    result
  })
}

/// Running in a container whose network and process ids are its own, as on
/// macOS, where Docker runs in a virtual machine. Set by
/// bin/md-render-docker; the Linux route shares the host's instead.
fn in_container() -> bool {
  std::env::var("MDRENDER_CONTAINER").map(|v| v == "1").unwrap_or(false)
}

/// Where to listen. In a container, loopback is the container's own, and a
/// port published as 127.0.0.1:PORT on the host arrives on its outer
/// interface; so listen on all of them there, while URLs, the banner and the
/// state file keep saying 127.0.0.1, which is what the host sees.
fn bind_host(host: &str, container: bool) -> &str {
  if container && host == "127.0.0.1" {
    "0.0.0.0"
  } else {
    host
  }
}

/// Serve until ctrl-c or a `POST /api/shutdown` carrying the token.
pub async fn serve(listener: tokio::net::TcpListener, shared: Shared) -> Result<(), String> {
  let stop = shared.read().unwrap().shutdown_signal();

  axum::serve(listener, router(shared))
    .with_graceful_shutdown(async move {
      tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = stop.notified() => {}
      }
    })
    .await
    .map_err(|err| format!("server error: {}", err))
}

fn print_banner(host: &str, port: u16, shared: &Shared, open: bool) {
  let guard = shared.read().unwrap();
  let total: usize = guard.workspaces.iter().map(|ws| ws.documents.len()).sum();
  println!(
    "serving {} file{} on http://{}:{}",
    total,
    if total == 1 { "" } else { "s" },
    host,
    port
  );
  for workspace in &guard.workspaces {
    println!("  http://{}:{}/{}/", host, port, workspace.name);
    for document in &workspace.documents {
      println!("    {}", document.document.label);
    }
  }
  if host != "127.0.0.1" && host != "localhost" {
    println!("warning: bound to {} — file contents are reachable from the network", host);
  }
  if open {
    let first = guard
      .workspaces
      .iter()
      .find_map(|ws| ws.documents.first().map(|doc| (ws.name.clone(), doc.id)));
    if let Some((workspace, id)) = first {
      crate::browser::announce_and_open(&crate::browser::document_url(host, port, &workspace, id));
    }
  }
  println!("(ctrl-c to stop)");
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::fs;

  fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("md-render-server-{}-{}", name, std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
  }

  fn specs_for(paths: &[PathBuf]) -> Vec<WorkspaceSpec> {
    let raw: Vec<String> = paths
      .iter()
      .map(|p| p.to_string_lossy().to_string())
      .collect();
    crate::cli::group_workspaces(&raw).unwrap()
  }

  fn all_ids(state: &ServerState) -> Vec<u64> {
    state
      .workspaces
      .iter()
      .flat_map(|ws| ws.documents.iter().map(|d| d.id))
      .collect()
  }

  fn state_with(dir: &Path) -> ServerState {
    let doc = dir.join("a.md");
    fs::write(&doc, "# a").unwrap();
    ServerState::new(specs_for(&[doc]), "token".to_string())
  }

  #[test]
  fn marker_goes_into_the_head_before_the_app_bundle() {
    let html = "<html><head><title>MD</title></head><body><script src=\"/app.js\"></script></body></html>";
    let injected = inject_marker(html, "tok", "notes");

    assert!(injected.contains("__MD_RENDER_SERVER__"));
    assert!(injected.find("__MD_RENDER_SERVER__").unwrap() < injected.find("/app.js").unwrap());
    assert!(injected.find("__MD_RENDER_SERVER__").unwrap() < injected.find("</head>").unwrap());
  }

  #[test]
  fn marker_carries_the_token_the_page_needs_for_saving() {
    let injected = inject_marker("<html><head></head></html>", "s3cret", "notes");

    assert!(injected.contains("__MD_RENDER_TOKEN__"));
    assert!(injected.contains("\"s3cret\""));
  }

  #[test]
  fn marker_carries_the_workspace_the_page_is_scoped_to() {
    let injected = inject_marker("<html><head></head></html>", "tok", "notes");

    assert!(injected.contains("__MD_RENDER_WORKSPACE__"));
    assert!(injected.contains("\"notes\""));
  }

  #[test]
  fn marker_escapes_a_token_containing_quotes() {
    // Serialised as JSON so an awkward token cannot break out of the script.
    let injected = inject_marker("<html><head></head></html>", "a\"b", "notes");

    assert!(injected.contains("\"a\\\"b\""));
  }

  #[test]
  fn marker_still_injected_without_a_head_tag() {
    assert!(inject_marker("<div>bare</div>", "tok", "ws").contains("__MD_RENDER_SERVER__"));
  }

  #[test]
  fn allows_images_beside_the_document() {
    let dir = temp_dir("allow");
    let state = state_with(&dir);

    let image = dir.join("picture.png");
    fs::write(&image, [0u8; 4]).unwrap();

    assert!(state.allows_asset(&image));
  }

  #[test]
  fn refuses_files_outside_the_served_directories() {
    let dir = temp_dir("outside");
    let state = state_with(&dir);

    // The classic traversal target, and a plausible sibling.
    assert!(!state.allows_asset(Path::new("/etc/passwd")));
    assert!(!state.allows_asset(Path::new("/tmp/elsewhere/photo.png")));
  }

  #[test]
  fn refuses_non_image_extensions_even_inside_a_served_directory() {
    let dir = temp_dir("extension");
    let state = state_with(&dir);

    // Sitting next to the document is not enough; the app only needs images.
    let secret = dir.join("id_rsa");
    fs::write(&secret, "key").unwrap();
    assert!(!state.allows_asset(&secret));

    let markdown = dir.join("a.md");
    assert!(!state.allows_asset(&markdown));
  }

  /// Minimal HTTP/1.1 client so the integration test drives a real socket.
  async fn http(addr: std::net::SocketAddr, raw: String) -> (u16, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream.write_all(raw.as_bytes()).await.unwrap();

    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();

    let text = String::from_utf8_lossy(&response).to_string();
    let mut parts = text.splitn(2, "\r\n\r\n");
    let head = parts.next().unwrap_or_default();
    let body = parts.next().unwrap_or_default().to_string();
    let status = head
      .lines()
      .next()
      .and_then(|line| line.split_whitespace().nth(1))
      .and_then(|code| code.parse::<u16>().ok())
      .unwrap_or(0);
    (status, body)
  }

  fn get(addr: std::net::SocketAddr, path: &str) -> String {
    format!(
      "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
      path, addr
    )
  }

  /// A request carrying a bearer token and an optional JSON body — the shape
  /// of every mutating call the page or a tool makes.
  fn with_token(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&str>,
  ) -> String {
    let auth = token
      .map(|t| format!("Authorization: Bearer {}\r\n", t))
      .unwrap_or_default();
    let body = body.unwrap_or("");
    format!(
      "{} {} HTTP/1.1\r\nHost: {}\r\n{}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
      method,
      path,
      addr,
      auth,
      body.len(),
      body
    )
  }

  #[test]
  fn in_a_container_loopback_binds_all_interfaces_but_others_stay() {
    assert_eq!(bind_host("127.0.0.1", true), "0.0.0.0");
    assert_eq!(bind_host("127.0.0.1", false), "127.0.0.1");
    assert_eq!(bind_host("100.71.56.104", true), "100.71.56.104");
  }

  #[test]
  fn tikz_compiles_need_the_token_and_cached_diagrams_are_immutable() {
    let dir = temp_dir("tikz");
    fs::write(dir.join("report.md"), "# report").unwrap();
    let cache = dir.join("cache");
    fs::create_dir_all(&cache).unwrap();
    let key = "0123456789abcdef0123456789abcdef";
    fs::write(cache.join(format!("{}.svg", key)), "<svg>cached</svg>").unwrap();
    std::env::set_var("MDRENDER_TIKZ_CACHE", &cache);

    let shared: Shared = Arc::new(RwLock::new(ServerState::new(
      specs_for(&[dir.join("report.md")]),
      "test-token".to_string(),
    )));
    let runtime = tokio::runtime::Builder::new_multi_thread()
      .enable_all()
      .build()
      .unwrap();
    runtime.block_on(async move {
      let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
      let addr = listener.local_addr().unwrap();
      tokio::spawn(async move {
        let _ = axum::serve(listener, router(shared)).await;
      });

      let body = "{\"source\":\"\\\\draw (0,0) -- (1,1);\"}";
      let (status, _) = http(addr, with_token(addr, "POST", "/api/tikz", None, Some(body))).await;
      assert_eq!(status, 401);
      let (status, _) = http(addr, with_token(addr, "POST", "/api/tikz", Some("wrong"), Some(body))).await;
      assert_eq!(status, 401);

      let too_big = format!("{{\"source\":\"{}\"}}", "x".repeat(tikz::MAX_SOURCE_BYTES + 1));
      let request = with_token(addr, "POST", "/api/tikz", Some("test-token"), Some(&too_big));
      let (status, body) = http(addr, request).await;
      assert_eq!(status, 413);
      assert!(body.contains("\"error\":\"too_large\""));

      let raw = format!(
        "GET /api/tikz/{}.svg HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
        key, addr
      );
      let response = {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream.write_all(raw.as_bytes()).await.unwrap();
        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).await.unwrap();
        String::from_utf8_lossy(&bytes).to_string()
      };
      assert!(response.starts_with("HTTP/1.1 200"));
      assert!(response.to_ascii_lowercase().contains("content-type: image/svg+xml"));
      assert!(response.contains("immutable"));
      assert!(response.ends_with("<svg>cached</svg>"));

      let (status, _) = http(addr, get(addr, "/api/tikz/ffffffffffffffffffffffffffffffff.svg")).await;
      assert_eq!(status, 404);
      let (status, _) = http(addr, get(addr, "/api/tikz/..%2F..%2Fetc%2Fpasswd")).await;
      assert_eq!(status, 404);
    });
  }

  #[test]
  fn experiment_databases_are_read_only_beside_documents_or_in_trackio() {
    let dir = temp_dir("experiments");
    let served = dir.join("served");
    let elsewhere = dir.join("elsewhere");
    let trackio = dir.join("trackio");
    for d in [&served, &elsewhere, &trackio] {
      fs::create_dir_all(d).unwrap();
    }
    fs::write(served.join("report.md"), "# report").unwrap();
    experiments::fixture::standard(&served.join("runs.db"), 2, false);
    experiments::fixture::standard(&elsewhere.join("hidden.db"), 2, false);
    experiments::fixture::standard(&trackio.join("demo.db"), 1, false);
    fs::write(served.join("notes.txt"), "not a database").unwrap();
    std::env::set_var("TRACKIO_DIR", &trackio);

    let shared: Shared = Arc::new(RwLock::new(ServerState::new(
      specs_for(&[served.join("report.md")]),
      "test-token".to_string(),
    )));
    let runtime = tokio::runtime::Builder::new_multi_thread()
      .enable_all()
      .build()
      .unwrap();
    let base = urlencoding::encode(&served.to_string_lossy()).to_string();
    let hidden = urlencoding::encode(&elsewhere.join("hidden.db").to_string_lossy()).to_string();
    let notes = urlencoding::encode(&served.join("notes.txt").to_string_lossy()).to_string();
    runtime.block_on(async move {
      let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
      let addr = listener.local_addr().unwrap();
      tokio::spawn(async move {
        let _ = axum::serve(listener, router(shared)).await;
      });

      // A relative db beside the open document.
      let runs_path = format!("/api/experiments/runs?db=runs.db&base={}", base);
      let (status, body) = http(addr, get(addr, &runs_path)).await;
      assert_eq!(status, 200, "{}", body);
      let runs: serde_json::Value = serde_json::from_str(&body).unwrap();
      assert_eq!(runs["schema"], 2);
      assert_eq!(runs["runs"][0]["name"], "exp_1");
      assert_eq!(runs["runs"][0]["config"]["model.arch"], "conv");

      // A project in the trackio directory, schema 1.
      let (status, body) = http(addr, get(addr, "/api/experiments/runs?project=demo")).await;
      assert_eq!(status, 200, "{}", body);
      assert!(body.contains("\"schema\":1"));
      let (status, body) = http(addr, get(addr, "/api/experiments/projects")).await;
      assert_eq!(status, 200);
      assert!(body.contains("\"name\":\"demo\""));

      // Outside every root, and a non-database beside the document.
      let outside = format!("/api/experiments/runs?db={}", hidden);
      let (status, body) = http(addr, get(addr, &outside)).await;
      assert_eq!(status, 403);
      assert!(body.contains("\"error\":\"forbidden\""));
      let not_db = format!("/api/experiments/runs?db={}", notes);
      let (status, _) = http(addr, get(addr, &not_db)).await;
      assert_eq!(status, 403);

      // Bad sources.
      let (status, body) = http(addr, get(addr, "/api/experiments/runs?project=nope")).await;
      assert_eq!(status, 404);
      assert!(body.contains("not_found"));
      let both = "/api/experiments/runs?project=demo&db=x.db";
      let (status, _) = http(addr, get(addr, both)).await;
      assert_eq!(status, 400);

      // Series, downsampled, then unchanged for the same version.
      let path = format!(
        "/api/experiments/series?db=runs.db&base={}&runs=exp_1,exp_2&keys=train/loss/ce&max_points=3",
        base
      );
      let (status, body) = http(addr, get(addr, &path)).await;
      assert_eq!(status, 200, "{}", body);
      let series: serde_json::Value = serde_json::from_str(&body).unwrap();
      assert_eq!(series["series"].as_array().unwrap().len(), 2);
      assert_eq!(series["series"][0]["points"].as_array().unwrap().len(), 3);
      assert_eq!(series["series"][0]["summary"]["min"], 1.0);
      let version = series["version"].as_str().unwrap().to_string();
      let again = format!("{}&if_version={}", path, urlencoding::encode(&version));
      let (status, body) = http(addr, get(addr, &again)).await;
      assert_eq!(status, 200);
      assert!(body.contains("\"unchanged\":true"));

      // The POST form takes names with commas.
      let payload = format!(
        "{{\"source\":{{\"db\":\"runs.db\"}},\"base\":{},\"runs\":[\"exp_2\"],\"keys\":[\"val/loss/ce\"],\"max_points\":0}}",
        serde_json::to_string(&served.to_string_lossy()).unwrap()
      );
      let request = with_token(addr, "POST", "/api/experiments/series", None, Some(&payload));
      let (status, body) = http(addr, request).await;
      assert_eq!(status, 200, "{}", body);
      let series: serde_json::Value = serde_json::from_str(&body).unwrap();
      assert_eq!(series["series"][0]["n_nonfinite"], 1);
      assert_eq!(series["series"][0]["points"].as_array().unwrap().len(), 0);
    });
  }

  #[test]
  fn serves_documents_and_refuses_anything_outside_them() {
    let dir = temp_dir("http");
    fs::write(dir.join("a.md"), "# hello from disk").unwrap();
    fs::write(dir.join("pic.png"), [0x89, 0x50, 0x4e, 0x47]).unwrap();
    fs::write(dir.join("secret.key"), "private").unwrap();

    let outside = temp_dir("http-outside");
    let outside_image = outside.join("other.png");
    fs::write(&outside_image, [0u8; 4]).unwrap();

    let second = dir.join("b.md");
    fs::write(&second, "# second").unwrap();

    let shared: Shared = Arc::new(RwLock::new(ServerState::new(
      specs_for(&[dir.join("a.md")]),
      "test-token".to_string(),
    )));

    let runtime = tokio::runtime::Builder::new_multi_thread()
      .enable_all()
      .build()
      .unwrap();

    runtime.block_on(async move {
      let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
      let addr = listener.local_addr().unwrap();
      tokio::spawn(async move {
        let _ = axum::serve(listener, router(shared)).await;
      });

      // Identifies itself, which is how a second invocation finds this server.
      let (status, body) = http(addr, get(addr, "/api/health")).await;
      assert_eq!(status, 200);
      assert!(body.contains("md-render"));

      let (status, body) = http(addr, get(addr, "/api/files")).await;
      assert_eq!(status, 200);
      assert!(body.contains("a.md"));

      // Document content comes back by opaque id, never by caller-supplied path.
      let (status, body) = http(addr, get(addr, "/api/file?id=0")).await;
      assert_eq!(status, 200);
      assert!(body.contains("hello from disk"));

      let (status, _) = http(addr, get(addr, "/api/file?id=99")).await;
      assert_eq!(status, 404);

      // An image beside the document is fine.
      let allowed = format!("/api/asset?path={}", dir.join("pic.png").display());
      let (status, _) = http(addr, get(addr, &allowed)).await;
      assert_eq!(status, 200);

      // The classic traversal target, a non-image sibling, and an image in an
      // unrelated directory are all refused.
      for path in [
        "/etc/passwd".to_string(),
        dir.join("secret.key").display().to_string(),
        outside_image.display().to_string(),
      ] {
        let (status, _) = http(addr, get(addr, &format!("/api/asset?path={}", path))).await;
        assert!(
          status == 403 || status == 404,
          "expected {} to be refused, got {}",
          path,
          status
        );
      }

      // Adding a tab requires the token.
      let body = serde_json::json!({ "paths": [second.display().to_string()] }).to_string();
      let unauthorised = format!(
        "POST /api/documents HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        addr,
        body.len(),
        body
      );
      let (status, _) = http(addr, unauthorised).await;
      assert_eq!(status, 401);

      let authorised = format!(
        "POST /api/documents HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer test-token\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        addr,
        body.len(),
        body
      );
      let (status, response) = http(addr, authorised).await;
      assert_eq!(status, 200);
      assert!(response.contains("b.md"));

      // The new document shows up as a tab, which is what the browser polls for.
      let (_, files) = http(addr, get(addr, "/api/files")).await;
      assert!(files.contains("b.md"));
    });
  }

  #[test]
  fn refreshing_picks_up_markdown_added_to_a_served_directory() {
    let dir = temp_dir("refresh");
    fs::write(dir.join("first.md"), "# first").unwrap();

    let sources = vec![dir.to_string_lossy().to_string()];
    let shared: Shared = Arc::new(RwLock::new(ServerState::new(
      crate::cli::group_workspaces(&sources).unwrap(),
      "refresh-token".to_string(),
    )));

    let runtime = tokio::runtime::Builder::new_multi_thread()
      .enable_all()
      .build()
      .unwrap();

    runtime.block_on(async move {
      let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
      let addr = listener.local_addr().unwrap();
      tokio::spawn(async move {
        let _ = axum::serve(listener, router(shared)).await;
      });

      let (_, before) = http(addr, get(addr, "/api/files")).await;
      assert!(before.contains("first.md"));
      assert!(!before.contains("second.md"));

      // Something drops a new document into the directory after launch.
      fs::write(dir.join("second.md"), "# second").unwrap();

      // A plain list does not rescan, so the poll stays cheap.
      let (_, unrefreshed) = http(addr, get(addr, "/api/files")).await;
      assert!(!unrefreshed.contains("second.md"));

      // Asking for a refresh finds it.
      let (status, refreshed) = http(addr, get(addr, "/api/files?refresh=true")).await;
      assert_eq!(status, 200);
      assert!(refreshed.contains("second.md"));
      assert!(refreshed.contains("first.md"));
    });
  }

  #[test]
  fn saves_open_documents_and_refuses_everything_else() {
    let dir = temp_dir("write");
    let doc = dir.join("a.md");
    fs::write(&doc, "# before").unwrap();

    let outsider = dir.join("not-open.md");
    fs::write(&outsider, "# untouched").unwrap();

    let shared: Shared = Arc::new(RwLock::new(ServerState::new(
      specs_for(&[doc.clone()]),
      "write-token".to_string(),
    )));

    let runtime = tokio::runtime::Builder::new_multi_thread()
      .enable_all()
      .build()
      .unwrap();

    runtime.block_on(async move {
      let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
      let addr = listener.local_addr().unwrap();
      tokio::spawn(async move {
        let _ = axum::serve(listener, router(shared)).await;
      });

      let put = |path: &Path, content: &str, token: Option<&str>| {
        let body =
          serde_json::json!({ "path": path.display().to_string(), "content": content }).to_string();
        let auth = token
          .map(|t| format!("Authorization: Bearer {}\r\n", t))
          .unwrap_or_default();
        format!(
          "PUT /api/file HTTP/1.1\r\nHost: {}\r\n{}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
          addr,
          auth,
          body.len(),
          body
        )
      };

      // No token: refused, and the file on disk is untouched.
      let (status, _) = http(addr, put(&doc, "# forged", None)).await;
      assert_eq!(status, 401);
      assert_eq!(fs::read_to_string(&doc).unwrap(), "# before");

      // Wrong token: same.
      let (status, _) = http(addr, put(&doc, "# forged", Some("nope"))).await;
      assert_eq!(status, 401);
      assert_eq!(fs::read_to_string(&doc).unwrap(), "# before");

      // With the token, the save lands.
      let (status, _) = http(addr, put(&doc, "# after", Some("write-token"))).await;
      assert_eq!(status, 200);
      assert_eq!(fs::read_to_string(&doc).unwrap(), "# after");

      // A file that is not an open document cannot be written even with the
      // token — being next to one is not enough.
      let (status, _) = http(addr, put(&outsider, "# hijacked", Some("write-token"))).await;
      assert_eq!(status, 403);
      assert_eq!(fs::read_to_string(&outsider).unwrap(), "# untouched");

      // Reading back by path works, mirroring how the desktop app refreshes.
      let (status, body) = http(
        addr,
        get(addr, &format!("/api/read?path={}", doc.display())),
      )
      .await;
      assert_eq!(status, 200);
      assert!(body.contains("# after"));

      // And reading a non-document by path is refused too.
      let (status, _) = http(
        addr,
        get(addr, &format!("/api/read?path={}", outsider.display())),
      )
      .await;
      assert_eq!(status, 403);

      // Export writes the clean copy beside the document.
      let export_body =
        serde_json::json!({ "path": doc.display().to_string(), "content": "# clean" }).to_string();
      let export = format!(
        "POST /api/export HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer write-token\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        addr,
        export_body.len(),
        export_body
      );
      let (status, response) = http(addr, export).await;
      assert_eq!(status, 200);
      assert!(response.contains("a.clean.md"));
      assert_eq!(fs::read_to_string(dir.join("a.clean.md")).unwrap(), "# clean");
    });
  }

  #[test]
  fn adding_a_document_widens_the_roots_and_skips_duplicates() {
    let dir = temp_dir("add");
    let mut state = state_with(&dir);

    let other_dir = temp_dir("add-other");
    let other = other_dir.join("b.md");
    fs::write(&other, "# b").unwrap();

    let (added, touched) = state.add_workspaces(specs_for(&[other.clone()]), true);
    assert_eq!(added.len(), 1);
    assert_eq!(touched.len(), 1);
    assert_eq!(state.workspaces.len(), 2);

    let image = other_dir.join("shot.png");
    fs::write(&image, [0u8; 4]).unwrap();
    assert!(state.allows_asset(&image));

    // Adding the same path again is a no-op for documents.
    let (repeat, _) = state.add_workspaces(specs_for(&[other]), true);
    assert!(repeat.is_empty());
    assert_eq!(all_ids(&state).len(), 2);
  }

  #[test]
  fn removing_a_document_keeps_the_other_ids_stable() {
    let dir = temp_dir("remove-ids");
    for name in ["a.md", "b.md", "c.md"] {
      fs::write(dir.join(name), "# doc").unwrap();
    }
    let mut state = ServerState::new(specs_for(&[dir]), "token".to_string());

    assert_eq!(all_ids(&state), vec![0, 1, 2]);

    assert!(state.remove_document(1).is_some());

    // No renumbering: the frontend's active id and ?doc= URL stay valid.
    assert_eq!(all_ids(&state), vec![0, 2]);
    assert!(state.remove_document(1).is_none());
  }

  #[test]
  fn removing_a_document_closes_writes_but_keeps_a_shared_root_served() {
    let dir = temp_dir("remove-roots");
    let a = dir.join("a.md");
    let b = dir.join("b.md");
    fs::write(&a, "# a").unwrap();
    fs::write(&b, "# b").unwrap();

    let lone_dir = temp_dir("remove-roots-lone");
    let lone = lone_dir.join("c.md");
    fs::write(&lone, "# c").unwrap();

    let image = dir.join("pic.png");
    let lone_image = lone_dir.join("pic.png");
    fs::write(&image, [0u8; 4]).unwrap();
    fs::write(&lone_image, [0u8; 4]).unwrap();

    let mut state = ServerState::new(
      specs_for(&[a.clone(), b.clone(), lone.clone()]),
      "token".to_string(),
    );
    assert!(state.allows_asset(&lone_image));

    // Closing a.md: its file is no longer writable, but b.md still lives in
    // the same directory, so images beside it stay served.
    assert!(state.remove_document(0).is_some());
    assert!(!state.is_open_document(&a));
    assert!(state.is_open_document(&b));
    assert!(state.allows_asset(&image));

    // Closing c.md: nothing else lives in its directory, so the asset root
    // goes away with it.
    assert!(state.remove_document(2).is_some());
    assert!(!state.allows_asset(&lone_image));
    assert!(state.allows_asset(&image));
  }

  #[test]
  fn a_rescan_does_not_resurrect_a_closed_document_but_an_explicit_add_does() {
    let dir = temp_dir("remove-rescan");
    let closed_path = dir.join("a.md");
    fs::write(&closed_path, "# a").unwrap();
    fs::write(dir.join("b.md"), "# b").unwrap();

    let mut state = ServerState::new(specs_for(&[dir.clone()]), "token".to_string());

    // a.md sorts first, so it holds id 0.
    assert!(state.remove_document(0).is_some());

    // The refresh path finds the same files on disk again.
    let (added, _) = state.add_workspaces(specs_for(&[dir]), false);
    assert!(added.is_empty());
    assert_eq!(all_ids(&state), vec![1]);

    // Naming the file again (a new `mdrender --port a.md`) re-opens it under
    // a fresh id — never a recycled one — in the same workspace.
    let (reopened, _) = state.add_workspaces(specs_for(&[closed_path]), true);
    assert_eq!(reopened.len(), 1);
    assert_eq!(state.workspaces.len(), 1);
    assert_eq!(all_ids(&state), vec![1, 2]);
  }

  #[test]
  fn file_list_names_the_workspace_of_each_document() {
    let base = temp_dir("ws-name");
    let notes = base.join("notes");
    let docs = base.join("docs");
    fs::create_dir_all(&notes).unwrap();
    fs::create_dir_all(&docs).unwrap();
    fs::write(notes.join("a.md"), "# a").unwrap();
    fs::write(docs.join("b.md"), "# b").unwrap();

    let shared: Shared = Arc::new(RwLock::new(ServerState::new(
      specs_for(&[notes, docs]),
      "token".to_string(),
    )));

    // Listing everything still says where each tab lives, so a caller can
    // build its URL without a request per workspace.
    let all = documents_of(&shared, None);
    let names: Vec<(&str, &str)> = all
      .iter()
      .map(|doc| (doc.label.as_str(), doc.workspace.as_str()))
      .collect();
    assert_eq!(names, vec![("a.md", "notes"), ("b.md", "docs")]);

    // Scoping to one workspace keeps the field on the entries that remain.
    let scoped = documents_of(&shared, Some("docs"));
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0].workspace, "docs");
  }

  #[test]
  fn removing_a_workspace_frees_its_name_and_its_asset_roots() {
    let base = temp_dir("remove-ws");
    let notes = base.join("notes");
    let docs = base.join("docs");
    fs::create_dir_all(&notes).unwrap();
    fs::create_dir_all(&docs).unwrap();
    fs::write(notes.join("a.md"), "# a").unwrap();
    fs::write(docs.join("b.md"), "# b").unwrap();
    let notes_image = notes.join("pic.png");
    fs::write(&notes_image, [0u8; 4]).unwrap();

    let mut state = ServerState::new(specs_for(&[notes.clone(), docs]), "token".to_string());
    assert!(state.allows_asset(&notes_image));

    assert!(state.remove_workspace("notes"));

    // The workspace, its tabs and its asset root are gone; the other one is
    // untouched and keeps its id.
    assert!(state.workspace("notes").is_none());
    assert!(!state.allows_asset(&notes_image));
    assert_eq!(all_ids(&state), vec![1]);

    // Opening the same directory again gets the plain name back, not notes-2.
    let (added, touched) = state.add_workspaces(specs_for(&[notes]), true);
    assert_eq!(added.len(), 1);
    assert_eq!(touched, vec!["notes".to_string()]);
    // Under a fresh id: ids are never recycled, even across a workspace close.
    assert_eq!(all_ids(&state), vec![1, 2]);
  }

  #[test]
  fn removing_an_unknown_workspace_is_a_no_op() {
    let dir = temp_dir("remove-ws-unknown");
    let mut state = state_with(&dir);

    assert!(!state.remove_workspace("nowhere"));
    assert_eq!(state.workspaces.len(), 1);
    assert_eq!(all_ids(&state), vec![0]);
  }

  #[test]
  fn a_workspace_can_be_closed_over_http_and_its_page_turns_404() {
    let base = temp_dir("remove-ws-http");
    let notes = base.join("notes");
    let docs = base.join("docs");
    fs::create_dir_all(&notes).unwrap();
    fs::create_dir_all(&docs).unwrap();
    fs::write(notes.join("a.md"), "# a").unwrap();
    fs::write(docs.join("b.md"), "# b").unwrap();

    let shared: Shared = Arc::new(RwLock::new(ServerState::new(
      specs_for(&[notes, docs]),
      "test-token".to_string(),
    )));

    let runtime = tokio::runtime::Builder::new_multi_thread()
      .enable_all()
      .build()
      .unwrap();

    runtime.block_on(async move {
      let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
      let addr = listener.local_addr().unwrap();
      tokio::spawn(async move {
        let _ = axum::serve(listener, router(shared)).await;
      });

      // Closing needs the token, like every other mutation.
      let (status, _) = http(addr, with_token(addr, "DELETE", "/api/workspaces?name=notes", None, None)).await;
      assert_eq!(status, 401);
      let (status, _) = http(addr, get(addr, "/notes/")).await;
      assert_eq!(status, 200);

      let (status, _) = http(addr, with_token(addr, "DELETE", "/api/workspaces?name=nowhere", Some("test-token"), None)).await;
      assert_eq!(status, 404);

      let (status, body) = http(addr, with_token(addr, "DELETE", "/api/workspaces?name=notes", Some("test-token"), None)).await;
      assert_eq!(status, 200);
      // The remaining list comes back, so the caller need not re-fetch.
      assert!(body.contains("\"docs\""));
      assert!(!body.contains("\"notes\""));

      // Its page and its tabs are gone; the other workspace still serves.
      let (status, _) = http(addr, get(addr, "/notes/")).await;
      assert_eq!(status, 404);
      let (_, files) = http(addr, get(addr, "/api/files")).await;
      assert!(!files.contains("a.md"));
      assert!(files.contains("b.md"));
    });
  }

  #[test]
  fn a_file_added_with_a_workspace_name_is_labelled_relative_to_that_directory() {
    let dir = temp_dir("ws-add");
    let nested = dir.join("nested");
    fs::create_dir_all(&nested).unwrap();
    fs::write(dir.join("a.md"), "# a").unwrap();
    let deep = nested.join("c.md");
    fs::write(&deep, "# c").unwrap();

    let mut state = ServerState::new(specs_for(&[dir.clone()]), "token".to_string());
    // a.md sorts before nested/c.md.
    assert_eq!(all_ids(&state), vec![0, 1]);
    assert!(state.remove_document(1).is_some());

    // Naming the nested file for its workspace re-opens it there, under its
    // old label and a fresh id — no `nested` workspace appears.
    let spec = crate::cli::spec_for_workspace(&dir, "ws-add", &[deep.to_string_lossy().to_string()]).unwrap();
    let (added, touched) = state.add_workspaces(vec![spec], true);
    assert_eq!(added.len(), 1);
    assert_eq!(added[0].label, "nested/c.md");
    assert_eq!(state.workspaces.len(), 1);
    assert_eq!(touched, vec![state.workspaces[0].name.clone()]);
    assert_eq!(all_ids(&state), vec![0, 2]);
  }

  #[test]
  fn a_rescan_never_creates_a_workspace_from_a_nested_source() {
    let dir = temp_dir("ws-rescan-nested");
    let nested = dir.join("nested");
    fs::create_dir_all(&nested).unwrap();
    fs::write(dir.join("a.md"), "# a").unwrap();
    let deep = nested.join("c.md");
    fs::write(&deep, "# c").unwrap();

    let shared: Shared = Arc::new(RwLock::new(ServerState::new(
      specs_for(&[dir.clone()]),
      "token".to_string(),
    )));
    // The nested file becomes a source of the directory's workspace.
    {
      let spec = crate::cli::spec_for_workspace(&dir, "x", &[deep.to_string_lossy().to_string()]).unwrap();
      shared.write().unwrap().add_workspaces(vec![spec], true);
    }

    fs::write(nested.join("later.md"), "# later").unwrap();
    tokio::runtime::Builder::new_multi_thread()
      .enable_all()
      .build()
      .unwrap()
      .block_on(rescan(&shared, None));

    let guard = shared.read().unwrap();
    assert_eq!(guard.workspaces.len(), 1);
    let labels: Vec<&str> = guard.workspaces[0]
      .documents
      .iter()
      .map(|d| d.document.label.as_str())
      .collect();
    assert_eq!(labels, vec!["a.md", "nested/c.md", "nested/later.md"]);
  }

  #[test]
  fn adding_to_a_named_workspace_over_http_refuses_outsiders_and_returns_ids() {
    let base = temp_dir("ws-add-http");
    let docs = base.join("docs");
    let nested = docs.join("nested");
    let other = base.join("other");
    fs::create_dir_all(&nested).unwrap();
    fs::create_dir_all(&other).unwrap();
    fs::write(docs.join("a.md"), "# a").unwrap();
    let deep = nested.join("c.md");
    fs::write(&deep, "# c").unwrap();
    let far = other.join("far.md");
    fs::write(&far, "# far").unwrap();

    let shared: Shared = Arc::new(RwLock::new(ServerState::new(
      specs_for(&[docs.join("a.md")]),
      "test-token".to_string(),
    )));

    let runtime = tokio::runtime::Builder::new_multi_thread()
      .enable_all()
      .build()
      .unwrap();

    runtime.block_on(async move {
      let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
      let addr = listener.local_addr().unwrap();
      tokio::spawn(async move {
        let _ = axum::serve(listener, router(shared)).await;
      });

      let post = |body: String| with_token(addr, "POST", "/api/documents", Some("test-token"), Some(&body));

      // Unknown workspace.
      let body = serde_json::json!({ "paths": [deep.display().to_string()], "ws": "nowhere" }).to_string();
      let (status, _) = http(addr, post(body)).await;
      assert_eq!(status, 404);

      // A path outside the workspace's directory is refused, not misplaced.
      let body = serde_json::json!({ "paths": [far.display().to_string()], "ws": "docs" }).to_string();
      let (status, text) = http(addr, post(body)).await;
      assert_eq!(status, 400);
      assert!(text.contains("outside the workspace"));
      let (_, workspaces) = http(addr, get(addr, "/api/workspaces")).await;
      assert!(!workspaces.contains("\"other\""));

      // A nested file joins under its relative label, and the response names
      // the entry with its id so the caller can address it at once.
      let body = serde_json::json!({ "paths": [deep.display().to_string()], "ws": "docs" }).to_string();
      let (status, text) = http(addr, post(body)).await;
      assert_eq!(status, 200);
      let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
      assert_eq!(parsed["workspaces"], serde_json::json!(["docs"]));
      assert_eq!(parsed["documents"][0]["label"], "nested/c.md");
      assert_eq!(parsed["documents"][0]["workspace"], "docs");
      assert_eq!(parsed["documents"][0]["id"], 1);

      assert_eq!(parsed["documents"][0]["added"], true);

      // Adding it again reports nothing new, but still says where it is.
      let body = serde_json::json!({ "paths": [deep.display().to_string()], "ws": "docs" }).to_string();
      let (_, text) = http(addr, post(body)).await;
      let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
      assert_eq!(parsed["added"], serde_json::json!([]));
      assert_eq!(parsed["documents"][0]["id"], 1);
      assert_eq!(parsed["documents"][0]["added"], false);
    });
  }

  #[test]
  fn the_shutdown_route_needs_the_token_and_then_stops_the_server() {
    let dir = temp_dir("shutdown");
    fs::write(dir.join("a.md"), "# a").unwrap();

    let shared: Shared = Arc::new(RwLock::new(ServerState::new(
      specs_for(&[dir.join("a.md")]),
      "test-token".to_string(),
    )));

    let runtime = tokio::runtime::Builder::new_multi_thread()
      .enable_all()
      .build()
      .unwrap();

    runtime.block_on(async move {
      let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
      let addr = listener.local_addr().unwrap();
      let server = tokio::spawn(serve(listener, shared));

      // Without the token the server keeps going.
      let (status, _) = http(addr, with_token(addr, "POST", "/api/shutdown", None, None)).await;
      assert_eq!(status, 401);
      let (status, _) = http(addr, get(addr, "/api/health")).await;
      assert_eq!(status, 200);

      let (status, body) = http(addr, with_token(addr, "POST", "/api/shutdown", Some("test-token"), None)).await;
      assert_eq!(status, 200);
      assert!(body.contains("\"stopping\":true"));

      // The serve future resolves cleanly, and the port stops answering.
      let finished = tokio::time::timeout(std::time::Duration::from_secs(5), server)
        .await
        .expect("server should stop within five seconds")
        .expect("serve task should not panic");
      assert!(finished.is_ok());
      assert!(tokio::net::TcpStream::connect(addr).await.is_err());
    });
  }

  #[test]
  fn view_state_starts_empty_and_every_update_bumps_the_sequence() {
    let dir = temp_dir("view");
    fs::write(dir.join("a.md"), "# a").unwrap();
    fs::write(dir.join("b.md"), "# b").unwrap();
    let mut state = ServerState::new(specs_for(&[dir]), "token".to_string());
    let name = state.workspaces[0].name.clone();

    assert_eq!(state.workspaces[0].view, ViewState::default());

    // A theme on its own.
    let view = state.set_view(&name, None, Some("nocturne".to_string())).unwrap();
    assert_eq!(view.seq, 1);
    assert_eq!(view.theme.as_deref(), Some("nocturne"));
    assert_eq!(view.doc, None);

    // A tab on its own keeps the theme.
    let view = state.set_view(&name, Some(1), None).unwrap();
    assert_eq!(view.seq, 2);
    assert_eq!(view.doc, Some(1));
    assert_eq!(view.theme.as_deref(), Some("nocturne"));

    // Nothing to change is an error, and does not burn a sequence number.
    assert_eq!(state.set_view(&name, None, None), Err(ViewError::Nothing));
    assert_eq!(state.workspaces[0].view.seq, 2);

    assert_eq!(state.set_view("nowhere", Some(0), None), Err(ViewError::NoWorkspace));
  }

  #[test]
  fn setting_the_view_to_a_document_from_another_workspace_is_refused() {
    let base = temp_dir("view-cross");
    let notes = base.join("notes");
    let docs = base.join("docs");
    fs::create_dir_all(&notes).unwrap();
    fs::create_dir_all(&docs).unwrap();
    fs::write(notes.join("a.md"), "# a").unwrap();
    fs::write(docs.join("b.md"), "# b").unwrap();
    let mut state = ServerState::new(specs_for(&[notes, docs]), "token".to_string());

    // b.md holds id 1 and lives in docs, so notes cannot focus it.
    assert_eq!(state.set_view("notes", Some(1), None), Err(ViewError::NoDocument));
    assert_eq!(state.set_view("notes", Some(99), None), Err(ViewError::NoDocument));
    assert_eq!(state.workspaces[0].view.seq, 0);

    assert!(state.set_view("docs", Some(1), None).is_ok());
  }

  #[test]
  fn view_state_round_trips_over_http_and_needs_the_token_to_change() {
    let base = temp_dir("view-http");
    let notes = base.join("notes");
    fs::create_dir_all(&notes).unwrap();
    fs::write(notes.join("a.md"), "# a").unwrap();

    let shared: Shared = Arc::new(RwLock::new(ServerState::new(
      specs_for(&[notes]),
      "test-token".to_string(),
    )));

    let runtime = tokio::runtime::Builder::new_multi_thread()
      .enable_all()
      .build()
      .unwrap();

    runtime.block_on(async move {
      let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
      let addr = listener.local_addr().unwrap();
      tokio::spawn(async move {
        let _ = axum::serve(listener, router(shared)).await;
      });

      let (status, body) = http(addr, get(addr, "/api/view?ws=notes")).await;
      assert_eq!(status, 200);
      assert_eq!(body, "{\"doc\":null,\"theme\":null,\"seq\":0}");

      let (status, _) = http(addr, get(addr, "/api/view?ws=nowhere")).await;
      assert_eq!(status, 404);

      let put = |token: Option<&str>, body: String| {
        with_token(addr, "PUT", "/api/view", token, Some(&body))
      };

      // Reading is open; changing needs the token.
      let body = serde_json::json!({ "ws": "notes", "theme": "forest" }).to_string();
      let (status, _) = http(addr, put(None, body.clone())).await;
      assert_eq!(status, 401);
      let (status, text) = http(addr, put(Some("test-token"), body)).await;
      assert_eq!(status, 200);
      assert_eq!(text, "{\"doc\":null,\"theme\":\"forest\",\"seq\":1}");

      let body = serde_json::json!({ "ws": "notes", "doc": 0 }).to_string();
      let (status, text) = http(addr, put(Some("test-token"), body)).await;
      assert_eq!(status, 200);
      assert_eq!(text, "{\"doc\":0,\"theme\":\"forest\",\"seq\":2}");

      let body = serde_json::json!({ "ws": "notes", "doc": 42 }).to_string();
      let (status, _) = http(addr, put(Some("test-token"), body)).await;
      assert_eq!(status, 404);

      let body = serde_json::json!({ "ws": "notes" }).to_string();
      let (status, _) = http(addr, put(Some("test-token"), body)).await;
      assert_eq!(status, 400);

      // The page's poll sees the latest state.
      let (_, body) = http(addr, get(addr, "/api/view?ws=notes")).await;
      assert_eq!(body, "{\"doc\":0,\"theme\":\"forest\",\"seq\":2}");
    });
  }

  #[test]
  fn a_url_can_be_added_over_http_and_refreshed_from_its_origin() {
    let dir = temp_dir("remote-http");
    fs::write(dir.join("a.md"), "# a").unwrap();
    let (web_port, hits) = crate::remote::serve_markdown(vec![("/team/notes.md", "# Notes {n}\n")]);
    let url = format!("http://127.0.0.1:{}/team/notes.md", web_port);

    let shared: Shared = Arc::new(RwLock::new(ServerState::new(
      specs_for(&[dir.join("a.md")]),
      "test-token".to_string(),
    )));

    let runtime = tokio::runtime::Builder::new_multi_thread()
      .enable_all()
      .build()
      .unwrap();

    runtime.block_on(async move {
      let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
      let addr = listener.local_addr().unwrap();
      tokio::spawn(async move {
        let _ = axum::serve(listener, router(shared)).await;
      });

      // The download happens inside the server, in a request handler.
      let body = serde_json::json!({ "paths": [url] }).to_string();
      let (status, text) = http(addr, with_token(addr, "POST", "/api/documents", Some("test-token"), Some(&body))).await;
      assert_eq!(status, 200, "{}", text);
      let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
      assert_eq!(parsed["added"], serde_json::json!(["notes.md"]));
      assert_eq!(parsed["workspaces"], serde_json::json!(["team"]));
      let id = parsed["documents"][0]["id"].as_u64().unwrap();

      let (_, content) = http(addr, get(addr, &format!("/api/file?id={}", id))).await;
      assert!(content.contains("Notes 1"), "{}", content);

      // Saving the remote document keeps a durable copy, and the answer
      // says where.
      let remote_path = parsed["documents"][0]["path"].as_str().unwrap().to_string();
      let body = serde_json::json!({ "path": remote_path, "content": "# Notes\n\nedited\n" }).to_string();
      let (status, text) = http(addr, with_token(addr, "PUT", "/api/file", Some("test-token"), Some(&body))).await;
      assert_eq!(status, 200, "{}", text);
      let written: serde_json::Value = serde_json::from_str(&text).unwrap();
      let saved_copy = PathBuf::from(written["saved_copy"].as_str().unwrap());
      assert!(saved_copy.starts_with(crate::remote::saved_dir()));
      assert_eq!(fs::read_to_string(&saved_copy).unwrap(), "# Notes\n\nedited\n");

      // A refresh restores the edit rather than downloading over it.
      let (status, _) = http(addr, get(addr, "/api/files?refresh=true&ws=team")).await;
      assert_eq!(status, 200);
      let (_, content) = http(addr, get(addr, &format!("/api/file?id={}", id))).await;
      assert!(content.contains("edited"), "{}", content);
      fs::remove_dir_all(saved_copy.parent().unwrap().parent().unwrap()).unwrap();

      // Without a saved copy, a refresh of that workspace downloads it again.
      let (status, _) = http(addr, get(addr, "/api/files?refresh=true&ws=team")).await;
      assert_eq!(status, 200);
      let (_, content) = http(addr, get(addr, &format!("/api/file?id={}", id))).await;
      assert!(content.contains("Notes 2"), "{}", content);
      assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2);

      // A download that fails is a 400 naming the reason, and the server
      // is still there afterwards.
      let body = serde_json::json!({ "paths": [format!("http://127.0.0.1:{}/missing.md", web_port)] }).to_string();
      let (status, text) = http(addr, with_token(addr, "POST", "/api/documents", Some("test-token"), Some(&body))).await;
      assert_eq!(status, 400);
      assert!(text.contains("HTTP 404"), "{}", text);
      let (status, _) = http(addr, get(addr, "/api/health")).await;
      assert_eq!(status, 200);

      let remote_dir = PathBuf::from(parsed["documents"][0]["path"].as_str().unwrap());
      let _ = fs::remove_dir_all(remote_dir.parent().unwrap().parent().unwrap());
    });
  }

  #[test]
  fn the_root_listing_links_every_workspace_and_tab_and_escapes_paths() {
    let base = temp_dir("root-html");
    let notes = base.join("notes");
    let odd = base.join("a<b>&\"c\"");
    fs::create_dir_all(&notes).unwrap();
    fs::create_dir_all(&odd).unwrap();
    fs::write(notes.join("a.md"), "# a").unwrap();
    fs::write(notes.join("b.md"), "# b").unwrap();
    fs::write(odd.join("<x>.md"), "# x").unwrap();

    let state = ServerState::new(specs_for(&[notes, odd]), "token".to_string());
    let html = root_html(&state.workspaces);

    // Styled, self-contained, and titled.
    assert!(html.contains("<style>"));
    assert!(html.contains("--bg-primary"));
    assert!(html.contains("<title>MD_RENDER · 2 workspaces</title>"));
    assert!(html.contains("serving 3 files"));
    // Each workspace links to its page, each tab straight to its document.
    assert!(html.contains("<a href=\"/notes/\">notes/</a>"));
    assert!(html.contains("<a href=\"/notes/?doc=0\">a.md</a>"));
    assert!(html.contains("<a href=\"/notes/?doc=1\">b.md</a>"));
    // Anything from disk is escaped; the workspace name was already sanitised.
    assert!(html.contains("a&lt;b&gt;&amp;&quot;c&quot;"));
    assert!(html.contains(">&lt;x&gt;.md</a>"));
    assert!(!html.contains("<x>.md"));

    // Nothing served: still a page, saying so.
    let empty = root_html(&[]);
    assert!(empty.contains("Nothing is being served"));
    assert!(empty.contains("<title>MD_RENDER · 0 workspaces</title>"));
  }

  #[test]
  fn workspace_names_dedupe_against_reserved_and_existing_names() {
    let api_a = temp_dir("reserved-a").join("api");
    let api_b = temp_dir("reserved-b").join("api");
    for dir in [&api_a, &api_b] {
      fs::create_dir_all(dir).unwrap();
      fs::write(dir.join("x.md"), "# x").unwrap();
    }

    let state = ServerState::new(specs_for(&[api_a, api_b]), "token".to_string());

    let names: Vec<&str> = state.workspaces.iter().map(|ws| ws.name.as_str()).collect();
    // Neither may shadow the API prefix, and they may not shadow each other.
    assert_eq!(names.len(), 2);
    assert!(!names.contains(&"api"));
    assert!(names[0].starts_with("api-"));
    assert_ne!(names[0], names[1]);
  }

  #[test]
  fn workspaces_get_their_own_urls_and_scoped_tab_lists() {
    let dir_a = temp_dir("ws-http-a");
    let dir_b = temp_dir("ws-http-b");
    fs::write(dir_a.join("a.md"), "# a").unwrap();
    fs::write(dir_b.join("b.md"), "# b").unwrap();

    let shared: Shared = Arc::new(RwLock::new(ServerState::new(
      specs_for(&[dir_a, dir_b]),
      "ws-token".to_string(),
    )));
    let name_a = shared.read().unwrap().workspaces[0].name.clone();
    let name_b = shared.read().unwrap().workspaces[1].name.clone();

    let runtime = tokio::runtime::Builder::new_multi_thread()
      .enable_all()
      .build()
      .unwrap();

    runtime.block_on(async move {
      let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
      let addr = listener.local_addr().unwrap();
      tokio::spawn(async move {
        let _ = axum::serve(listener, router(shared)).await;
      });

      // Each workspace page carries its own scoped marker.
      let (status, body) = http(addr, get(addr, &format!("/{}/", name_a))).await;
      assert_eq!(status, 200);
      assert!(body.contains("__MD_RENDER_WORKSPACE__"));
      assert!(body.contains(&format!("\"{}\"", name_a)));

      // The tab list scopes to the workspace the page asks for.
      let (_, files_a) = http(addr, get(addr, &format!("/api/files?ws={}", name_a))).await;
      assert!(files_a.contains("a.md"));
      assert!(!files_a.contains("b.md"));

      // No workspace parameter lists everything.
      let (_, all) = http(addr, get(addr, "/api/files")).await;
      assert!(all.contains("a.md") && all.contains("b.md"));

      // The root lists both workspaces when there are several.
      let (status, listing) = http(addr, get(addr, "/")).await;
      assert_eq!(status, 200);
      assert!(listing.contains(&format!("/{}/", name_a)));
      assert!(listing.contains(&format!("/{}/", name_b)));

      // /api/workspaces names them for tooling.
      let (_, workspaces) = http(addr, get(addr, "/api/workspaces")).await;
      assert!(workspaces.contains(&name_a) && workspaces.contains(&name_b));

      // An unknown prefix is a 404, not a silent SPA page.
      let (status, _) = http(addr, get(addr, "/definitely-not/")).await;
      assert_eq!(status, 404);
    });
  }

  #[test]
  fn the_root_redirects_when_only_one_workspace_is_served() {
    let dir = temp_dir("ws-redirect");
    fs::write(dir.join("a.md"), "# a").unwrap();

    let shared: Shared = Arc::new(RwLock::new(ServerState::new(
      specs_for(&[dir]),
      "token".to_string(),
    )));
    let name = shared.read().unwrap().workspaces[0].name.clone();

    let runtime = tokio::runtime::Builder::new_multi_thread()
      .enable_all()
      .build()
      .unwrap();

    runtime.block_on(async move {
      let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
      let addr = listener.local_addr().unwrap();
      tokio::spawn(async move {
        let _ = axum::serve(listener, router(shared)).await;
      });

      let (status, _) = http(addr, get(addr, "/")).await;
      assert_eq!(status, 302);

      // Following the redirect lands on the workspace page.
      let (status, body) = http(addr, get(addr, &format!("/{}/", name))).await;
      assert_eq!(status, 200);
      assert!(body.contains("__MD_RENDER_WORKSPACE__"));
    });
  }

  #[test]
  fn photos_upload_beside_an_open_document_and_are_then_served() {
    let dir = temp_dir("image-upload");
    let doc = dir.join("notes.md");
    fs::write(&doc, "# notes").unwrap();
    let stranger = temp_dir("image-upload-outside").join("other.md");
    fs::write(&stranger, "# other").unwrap();

    let shared: Shared = Arc::new(RwLock::new(ServerState::new(
      specs_for(&[doc.clone()]),
      "test-token".to_string(),
    )));

    let runtime = tokio::runtime::Builder::new_multi_thread()
      .enable_all()
      .build()
      .unwrap();

    runtime.block_on(async move {
      let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
      let addr = listener.local_addr().unwrap();
      tokio::spawn(async move {
        let _ = axum::serve(listener, router(shared)).await;
      });

      let upload = |path: &Path, name: &str| {
        format!("/api/image?path={}&name={}", path.display(), name)
      };

      let (status, _) = http(
        addr,
        with_token(addr, "POST", &upload(&doc, "board.jpg"), None, Some("jpeg")),
      )
      .await;
      assert_eq!(status, 401);
      assert!(!dir.join("notes.assets").exists());

      let (status, body) = http(
        addr,
        with_token(addr, "POST", &upload(&doc, "board.jpg"), Some("test-token"), Some("jpeg")),
      )
      .await;
      assert_eq!(status, 200, "{}", body);
      let saved: serde_json::Value = serde_json::from_str(&body).unwrap();
      assert_eq!(saved["relative"], "notes.assets/board.jpg");
      assert_eq!(fs::read(dir.join("notes.assets/board.jpg")).unwrap(), b"jpeg");

      // The same name again gets a new file rather than replacing the first.
      let (_, body) = http(
        addr,
        with_token(addr, "POST", &upload(&doc, "board.jpg"), Some("test-token"), Some("more")),
      )
      .await;
      assert!(body.contains("notes.assets/board-2.jpg"), "{}", body);

      // What was uploaded is readable through the asset route the page uses.
      let asset = format!("/api/asset?path={}", dir.join("notes.assets/board.jpg").display());
      let (status, body) = http(addr, get(addr, &asset)).await;
      assert_eq!(status, 200);
      assert_eq!(body, "jpeg");

      // Only open documents get photos, and only as images.
      let (status, _) = http(
        addr,
        with_token(addr, "POST", &upload(&stranger, "x.jpg"), Some("test-token"), Some("x")),
      )
      .await;
      assert_eq!(status, 403);
      let (status, _) = http(
        addr,
        with_token(addr, "POST", &upload(&doc, "x.html"), Some("test-token"), Some("x")),
      )
      .await;
      assert_eq!(status, 400);
    });
  }
}
