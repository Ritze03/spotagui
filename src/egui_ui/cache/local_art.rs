//! The picture embedded in a local audio file, as a cover key. The window passes
//! `localcover:` followed by the song's exact `file://` URI wherever a cover URL goes, and the
//! cover workers turn that into the picture's bytes through the engine's tag reader. Only this
//! prefix reaches the disk, and only through the tag reader: the plain `file:` refusal of the
//! host policy stays, so no key can return a file's own bytes. The one exception is the narrower
//! `foldercover:` key of [`super::folder_art`] (a subfolder's `playlist-cover.png/.jpg/.jpeg`,
//! the user's "if there is a playlist-cover.png/jpg/jpeg in the folder ... it should take that as
//! the cover"), which accepts only those three file names.
//!
//! A local picture is never stored in the disk cache: reading a tag is cheap, a stored copy would
//! go stale when the user edits the file's picture, and thousands of local songs would push the
//! Spotify covers out of the size-capped folder with copies of data that is already on disk.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

/// The key prefix of a local song's embedded picture; the rest is the song's `file://` URI.
pub(crate) const PREFIX: &str = "localcover:";

/// How many "this file has no usable picture" notes are kept before the list starts over.
const NONE_CAP: usize = 20_000;

/// Whether `key` names a local song's picture.
pub fn is_key(key: &str) -> bool {
  key.starts_with(PREFIX)
}

/// The song's path from a `localcover:` key, with the engine's own URI parser (percent-encoding,
/// spaces and non-ASCII names). `None` for any other key, or a URI that is no local file.
#[cfg(feature = "local-files")]
fn path_of(key: &str) -> Option<PathBuf> {
  let uri = key.strip_prefix(PREFIX)?;
  // A `#<hash>` after the URI only makes the key change with the picture (a `#` in a file name is
  // percent-encoded, so this one is never part of the path).
  let uri = uri.split_once('#').map_or(uri, |(uri, _)| uri);
  if !uri.starts_with("file:") {
    return None;
  }
  crate::infra::local::file_uri_to_path(uri).ok()
}

#[cfg(not(feature = "local-files"))]
fn path_of(_key: &str) -> Option<PathBuf> {
  None
}

/// The key of the picture of the song at `uri` as it was when it had fingerprint `print`: the
/// plain key plus `#<print>`, so a picture changed in the file is a new key and a new texture
/// (textures are cached by key). A `|` is encoded, since the keys of a `mosaic:` are joined by it.
pub fn print_key(uri: &str, print: u64) -> String {
  format!("{PREFIX}{}#{print:016x}", uri.replace('|', "%7C"))
}

/// A fingerprint of the picture embedded in the song at `uri` (a hash of its bytes), `None` for
/// a song without one, over `limit`, or unreadable. The bytes are dropped at once.
pub fn fingerprint(uri: &str, limit: u64) -> Option<u64> {
  let path = path_of(&format!("{PREFIX}{uri}"))?;
  embedded(&path, limit).map(|bytes| super::fnv1a(&bytes))
}

/// Why a local picture is not there.
#[derive(Debug, PartialEq, Eq)]
pub enum Miss {
  /// The key is no local file, or the file cannot be seen: tried again after the back-off.
  Unreadable,
  /// The file is there but has no picture the tags can give (none, damaged, or over the size
  /// limit): not read again until the file changes.
  NoPicture,
}

/// Files known to have no picture, with the modification time they had then.
#[derive(Default)]
pub struct Absent(Mutex<HashMap<String, Option<SystemTime>>>);

impl Absent {
  fn map(&self) -> std::sync::MutexGuard<'_, HashMap<String, Option<SystemTime>>> {
    self.0.lock().unwrap_or_else(PoisonError::into_inner)
  }

  fn known(&self, key: &str, modified: Option<SystemTime>) -> bool {
    self.map().get(key) == Some(&modified)
  }

  fn note(&self, key: &str, modified: Option<SystemTime>) {
    let mut map = self.map();
    if map.len() >= NONE_CAP {
      map.clear();
    }
    map.insert(key.to_owned(), modified);
  }

  /// The picture's bytes (at most `limit`), read on the calling worker thread. A file known to
  /// have none, and unchanged since, is answered without opening it.
  pub fn read(&self, key: &str, limit: u64) -> Result<Vec<u8>, Miss> {
    let path = path_of(key).ok_or(Miss::Unreadable)?;
    let modified = std::fs::metadata(&path)
      .map_err(|_| Miss::Unreadable)?
      .modified()
      .ok();
    if self.known(key, modified) {
      return Err(Miss::NoPicture);
    }
    match embedded(&path, limit) {
      Some(bytes) => Ok(bytes),
      None => {
        self.note(key, modified);
        Err(Miss::NoPicture)
      }
    }
  }
}

#[cfg(feature = "local-files")]
fn embedded(path: &std::path::Path, limit: u64) -> Option<Vec<u8>> {
  let limit = usize::try_from(limit).unwrap_or(usize::MAX);
  crate::infra::local::embedded_cover_bytes(path, limit).ok()
}

#[cfg(not(feature = "local-files"))]
fn embedded(_path: &std::path::Path, _limit: u64) -> Option<Vec<u8>> {
  None
}

#[cfg(all(test, feature = "local-files"))]
mod tests {
  use super::*;
  use lofty::config::WriteOptions;
  use lofty::picture::{MimeType, Picture, PictureType};
  use lofty::tag::{Tag, TagExt, TagType};
  use std::io::Write;

  fn write_wav(path: &std::path::Path) {
    let data = [0u8; 200];
    let mut f = std::fs::File::create(path).unwrap();
    f.write_all(b"RIFF").unwrap();
    f.write_all(&(36 + data.len() as u32).to_le_bytes())
      .unwrap();
    f.write_all(b"WAVEfmt ").unwrap();
    f.write_all(&16u32.to_le_bytes()).unwrap();
    f.write_all(&1u16.to_le_bytes()).unwrap();
    f.write_all(&1u16.to_le_bytes()).unwrap();
    f.write_all(&44100u32.to_le_bytes()).unwrap();
    f.write_all(&88200u32.to_le_bytes()).unwrap();
    f.write_all(&2u16.to_le_bytes()).unwrap();
    f.write_all(&16u16.to_le_bytes()).unwrap();
    f.write_all(b"data").unwrap();
    f.write_all(&(data.len() as u32).to_le_bytes()).unwrap();
    f.write_all(&data).unwrap();
  }

  fn png() -> Vec<u8> {
    png_of([200, 30, 90])
  }

  fn png_of(rgb: [u8; 3]) -> Vec<u8> {
    let mut png = Vec::new();
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(8, 8, image::Rgb(rgb)))
      .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
      .unwrap();
    png
  }

  /// A tiny WAV, with `picture` embedded in an ID3v2 tag when given.
  fn song(dir: &std::path::Path, name: &str, picture: Option<&[u8]>) -> PathBuf {
    let path = dir.join(name);
    write_wav(&path);
    if let Some(picture) = picture {
      let mut tag = Tag::new(TagType::Id3v2);
      tag.push_picture(
        Picture::unchecked(picture.to_vec())
          .pic_type(PictureType::CoverFront)
          .mime_type(MimeType::Png)
          .build(),
      );
      tag.save_to_path(&path, WriteOptions::default()).unwrap();
    }
    path
  }

  fn key_of(path: &std::path::Path) -> String {
    format!("{PREFIX}{}", url::Url::from_file_path(path).unwrap())
  }

  #[test]
  fn an_embedded_picture_is_read_for_a_path_with_a_space_and_a_non_ascii_letter() {
    let dir = tempfile::tempdir().unwrap();
    let picture = png();
    let path = song(dir.path(), "caf\u{e9} a b.wav", Some(&picture));
    let key = key_of(&path);
    assert!(key.contains("%20") && key.contains("%C3%A9"), "{key}");
    assert_eq!(Absent::default().read(&key, 1 << 20), Ok(picture));
  }

  #[test]
  fn a_file_without_a_picture_is_a_quiet_miss_not_read_again_until_it_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = song(dir.path(), "plain.wav", None);
    let key = key_of(&path);
    let absent = Absent::default();
    assert_eq!(absent.read(&key, 1 << 20), Err(Miss::NoPicture));
    assert!(absent.known(&key, std::fs::metadata(&path).unwrap().modified().ok()));
    // The file now carries a picture but keeps its old stamp: the remembered miss answers
    // without opening it.
    let stamp = std::fs::metadata(&path).unwrap().modified().unwrap();
    let picture = png();
    song(dir.path(), "plain.wav", Some(&picture));
    let set_stamp = |at: SystemTime| {
      std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(at)
        .unwrap();
    };
    set_stamp(stamp);
    assert_eq!(absent.read(&key, 1 << 20), Err(Miss::NoPicture));
    // The stamp moves, as it does when the user edits the file: it is read again.
    set_stamp(stamp + std::time::Duration::from_secs(10));
    assert_eq!(absent.read(&key, 1 << 20), Ok(picture));
  }

  #[test]
  fn a_missing_file_or_a_key_that_is_no_local_file_is_unreadable_and_not_remembered() {
    let dir = tempfile::tempdir().unwrap();
    let absent = Absent::default();
    let gone = key_of(&dir.path().join("gone.wav"));
    assert_eq!(absent.read(&gone, 1 << 20), Err(Miss::Unreadable));
    for key in [
      "localcover:https://i.scdn.co/image/abc",
      "localcover:/etc/passwd",
      "localcover:",
      "https://i.scdn.co/image/abc",
    ] {
      assert_eq!(absent.read(key, 1 << 20), Err(Miss::Unreadable), "{key}");
    }
    assert!(absent.map().is_empty());
  }

  #[test]
  fn a_print_key_reads_like_the_plain_one_changes_with_the_picture_and_survives_a_bar() {
    let dir = tempfile::tempdir().unwrap();
    let picture = png();
    let path = song(dir.path(), "a|b #1.wav", Some(&picture));
    let uri = url::Url::from_file_path(&path).unwrap().to_string();
    let print = fingerprint(&uri, 1 << 20).unwrap();
    let key = print_key(&uri, print);
    assert!(!key.contains('|'), "{key}");
    assert!(key.ends_with(&format!("#{print:016x}")));
    assert_eq!(Absent::default().read(&key, 1 << 20), Ok(picture));
    assert_ne!(print_key(&uri, print + 1), key);
    let other = song(dir.path(), "c.wav", Some(&png_of([1, 2, 3])));
    let other_uri = url::Url::from_file_path(other).unwrap().to_string();
    assert_ne!(fingerprint(&other_uri, 1 << 20), Some(print));
    let none = song(dir.path(), "d.wav", None);
    let none_uri = url::Url::from_file_path(none).unwrap().to_string();
    assert_eq!(fingerprint(&none_uri, 1 << 20), None);
    assert_eq!(fingerprint(&uri, 10), None, "over the limit");
  }

  #[test]
  fn a_picture_over_the_limit_is_a_miss() {
    let dir = tempfile::tempdir().unwrap();
    let path = song(dir.path(), "big.wav", Some(&png()));
    assert_eq!(
      Absent::default().read(&key_of(&path), 10),
      Err(Miss::NoPicture)
    );
  }
}
