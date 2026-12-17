//! The folders of the music folder, for the "Folders" view of the Local files page: a tree made
//! once from the scanned songs' file URIs (no second walk of the disk), published with the list.
//! Pure data: the runtime builds it, the window reads it.
//!
//! A folder is identified by its path below the music folder, as the part of the songs' own
//! percent-encoded `file://` URIs (`Band/Album%201`, `""` for the music folder itself). *Why:* the
//! URIs are already how the songs are told apart, the encoding holds names with spaces, `%`, emoji
//! and bytes that are no UTF-8 exactly, and two folders with one name at different places have
//! different paths, so they are never mixed up.

use super::model::{Card, CardKind};
use crate::core::plugin_api::TrackInfo;
use std::collections::HashMap;

/// The start of a folder tile's id (`local:folder:<path>`): never a Spotify URI, so nothing that
/// takes a playlist or a rootlist folder ever mistakes it for one.
pub const FOLDER_URI: &str = "local:folder:";

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Node {
  /// The subfolders' paths, by name (ignoring case).
  subs: Vec<String>,
  /// The songs lying directly in the folder, as indices into the Local files list.
  direct: Vec<u32>,
  /// Every song in the folder and below it, as indices in the list's own order.
  below: Vec<u32>,
  /// The folder's cover key: its own `playlist-cover` picture (`cache::folder_art`), else the
  /// mosaic of its songs' pictures (`cache::folder_mosaic`).
  cover: Option<String>,
}

/// The music folder's folders, each with its songs. Empty before a scan has answered.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LocalTree {
  nodes: HashMap<String, Node>,
}

impl LocalTree {
  /// The tree of `songs` (the Local files list, in order) under the music folder whose `file://`
  /// URI is `root_uri`. A song outside it, or with no URI, counts as lying in the top folder.
  pub fn build(root_uri: &str, songs: &[TrackInfo]) -> LocalTree {
    let prefix = format!("{}/", root_uri.trim_end_matches('/'));
    let mut nodes: HashMap<String, Node> = HashMap::new();
    for (index, song) in songs.iter().enumerate() {
      let index = index as u32;
      let path = song
        .uri
        .as_deref()
        .and_then(|uri| uri.strip_prefix(&prefix))
        .unwrap_or("");
      let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
      nodes.entry(String::new()).or_default().below.push(index);
      let mut at = 0;
      while at < folder.len() {
        let end = folder[at..].find('/').map_or(folder.len(), |n| at + n);
        let (parent, own) = (&folder[..at.saturating_sub(1)], &folder[..end]);
        if !nodes.contains_key(own) {
          nodes
            .entry(parent.to_owned())
            .or_default()
            .subs
            .push(own.to_owned());
        }
        nodes.entry(own.to_owned()).or_default().below.push(index);
        at = end + 1;
      }
      nodes
        .entry(folder.to_owned())
        .or_default()
        .direct
        .push(index);
    }
    for node in nodes.values_mut() {
      node
        .subs
        .sort_by_cached_key(|path| (natural_key(&Self::name(path)), path.clone()));
    }
    LocalTree { nodes }
  }

  /// Every folder of the tree below the top, by path.
  pub fn folders(&self) -> impl Iterator<Item = &str> {
    self
      .nodes
      .keys()
      .map(String::as_str)
      .filter(|path| !path.is_empty())
  }

  /// Gives folders their picture: `(path, key)` pairs from the scan. A path that is not a folder
  /// of the tree, and the top, are ignored: only folders with songs below them matter, and the
  /// top level keeps its glyph. *Why per folder only:* the user asked for a folder's own file, so
  /// nothing is inherited from or by another folder.
  pub fn set_covers(&mut self, found: impl IntoIterator<Item = (String, String)>) {
    for (path, key) in found {
      if let Some(node) = self.nodes.get_mut(&path).filter(|_| !path.is_empty()) {
        node.cover = Some(key);
      }
    }
  }

  /// Gives folders their mosaic (`cache::folder_mosaic`): `(path, key)` pairs, applied after the
  /// list is out. A folder that already has a cover (its `playlist-cover` file wins), the top and
  /// a path that is no folder are left alone.
  pub fn set_mosaics(&mut self, found: impl IntoIterator<Item = (String, String)>) {
    for (path, key) in found {
      if let Some(node) = self.nodes.get_mut(&path) {
        if !path.is_empty() && node.cover.is_none() {
          node.cover = Some(key);
        }
      }
    }
  }

  /// The cover key of the subfolder `path` (`None` for the top and for a folder without one).
  pub fn cover(&self, path: &str) -> Option<&str> {
    self.nodes.get(path)?.cover.as_deref()
  }

  /// The folder itself when it is in the tree, else its nearest parent that is, else the top.
  /// *Why:* a folder can vanish between two scans, and a remembered one may no longer exist.
  pub fn nearest<'a>(&self, path: &'a str) -> &'a str {
    let mut path = path;
    while !path.is_empty() && !self.nodes.contains_key(path) {
      path = Self::parent(path);
    }
    path
  }

  /// The subfolders of `path`, in name order.
  pub fn subs(&self, path: &str) -> &[String] {
    self.nodes.get(path).map_or(&[], |node| &node.subs)
  }

  /// The songs lying directly in `path`, as indices into the Local files list.
  pub fn direct(&self, path: &str) -> &[u32] {
    self.nodes.get(path).map_or(&[], |node| &node.direct)
  }

  /// Every song in `path` and below it, in the list's order.
  pub fn below(&self, path: &str) -> &[u32] {
    self.nodes.get(path).map_or(&[], |node| &node.below)
  }

  /// The folder above `path` (the top for a folder of the top level).
  pub fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
  }

  /// The folder's own name as it is written on disk (a name that is no UTF-8 shows lossily).
  pub fn name(path: &str) -> String {
    let last = path.rsplit('/').next().unwrap_or(path);
    percent_encoding::percent_decode_str(last)
      .decode_utf8_lossy()
      .into_owned()
  }

  /// The tile of the subfolder `path`: its name and how many songs lie in it and below.
  pub fn tile(&self, path: &str) -> Card {
    Card {
      kind: CardKind::Folder,
      uri: format!("{FOLDER_URI}{path}"),
      name: Self::name(path),
      sub: super::catalogue::count_label(self.below(path).len() as u32, "song", "songs"),
      image_url: self.cover(path).map(str::to_owned),
      pinned: false,
    }
  }
}

/// A name's sort key: lower case, and a run of digits counts by its value, so `Album 2` comes
/// before `Album 10`.
fn natural_key(name: &str) -> Vec<(bool, u128, String)> {
  let lower = name.to_lowercase();
  let mut key = Vec::new();
  let mut rest = lower.as_str();
  while !rest.is_empty() {
    let digits = rest.starts_with(|c: char| c.is_ascii_digit());
    let end = rest
      .find(|c: char| c.is_ascii_digit() != digits)
      .unwrap_or(rest.len());
    let (run, tail) = rest.split_at(end);
    // A run too long for a number (or none) sorts as text.
    match run.parse::<u128>() {
      Ok(n) if digits => key.push((false, n, String::new())),
      _ => key.push((true, 0, run.to_owned())),
    }
    rest = tail;
  }
  key
}

/// The folder path a tile or link of the disk view stands for (`None` for any other card).
pub fn folder_of(uri: &str) -> Option<&str> {
  uri.strip_prefix(FOLDER_URI)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn song(uri: &str) -> TrackInfo {
    TrackInfo {
      uri: Some(uri.to_owned()),
      ..crate::egui_ui::demo::track("t", "a", 1)
    }
  }

  fn tree(paths: &[&str]) -> LocalTree {
    let songs: Vec<TrackInfo> = paths
      .iter()
      .map(|path| song(&format!("file:///music/{path}")))
      .collect();
    LocalTree::build("file:///music", &songs)
  }

  #[test]
  fn folders_nest_as_deep_as_the_disk_and_songs_lie_beside_their_subfolders() {
    let tree = tree(&[
      "a.mp3",
      "Band/b.mp3",
      "Band/Album/c.mp3",
      "Band/Album/d.mp3",
    ]);
    assert_eq!(tree.subs(""), ["Band"]);
    assert_eq!(tree.direct(""), [0]);
    assert_eq!(tree.below(""), [0, 1, 2, 3]);
    assert_eq!(tree.subs("Band"), ["Band/Album"]);
    assert_eq!(
      (tree.direct("Band"), tree.below("Band")),
      (&[1][..], &[1, 2, 3][..])
    );
    assert_eq!(tree.direct("Band/Album"), [2, 3]);
    assert!(tree.subs("Band/Album").is_empty());
  }

  #[test]
  fn two_folders_with_one_name_at_different_places_stay_apart() {
    let tree = tree(&["x/Live/a.mp3", "y/Live/b.mp3", "y/Live/c.mp3"]);
    assert_eq!(tree.direct("x/Live"), [0]);
    assert_eq!(tree.direct("y/Live"), [1, 2]);
    assert_eq!(tree.subs("x"), ["x/Live"]);
    assert_eq!(LocalTree::name("x/Live"), LocalTree::name("y/Live"));
    assert_eq!(tree.tile("y/Live").sub, "2 songs");
  }

  #[test]
  fn a_folder_without_songs_anywhere_below_is_not_in_the_tree() {
    // Only songs make folders: an empty folder never reaches the scan's list.
    let tree = tree(&["a/b/c.mp3"]);
    assert_eq!(tree.subs(""), ["a"]);
    assert!(tree.subs("empty").is_empty() && tree.below("empty").is_empty());
    assert_eq!(tree.nearest("empty"), "");
  }

  #[test]
  fn odd_names_keep_their_own_path_and_show_decoded() {
    let tree = tree(&["a%20b/%25%20x/s.mp3", "%F0%9F%8E%B5/t.mp3", "bad%FF/u.mp3"]);
    assert_eq!(tree.subs(""), ["a%20b", "bad%FF", "%F0%9F%8E%B5"]);
    assert_eq!(LocalTree::name("a%20b/%25%20x"), "% x");
    assert_eq!(LocalTree::name("%F0%9F%8E%B5"), "\u{1f3b5}");
    assert_eq!(LocalTree::name("bad%FF"), "bad\u{fffd}");
    assert_eq!(tree.direct("a%20b/%25%20x"), [0]);
  }

  #[test]
  fn numbers_in_names_sort_by_value() {
    let tree = tree(&["Album 10/1.mp3", "Album 2/1.mp3", "album 1/1.mp3"]);
    assert_eq!(tree.subs(""), ["album 1", "Album 2", "Album 10"]);
  }

  #[test]
  fn subfolders_sort_by_name_ignoring_case() {
    let tree = tree(&["beta/1.mp3", "Alpha/1.mp3", "alpha2/1.mp3", "Zed/1.mp3"]);
    assert_eq!(tree.subs(""), ["Alpha", "alpha2", "beta", "Zed"]);
  }

  #[test]
  fn counts_include_everything_below_and_the_nearest_folder_falls_back_upwards() {
    let tree = tree(&["a/b/1.mp3", "a/b/2.mp3", "a/3.mp3"]);
    assert_eq!(tree.tile("a").sub, "3 songs");
    assert_eq!(tree.tile("a/b").sub, "2 songs");
    assert_eq!(tree.nearest("a/b"), "a/b");
    assert_eq!(tree.nearest("a/gone/deeper"), "a");
    assert_eq!(tree.nearest("gone/deeper"), "");
    assert_eq!(LocalTree::parent("a/b"), "a");
    assert_eq!(LocalTree::parent("a"), "");
  }

  #[test]
  fn a_song_outside_the_root_or_without_a_uri_lies_in_the_top_folder() {
    let mut songs = vec![
      song("file:///elsewhere/x.mp3"),
      song("file:///music/a/y.mp3"),
    ];
    songs[0].uri = Some("file:///elsewhere/x.mp3".into());
    let tree = LocalTree::build("file:///music/", &songs);
    assert_eq!(tree.direct(""), [0]);
    assert_eq!(tree.direct("a"), [1]);
  }

  #[test]
  fn a_tile_id_is_never_a_spotify_uri_and_reads_back() {
    let card = tree(&["a/b/1.mp3"]).tile("a/b");
    assert_eq!(card.kind, CardKind::Folder);
    assert!(!card.uri.starts_with("spotify:"));
    assert_eq!(folder_of(&card.uri), Some("a/b"));
    assert_eq!(folder_of("spotify:user:me:folder:f"), None);
  }

  #[test]
  fn a_folder_cover_goes_on_that_folders_tile_only_and_never_on_the_top_or_a_stranger() {
    let mut tree = tree(&[
      "a/b/1.mp3",
      "a/2.mp3",
      "c/3.mp3",
      "x/Live/4.mp3",
      "y/Live/5.mp3",
    ]);
    tree.set_covers([
      (
        "a".to_owned(),
        "foldercover:1:file:///music/a/playlist-cover.png".to_owned(),
      ),
      (
        "".to_owned(),
        "foldercover:1:file:///music/playlist-cover.png".to_owned(),
      ),
      (
        "nowhere".to_owned(),
        "foldercover:1:file:///music/nowhere/playlist-cover.png".to_owned(),
      ),
      (
        "y/Live".to_owned(),
        "foldercover:2:file:///music/y/Live/playlist-cover.jpg".to_owned(),
      ),
    ]);
    assert_eq!(
      tree.tile("a").image_url.as_deref(),
      Some("foldercover:1:file:///music/a/playlist-cover.png")
    );
    // Not inherited by a subfolder, nor from it.
    assert_eq!(tree.tile("a/b").image_url, None);
    assert_eq!(tree.tile("c").image_url, None);
    assert_eq!(tree.cover(""), None, "the top keeps its glyph");
    assert_eq!(tree.cover("nowhere"), None);
    // Two folders with one name at different places keep their own.
    assert_eq!(tree.tile("x/Live").image_url, None);
    assert!(tree.tile("y/Live").image_url.is_some());
    assert_eq!(tree.folders().count(), 7);
  }
}
