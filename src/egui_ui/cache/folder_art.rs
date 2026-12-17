//! The picture a subfolder of the music folder carries as its cover (the "Folders" view of the
//! Local files page): a file called `playlist-cover.png`, `.jpg` or `.jpeg` lying in the folder.
//! The user asked: "if there is a playlist-cover.png/jpg/jpeg in the folder (sub folders of
//! local files), then it should take that as the cover in the local files in folder mode".
//!
//! The runtime finds the files once per scan, on the blocking pool ([`find_in`]), and puts the
//! cover key into the folder tree. The key is `foldercover:<stamp>:<file:// URI of the picture>`;
//! `<stamp>` is the file's modification time in nanoseconds, so a picture replaced under the same
//! name is a new key and a new texture (textures are cached by key). The workers read it with
//! [`read`], which is the one place a file's own bytes leave the disk by a key, and answers only
//! for a regular file whose name is exactly one of the three (ignoring case), within the size
//! limit covers have; the bytes go to the image decoder and nowhere else. Like a local song's
//! picture ([`super::local_art`]) it is never stored in the disk cache: the file is already on
//! disk, a stored copy would go stale, and it would push Spotify covers out of the capped folder.

use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

/// The key prefix of a folder's picture.
pub(crate) const PREFIX: &str = "foldercover:";

/// The accepted names, in the order they win when a folder holds several.
const NAMES: [&str; 3] = [
  "playlist-cover.png",
  "playlist-cover.jpg",
  "playlist-cover.jpeg",
];

/// Whether `key` names a folder's picture.
pub fn is_key(key: &str) -> bool {
  key.starts_with(PREFIX)
}

/// Which of the three names `name` is (ignoring case): 0 for png, 1 for jpg, 2 for jpeg.
fn rank(name: &str) -> Option<usize> {
  NAMES
    .iter()
    .position(|wanted| wanted.eq_ignore_ascii_case(name))
}

/// The cover key of the picture in `dir`, if it holds one: a regular file (a link to one counts,
/// as it does for songs) of an accepted name. Of several, png wins over jpg over jpeg. Blocking
/// file I/O: callers run it on the blocking pool.
pub fn find_in(dir: &Path) -> Option<String> {
  let mut found: Vec<(usize, String, PathBuf)> = std::fs::read_dir(dir)
    .ok()?
    .filter_map(Result::ok)
    .filter_map(|entry| {
      let name = entry.file_name().into_string().ok()?;
      Some((rank(&name)?, name, entry.path()))
    })
    .filter(|(_, _, path)| std::fs::metadata(path).is_ok_and(|meta| meta.is_file()))
    .collect();
  // The name breaks a tie between two spellings on a case-sensitive disk, so the pick is stable.
  found.sort();
  let (_, _, path) = found.into_iter().next()?;
  key_of(&path)
}

/// `foldercover:<stamp>:<uri>` for the picture at `path`.
fn key_of(path: &Path) -> Option<String> {
  let uri = url::Url::from_file_path(path).ok()?;
  let stamp = std::fs::metadata(path)
    .and_then(|meta| meta.modified())
    .ok()
    .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
    .map_or(0, |since| since.as_nanos());
  Some(format!("{PREFIX}{stamp}:{uri}"))
}

/// The file a key stands for, or `None` unless it is a well-formed `foldercover:` key holding a
/// `file:` URI whose path is a file of one of the three names (and no `..`).
fn path_of(key: &str) -> Option<PathBuf> {
  let (stamp, uri) = key.strip_prefix(PREFIX)?.split_once(':')?;
  if stamp.is_empty() || !stamp.bytes().all(|b| b.is_ascii_digit()) {
    return None;
  }
  let uri = url::Url::parse(uri)
    .ok()
    .filter(|uri| uri.scheme() == "file")?;
  let path = uri.to_file_path().ok()?;
  if path.components().any(|part| part == Component::ParentDir) {
    return None;
  }
  rank(path.file_name()?.to_str()?)?;
  Some(path)
}

/// Why a picture is not there.
#[derive(Debug, PartialEq, Eq)]
pub enum Miss {
  /// The key is none of ours, the file is not a regular file, or it is over the limit.
  Refused,
  /// The file cannot be read (gone, no permission).
  Unreadable,
}

/// The picture's bytes, at most `limit`, read on the calling worker thread.
pub fn read(key: &str, limit: u64) -> Result<Vec<u8>, Miss> {
  use std::io::Read;
  let path = path_of(key).ok_or(Miss::Refused)?;
  let meta = std::fs::metadata(&path).map_err(|_| Miss::Unreadable)?;
  if !meta.is_file() || meta.len() > limit {
    return Err(Miss::Refused);
  }
  let mut bytes = Vec::new();
  std::fs::File::open(&path)
    .and_then(|file| file.take(limit + 1).read_to_end(&mut bytes))
    .map_err(|_| Miss::Unreadable)?;
  // The file grew while it was read.
  if bytes.len() as u64 > limit {
    return Err(Miss::Refused);
  }
  Ok(bytes)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn picture(w: u32, h: u32, alpha: u8, format: image::ImageFormat) -> Vec<u8> {
    let image = image::DynamicImage::ImageRgba8(image::RgbaImage::from_fn(w, h, |x, y| {
      image::Rgba([
        (x * 255 / w.max(1)) as u8,
        (y * 255 / h.max(1)) as u8,
        90,
        alpha,
      ])
    }));
    let image = if format == image::ImageFormat::Jpeg {
      image::DynamicImage::ImageRgb8(image.to_rgb8())
    } else {
      image
    };
    let mut out = Vec::new();
    image
      .write_to(&mut std::io::Cursor::new(&mut out), format)
      .unwrap();
    out
  }

  fn put(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, picture(8, 6, 255, image::ImageFormat::Png)).unwrap();
    path
  }

  fn file_of(key: &str) -> PathBuf {
    path_of(key).expect("a valid key")
  }

  #[test]
  fn each_extension_and_any_case_is_found() {
    for name in [
      "playlist-cover.png",
      "playlist-cover.jpg",
      "playlist-cover.jpeg",
      "Playlist-Cover.PNG",
      "PLAYLIST-COVER.JpG",
      "playlist-cover.JPEG",
    ] {
      let dir = tempfile::tempdir().unwrap();
      let path = put(dir.path(), name);
      let key = find_in(dir.path()).unwrap_or_else(|| panic!("{name}"));
      assert!(is_key(&key));
      assert_eq!(file_of(&key), path, "{name}");
    }
  }

  #[test]
  fn png_wins_over_jpg_over_jpeg_and_other_names_do_not_count() {
    let dir = tempfile::tempdir().unwrap();
    for other in [
      "cover.png",
      "playlist-cover.gif",
      "playlist-cover.png.bak",
      "my-playlist-cover.png",
      "playlist-cover",
      ".playlist-cover.png",
    ] {
      put(dir.path(), other);
    }
    assert_eq!(find_in(dir.path()), None);
    put(dir.path(), "playlist-cover.jpeg");
    assert!(find_in(dir.path())
      .unwrap()
      .ends_with("playlist-cover.jpeg"));
    put(dir.path(), "Playlist-Cover.jpg");
    assert!(find_in(dir.path()).unwrap().ends_with("Playlist-Cover.jpg"));
    put(dir.path(), "playlist-cover.PNG");
    assert!(find_in(dir.path()).unwrap().ends_with("playlist-cover.PNG"));
  }

  #[test]
  fn a_folder_called_like_the_picture_and_a_missing_folder_give_none() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("playlist-cover.png")).unwrap();
    assert_eq!(find_in(dir.path()), None);
    assert_eq!(find_in(&dir.path().join("nowhere")), None);
  }

  #[cfg(unix)]
  #[test]
  fn a_linked_picture_counts_and_a_dangling_link_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let real = put(dir.path(), "real.bin");
    std::os::unix::fs::symlink(&real, dir.path().join("playlist-cover.png")).unwrap();
    assert!(find_in(dir.path()).is_some());
    let other = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(
      other.path().join("gone"),
      other.path().join("playlist-cover.png"),
    )
    .unwrap();
    assert_eq!(find_in(other.path()), None);
  }

  #[test]
  fn a_path_with_spaces_percent_and_umlauts_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let odd = dir.path().join("Bj\u{f6}rk 100% a#b?c");
    std::fs::create_dir(&odd).unwrap();
    let path = put(&odd, "playlist-cover.png");
    let key = find_in(&odd).unwrap();
    assert_eq!(file_of(&key), path);
    assert!(read(&key, 1 << 20).is_ok());
  }

  #[test]
  fn another_modification_time_is_another_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = put(dir.path(), "playlist-cover.png");
    let before = find_in(dir.path()).unwrap();
    assert_eq!(
      find_in(dir.path()).unwrap(),
      before,
      "stable while unchanged"
    );
    let later =
      std::fs::metadata(&path).unwrap().modified().unwrap() + std::time::Duration::from_secs(5);
    std::fs::OpenOptions::new()
      .write(true)
      .open(&path)
      .unwrap()
      .set_modified(later)
      .unwrap();
    let after = find_in(dir.path()).unwrap();
    assert_ne!(after, before);
    assert_eq!(file_of(&after), file_of(&before));
  }

  #[test]
  fn the_worker_refuses_every_key_that_is_not_one_of_the_three_files() {
    let dir = tempfile::tempdir().unwrap();
    let ok = put(dir.path(), "playlist-cover.png");
    let uri = |p: &Path| url::Url::from_file_path(p).unwrap().to_string();
    let other = put(dir.path(), "cover.png");
    std::fs::create_dir(dir.path().join("sub")).unwrap();
    let a_dir = dir.path().join("sub").join("playlist-cover.png");
    std::fs::create_dir(&a_dir).unwrap();
    let up = format!("{}/sub/../playlist-cover.png", uri(dir.path()));
    let cases = [
      format!("{PREFIX}1:{}", uri(&other)),
      format!("{PREFIX}1:{}", uri(&a_dir)),
      format!("{PREFIX}1:{}/sub/..", uri(dir.path())),
      format!("{PREFIX}1:{}/..", uri(&ok)),
      format!("{PREFIX}1:{}", uri(dir.path())),
      format!("{PREFIX}1:{}", ok.display()),
      format!("{PREFIX}1:https://i.scdn.co/image/playlist-cover.png"),
      format!("{PREFIX}1:{}", uri(&ok).replace("file:", "http:")),
      format!("{PREFIX}x:{}", uri(&ok)),
      format!("{PREFIX}{}", uri(&ok)),
      format!("{PREFIX}"),
      format!("localcover:{}", uri(&ok)),
      uri(&ok),
    ];
    for key in &cases {
      assert_eq!(read(key, 1 << 20), Err(Miss::Refused), "{key}");
    }
    // A `..` that the URI parser folds away names the real file, which is allowed.
    assert!(read(&format!("{PREFIX}1:{up}"), 1 << 20).is_ok());
    assert!(read(&format!("{PREFIX}1:{}", uri(&ok)), 1 << 20).is_ok());
  }

  #[test]
  fn a_missing_file_is_unreadable_and_a_picture_over_the_limit_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = put(dir.path(), "playlist-cover.png");
    let key = find_in(dir.path()).unwrap();
    let size = std::fs::metadata(&path).unwrap().len();
    assert_eq!(read(&key, size).map(|b| b.len() as u64), Ok(size));
    assert_eq!(read(&key, size - 1), Err(Miss::Refused));
    std::fs::remove_file(&path).unwrap();
    assert_eq!(read(&key, size), Err(Miss::Unreadable));
  }

  #[test]
  fn png_with_transparency_and_jpeg_decode_to_square_textures() {
    use crate::egui_ui::cache::textures::{decode, Size};
    let png = picture(40, 20, 100, image::ImageFormat::Png);
    let image = decode(&png, Size::Card).unwrap();
    assert_eq!(image.size[0], image.size[1], "cut to a square");
    assert!(image.pixels.iter().all(|px| px.a() == 100), "alpha kept");
    let jpeg = picture(30, 50, 255, image::ImageFormat::Jpeg);
    let image = decode(&jpeg, Size::Large).unwrap();
    assert_eq!(image.size[0], image.size[1]);
    assert!(decode(b"not a picture", Size::Card).is_err());
    assert!(decode(&png[..20], Size::Card).is_err(), "a cut-off file");
  }
}
