//! Saving photos taken from the page (a phone camera, a picked file) beside
//! the document they belong to, in `<doc stem>.assets/`.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Raster formats a photo may be saved as. SVG is left out on purpose: it can
/// carry script, and these files are written by the page, not by the user.
const UPLOAD_EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "avif"];

/// Where a saved image went: its absolute path, and the link to write into
/// the document (relative to the document's directory, `/`-separated).
#[derive(Debug, PartialEq)]
pub struct SavedImage {
  pub path: PathBuf,
  pub relative: String,
}

/// The folder a document's photos go in: `notes/lecture.md` → `notes/lecture.assets`.
pub fn assets_dir(doc: &Path) -> Result<PathBuf, String> {
  let stem = doc
    .file_stem()
    .and_then(|s| s.to_str())
    .filter(|s| !s.is_empty())
    .ok_or_else(|| format!("{} has no file name", doc.display()))?;
  let parent = doc
    .parent()
    .ok_or_else(|| format!("{} has no parent directory", doc.display()))?;
  Ok(parent.join(format!("{}.assets", stem)))
}

/// Reduce a caller-supplied name to a safe file name: the last path
/// component, with only letters, digits, `-` and `_` kept, and an
/// extension from [`UPLOAD_EXTENSIONS`].
fn clean_name(name: &str) -> Result<(String, String), String> {
  let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
  let (stem, ext) = base
    .rsplit_once('.')
    .ok_or_else(|| format!("{:?} has no extension", name))?;
  let ext = ext.to_ascii_lowercase();
  if !UPLOAD_EXTENSIONS.contains(&ext.as_str()) {
    return Err(format!("{:?} is not a supported image type", name));
  }
  let stem: String = stem
    .chars()
    .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
    .collect();
  let stem = stem.trim_matches('-');
  let stem = if stem.is_empty() { "photo" } else { stem };
  Ok((stem.to_string(), ext))
}

/// Write `bytes` into the document's assets folder under `name`, adding
/// `-2`, `-3`, … rather than overwriting an existing file.
pub fn save_image(doc: &Path, name: &str, bytes: &[u8]) -> Result<SavedImage, String> {
  if bytes.is_empty() {
    return Err("the image is empty".to_string());
  }
  let (stem, ext) = clean_name(name)?;
  let dir = assets_dir(doc)?;
  fs::create_dir_all(&dir).map_err(|err| format!("could not create {}: {}", dir.display(), err))?;

  let folder = dir
    .file_name()
    .and_then(|s| s.to_str())
    .unwrap_or_default()
    .to_string();

  for n in 1..10_000 {
    let file = if n == 1 {
      format!("{}.{}", stem, ext)
    } else {
      format!("{}-{}.{}", stem, n, ext)
    };
    let path = dir.join(&file);
    // create_new refuses an existing file, so two uploads can never collide.
    match fs::OpenOptions::new().write(true).create_new(true).open(&path) {
      Ok(mut handle) => {
        use std::io::Write;
        handle
          .write_all(bytes)
          .map_err(|err| format!("could not write {}: {}", path.display(), err))?;
        return Ok(SavedImage {
          path,
          relative: format!("{}/{}", folder, file),
        });
      }
      Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
      Err(err) => return Err(format!("could not write {}: {}", path.display(), err)),
    }
  }
  Err(format!("too many images named {} in {}", stem, dir.display()))
}

#[cfg(test)]
mod tests {
  use super::*;

  fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("md-render-images-{}-{}", name, std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
  }

  #[test]
  fn saves_beside_the_document_in_its_assets_folder() {
    let dir = temp_dir("save");
    let doc = dir.join("lecture 1.md");
    let saved = save_image(&doc, "photo-20261229.jpg", b"jpeg bytes").unwrap();
    assert_eq!(saved.path, dir.join("lecture 1.assets").join("photo-20261229.jpg"));
    assert_eq!(saved.relative, "lecture 1.assets/photo-20261229.jpg");
    assert_eq!(fs::read(&saved.path).unwrap(), b"jpeg bytes");
  }

  #[test]
  fn never_overwrites_an_earlier_photo() {
    let dir = temp_dir("dedup");
    let doc = dir.join("notes.md");
    let first = save_image(&doc, "board.jpg", b"one").unwrap();
    let second = save_image(&doc, "board.jpg", b"two").unwrap();
    let third = save_image(&doc, "board.JPG", b"three").unwrap();
    assert_eq!(second.relative, "notes.assets/board-2.jpg");
    assert_eq!(third.relative, "notes.assets/board-3.jpg");
    assert_eq!(fs::read(first.path).unwrap(), b"one");
    assert_eq!(fs::read(second.path).unwrap(), b"two");
  }

  #[test]
  fn keeps_names_inside_the_assets_folder() {
    let dir = temp_dir("traversal");
    let doc = dir.join("notes.md");
    let saved = save_image(&doc, "../../etc/evil.png", b"x").unwrap();
    assert_eq!(saved.relative, "notes.assets/evil.png");
    let saved = save_image(&doc, "..\\a b$c.png", b"x").unwrap();
    assert_eq!(saved.relative, "notes.assets/a-b-c.png");
    let saved = save_image(&doc, "....png", b"x").unwrap();
    assert!(saved.path.starts_with(dir.join("notes.assets")));
  }

  #[test]
  fn refuses_non_images_scripts_and_empty_uploads() {
    let dir = temp_dir("refuse");
    let doc = dir.join("notes.md");
    for name in ["notes.md", "x.svg", "x.html", "noextension"] {
      assert!(save_image(&doc, name, b"x").is_err(), "{} should be refused", name);
    }
    assert!(save_image(&doc, "x.png", b"").is_err());
    assert!(!dir.join("notes.assets").join("notes.md").exists());
  }
}
