mod attach;
mod browser;
mod cli;
#[cfg(feature = "desktop")]
mod desktop;
mod experiments;
mod images;
mod remote;
mod server;
mod state;
mod themes;
mod tikz;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

// Global state to store the launch file path
#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
pub(crate) static LAUNCH_FILE: Mutex<Option<String>> = Mutex::new(None);

/// The path arguments as given, so a refresh can rescan directories and pick
/// up markdown added since launch.
#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
pub(crate) static LAUNCH_SOURCES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Documents named on the command line (and added since), surfaced to the
/// frontend as tabs.
#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
static DOCUMENTS: OnceLock<Mutex<DocumentStore>> = OnceLock::new();

#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
pub(crate) fn store() -> &'static Mutex<DocumentStore> {
  DOCUMENTS.get_or_init(|| Mutex::new(DocumentStore::default()))
}

#[derive(serde::Serialize)]
#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
pub struct DocumentMeta {
  id: u64,
  label: String,
  path: String,
}

/// One open document plus the id the frontend addresses it by.
#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
struct DocEntry {
  id: u64,
  document: cli::Document,
}

/// The open-document set behind the tab strip. Ids are handed out once and
/// never reused, so closing a tab never renumbers the others — the frontend's
/// active id, its `?doc=` URL and any in-flight read all stay valid.
#[derive(Default)]
#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
pub struct DocumentStore {
  next_id: u64,
  entries: Vec<DocEntry>,
  /// Paths the user closed. A rescan (refresh) leaves these closed; only an
  /// explicit re-add opens them again.
  closed: HashSet<PathBuf>,
}

#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
impl DocumentStore {
  /// Add documents, skipping ones already open. `explicit` marks paths the
  /// user named just now, which re-opens a previously closed document; a
  /// background rescan leaves closed documents closed.
  fn merge(&mut self, found: Vec<cli::Document>, explicit: bool) {
    for document in found {
      if explicit {
        self.closed.remove(&document.path);
      } else if self.closed.contains(&document.path) {
        continue;
      }
      if self.entries.iter().any(|e| e.document.path == document.path) {
        continue;
      }
      self.entries.push(DocEntry {
        id: self.next_id,
        document,
      });
      self.next_id += 1;
    }
  }

  /// Close a tab. The path is remembered so a refresh does not bring it back.
  fn remove(&mut self, id: u64) -> bool {
    let Some(index) = self.entries.iter().position(|e| e.id == id) else {
      return false;
    };
    let entry = self.entries.remove(index);
    self.closed.insert(entry.document.path);
    true
  }

  fn as_meta(&self) -> Vec<DocumentMeta> {
    self
      .entries
      .iter()
      .map(|entry| DocumentMeta {
        id: entry.id,
        label: entry.document.label.clone(),
        path: entry.document.path.to_string_lossy().to_string(),
      })
      .collect()
  }
}

pub(crate) fn export_path(path: &str) -> PathBuf {
  let source = Path::new(path);
  let stem = source
    .file_stem()
    .and_then(|value| value.to_str())
    .unwrap_or("export");
  let extension = source
    .extension()
    .and_then(|value| value.to_str())
    .unwrap_or("md");
  let file_name = format!("{}.clean.{}", stem, extension);

  source
    .parent()
    .map(|parent| parent.join(&file_name))
    .unwrap_or_else(|| PathBuf::from(file_name))
}

/// First port from `start` that is free or already one of our md-render
/// servers — anything held by another program, or by another user's
/// md-render (a shared login node), is skipped.
fn pick_port(host: &str, start: u16, attempts: u16) -> Result<u16, String> {
  pick_port_with(host, start, attempts, |port| state::read(port).is_some())
}

/// `pick_port`, with `ours` saying whether we hold the token of the md-render
/// server on a port.
fn pick_port_with(
  host: &str,
  start: u16,
  attempts: u16,
  ours: impl Fn(u16) -> bool,
) -> Result<u16, String> {
  for offset in 0..attempts {
    let Some(candidate) = start.checked_add(offset) else {
      break;
    };
    let usable = match attach::probe(host, candidate) {
      attach::Probe::Free => true,
      attach::Probe::MdRender => ours(candidate),
      attach::Probe::Occupied => false,
    };
    if usable {
      return Ok(candidate);
    }
  }
  Err(format!(
    "no usable port between {} and {}; pass --port to pick one explicitly",
    start,
    start.saturating_add(attempts.saturating_sub(1))
  ))
}

/// Serve mode: either start a server, or hand the documents to one that is
/// already holding the port. Without an explicit port, scan forward from the
/// default so the user never has to pick one.
fn run_server(
  host: String,
  port: Option<u16>,
  sources: Vec<String>,
  open: bool,
) -> Result<(), String> {
  // Absolutise the path arguments up front: an attach hands them to a server
  // process with a different working directory, where a relative path would
  // mean nothing. Unreadable paths stay as given so the error names them.
  let sources: Vec<String> = sources
    .iter()
    .map(|raw| {
      Path::new(raw)
        .canonicalize()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| raw.clone())
    })
    .collect();

  let port = match port {
    Some(explicit) => explicit,
    None => pick_port(&host, cli::DEFAULT_PORT, cli::PORT_SCAN_ATTEMPTS)?,
  };

  match attach::probe(&host, port) {
    attach::Probe::MdRender => {
      let record = state::read(port).ok_or_else(|| {
        let next = match port.checked_add(1) {
          Some(after) => pick_port(&host, after, cli::PORT_SCAN_ATTEMPTS)
            .map(|free| format!("; port {} is free (or leave out --port to pick one)", free))
            .unwrap_or_default(),
          None => String::new(),
        };
        format!(
          "the md-render server on port {} is not ours (no token for it in this \
           state directory; another user's, on a shared machine){}",
          port, next
        )
      })?;

      let added = attach::add_documents(&host, port, &record.token, &sources)?;
      if added.labels.is_empty() {
        println!("already open on http://{}:{}", host, port);
      } else {
        println!("added to http://{}:{}", host, port);
        for label in &added.labels {
          println!("  {}", label);
        }
      }
      for workspace in &added.workspaces {
        println!("open: http://{}:{}/{}/", host, port, workspace);
      }
      if open {
        if let Some((workspace, id)) = &added.first {
          browser::announce_and_open(&browser::document_url(&host, port, workspace, *id));
        }
      }
      Ok(())
    }
    attach::Probe::Occupied => Err(format!(
      "port {} is in use by another program",
      port
    )),
    attach::Probe::Free => {
      let specs = cli::group_workspaces(&sources).map_err(|err| err.to_string())?;
      server::run(&host, port, specs, open)
    }
  }
}

#[cfg_attr(feature = "desktop", cfg_attr(mobile, tauri::mobile_entry_point))]
pub fn run() {
  let args: Vec<String> = std::env::args().skip(1).collect();

  // The child that compiles one TikZ diagram (see tikz.rs). Internal: the
  // server and window start it; it prints nothing on stdout.
  if args.first().map(String::as_str) == Some("--render-tikz") {
    if args.len() != 4 {
      eprintln!("usage: md-render --render-tikz IN.tex OUT.svg OUT.log");
      std::process::exit(2);
    }
    std::process::exit(tikz::child_main(
      Path::new(&args[1]),
      Path::new(&args[2]),
      Path::new(&args[3]),
    ));
  }
  if args.first().map(String::as_str) == Some("--warm-tikz") {
    match tikz::warm() {
      Ok(()) => return,
      Err(err) => {
        eprintln!("md-render: {}", err);
        std::process::exit(1);
      }
    }
  }

  // Theme packages (themes.rs): install into the config folder, list, remove.
  match args.first().map(String::as_str) {
    Some("--list-themes") => {
      themes::print_list();
      return;
    }
    Some(flag @ ("--install-theme" | "--remove-theme")) => {
      if args.len() < 2 {
        eprintln!("usage: md-render {} NAME...", flag);
        std::process::exit(2);
      }
      for name in &args[1..] {
        let done = if flag == "--install-theme" { themes::install(name) } else { themes::remove(name) };
        match done {
          Ok(path) if flag == "--install-theme" => {
            println!("installed {} in {}; pick it from the theme menu (reload open pages)", name, path.display())
          }
          Ok(path) => println!("removed {} (moved to {})", name, path.display()),
          Err(err) => {
            eprintln!("md-render: {}", err);
            std::process::exit(1);
          }
        }
      }
      return;
    }
    _ => {}
  }

  let mode = match cli::parse(&args) {
    Ok(mode) => mode,
    Err(err) => {
      eprintln!("md-render: {}", err);
      eprintln!("\n{}", cli::USAGE);
      std::process::exit(2);
    }
  };

  let (documents, sources) = match mode {
    cli::Mode::Help => {
      println!("{}", cli::USAGE);
      return;
    }
    cli::Mode::Serve {
      host,
      port,
      sources,
      open,
      ..
    } => {
      if let Err(err) = run_server(host, port, sources, open) {
        eprintln!("md-render: {}", err);
        std::process::exit(1);
      }
      return;
    }
    cli::Mode::Desktop { documents, sources } => (documents, sources),
  };

  #[cfg(feature = "desktop")]
  desktop::run(documents, sources);

  // A server-only build (the Docker image) has no window to open.
  #[cfg(not(feature = "desktop"))]
  {
    let _ = (documents, sources);
    eprintln!("md-render: this build has no desktop window; serve with --port");
    std::process::exit(2);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn doc(path: &str) -> cli::Document {
    cli::Document {
      path: PathBuf::from(path),
      label: Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default(),
    }
  }

  #[test]
  fn ids_are_stable_across_a_removal() {
    let mut open = DocumentStore::default();
    open.merge(vec![doc("/tmp/a.md"), doc("/tmp/b.md"), doc("/tmp/c.md")], true);

    let before = open.as_meta();
    assert_eq!(before.iter().map(|m| m.id).collect::<Vec<_>>(), vec![0, 1, 2]);

    assert!(open.remove(1));

    // The neighbours keep the exact ids the frontend already holds.
    let after = open.as_meta();
    assert_eq!(after.len(), 2);
    assert_eq!(after[0].id, 0);
    assert_eq!(after[1].id, 2);
    assert_eq!(after[1].label, "c.md");
  }

  #[test]
  fn removing_an_unknown_id_is_a_no_op() {
    let mut open = DocumentStore::default();
    open.merge(vec![doc("/tmp/a.md")], true);

    assert!(!open.remove(99));
    assert_eq!(open.as_meta().len(), 1);
  }

  #[test]
  fn a_rescan_does_not_resurrect_a_closed_document() {
    let mut open = DocumentStore::default();
    open.merge(vec![doc("/tmp/a.md"), doc("/tmp/b.md")], true);
    assert!(open.remove(0));

    // The refresh path finds the same files on disk again.
    open.merge(vec![doc("/tmp/a.md"), doc("/tmp/b.md")], false);

    let labels: Vec<_> = open.as_meta().into_iter().map(|m| m.label).collect();
    assert_eq!(labels, vec!["b.md"]);
  }

  #[test]
  fn an_explicit_add_reopens_a_closed_document_under_a_fresh_id() {
    let mut open = DocumentStore::default();
    open.merge(vec![doc("/tmp/a.md")], true);
    assert!(open.remove(0));

    open.merge(vec![doc("/tmp/a.md")], true);

    let meta = open.as_meta();
    assert_eq!(meta.len(), 1);
    // Never reuse an id: anything still holding id 0 must not suddenly point
    // at the re-opened document.
    assert_eq!(meta[0].id, 1);
  }

  #[test]
  fn duplicates_are_skipped_without_burning_ids() {
    let mut open = DocumentStore::default();
    open.merge(vec![doc("/tmp/a.md")], true);
    open.merge(vec![doc("/tmp/a.md")], true);
    open.merge(vec![doc("/tmp/b.md")], true);

    let meta = open.as_meta();
    assert_eq!(meta.len(), 2);
    assert_eq!(meta[1].id, 1);
  }

  #[test]
  fn pick_port_skips_a_port_held_by_another_program() {
    use std::io::{Read, Write};

    // A non-mdrender HTTP server squats on the first candidate port.
    let blocker = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let held = blocker.local_addr().unwrap().port();
    std::thread::spawn(move || {
      for stream in blocker.incoming() {
        let Ok(mut stream) = stream else { continue };
        let mut buffer = [0u8; 512];
        let _ = stream.read(&mut buffer);
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nsomething else");
        let _ = stream.shutdown(std::net::Shutdown::Both);
      }
    });

    let picked = pick_port("127.0.0.1", held, 5).unwrap();
    assert_ne!(picked, held);
    assert!(picked > held && picked < held + 5);
  }

  #[test]
  fn pick_port_skips_another_users_md_render_but_joins_ours() {
    use std::io::{Read, Write};

    // Answers /api/health the way an md-render server does, as another
    // user's server on a shared login node would.
    let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let held = other.local_addr().unwrap().port();
    std::thread::spawn(move || {
      for stream in other.incoming() {
        let Ok(mut stream) = stream else { continue };
        let mut buffer = [0u8; 512];
        let _ = stream.read(&mut buffer);
        let _ = stream.write_all(
          b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"app\":\"md-render\",\"version\":\"0\"}",
        );
        let _ = stream.shutdown(std::net::Shutdown::Both);
      }
    });

    let skipped = pick_port_with("127.0.0.1", held, 5, |_| false).unwrap();
    assert!(skipped > held && skipped < held + 5);

    let joined = pick_port_with("127.0.0.1", held, 5, |port| port == held).unwrap();
    assert_eq!(joined, held);
  }
}
