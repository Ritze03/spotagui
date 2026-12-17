//! The cover of a subfolder of the music folder that has no `playlist-cover` file: a 2x2 mosaic of
//! its songs' embedded pictures, the way a Spotify playlist without a picture gets one from its
//! first tracks ([`super::mosaic`]). The user asked: "if no playlist cover is available, it should
//! create covers with 4 artworks, like we do for spotify playlists that have no image set".
//!
//! The runtime picks once per scan, on the blocking pool, *after* the song list is published
//! (reading tags is disk work and must not delay the list), and publishes the tree again with the
//! result. The key is an ordinary `mosaic:` key whose four sources are `localcover:` keys with a
//! fingerprint of the picture ([`super::local_art::print_key`]); the fetcher composes it and does
//! not store it (see `local_art`).
//!
//! *Why by content:* every song has its own `localcover:` key even when a whole album shares one
//! picture, and many songs have none, so "the first four songs" would give four copies of one
//! album's cover, or nothing. The pick walks the folder's songs (it and below, list order),
//! skips those without a picture and takes four *different* pictures; fewer make the first over
//! the whole square, none make no cover (the folder keeps its glyph).

use super::local_art;
use super::mosaic;
use crate::egui_ui::local_tree::LocalTree;
use std::collections::HashMap;

/// At most this many songs are read for one folder. *Why:* a folder of thousands of songs that
/// share one picture must not open them all. Above it the songs read are spread evenly over the
/// folder's list, so its subfolders and albums are all looked at, not only the first ones.
pub const MAX_READS: usize = 32;

/// The embedded pictures are read up to the size the cover cache accepts.
const LIMIT: u64 = super::covers::MAX_BYTES;

/// The mosaics of the folders of `tree` that `skip` does not name (those with their own file), as
/// `(folder path, cover key)`. `uris[i]` is the file URI of list entry `i`. Stops when
/// `cancelled`; the result is then not used.
pub fn pick_all(
  tree: &LocalTree,
  uris: &[String],
  skip: &dyn Fn(&str) -> bool,
  cancelled: &dyn Fn() -> bool,
) -> Vec<(String, String)> {
  pick_with(tree, uris, skip, cancelled, &mut |uri| {
    local_art::fingerprint(uri, LIMIT)
  })
}

/// [`pick_all`] with the picture reader given: it answers a fingerprint, or `None` for no picture.
/// A song is read at most once, however many folders it lies below.
fn pick_with(
  tree: &LocalTree,
  uris: &[String],
  skip: &dyn Fn(&str) -> bool,
  cancelled: &dyn Fn() -> bool,
  read: &mut dyn FnMut(&str) -> Option<u64>,
) -> Vec<(String, String)> {
  let mut seen: HashMap<u32, Option<u64>> = HashMap::new();
  let mut out = Vec::new();
  for path in tree.folders() {
    if cancelled() {
      break;
    }
    if skip(path) {
      continue;
    }
    let below = tree.below(path);
    let step = |n: usize| {
      if below.len() <= MAX_READS {
        below[n]
      } else {
        below[n * below.len() / MAX_READS]
      }
    };
    let mut prints: Vec<(u64, String)> = Vec::new();
    for n in 0..below.len().min(MAX_READS) {
      if prints.len() == 4 {
        break;
      }
      let song = step(n);
      let Some(uri) = uris.get(song as usize).filter(|uri| !uri.is_empty()) else {
        continue;
      };
      let print = *seen.entry(song).or_insert_with(|| read(uri));
      if let Some(print) = print.filter(|print| prints.iter().all(|(seen, _)| seen != print)) {
        prints.push((print, local_art::print_key(uri, print)));
      }
    }
    let keys = prints.iter().map(|(_, key)| key.as_str());
    if let Some(four) = mosaic::pick(keys, true) {
      out.push((path.to_owned(), mosaic::key(&four)));
    }
  }
  out
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::plugin_api::TrackInfo;

  fn tree_of(paths: &[&str]) -> (LocalTree, Vec<String>) {
    let uris: Vec<String> = paths.iter().map(|p| format!("file:///m/{p}")).collect();
    let songs: Vec<TrackInfo> = uris
      .iter()
      .map(|uri| TrackInfo {
        uri: Some(uri.clone()),
        ..crate::egui_ui::demo::track("t", "a", 1)
      })
      .collect();
    (LocalTree::build("file:///m", &songs), uris)
  }

  /// Fingerprints by file name: `a1.mp3` and `a2.mp3` carry picture 1 (`name[1]`), `x.mp3` none.
  fn reader(counts: &mut HashMap<String, u32>) -> impl FnMut(&str) -> Option<u64> + '_ {
    move |uri| {
      *counts.entry(uri.to_owned()).or_default() += 1;
      let name = uri.rsplit('/').next()?;
      name.chars().nth(1)?.to_digit(10).map(u64::from)
    }
  }

  fn run(paths: &[&str]) -> (Vec<(String, String)>, HashMap<String, u32>) {
    let (tree, uris) = tree_of(paths);
    let mut counts = HashMap::new();
    let mut out = pick_with(
      &tree,
      &uris,
      &|_| false,
      &|| false,
      &mut reader(&mut counts),
    );
    out.sort();
    (out, counts)
  }

  fn sources_of(key: &str) -> Vec<String> {
    mosaic::sources(key).unwrap().to_vec()
  }

  #[test]
  fn four_different_pictures_make_the_mosaic_skipping_songs_without_one() {
    let (out, _) = run(&[
      "F/x.mp3", "F/a1.mp3", "F/a1.mp3", "F/b2.mp3", "F/c3.mp3", "F/d4.mp3",
    ]);
    assert_eq!(out.len(), 1);
    let sources = sources_of(&out[0].1);
    assert_eq!(sources.len(), 4);
    for (source, n) in sources.iter().zip(["1", "2", "3", "4"]) {
      assert!(source.starts_with("localcover:file:///m/F/"), "{source}");
      assert!(source.ends_with(&format!("{:016x}", n.parse::<u64>().unwrap())));
    }
  }

  #[test]
  fn one_album_with_one_picture_gives_that_picture_over_the_whole_square() {
    let (out, _) = run(&["F/a1.mp3", "F/b1.mp3", "F/c1.mp3"]);
    let sources = sources_of(&out[0].1);
    assert!(sources.iter().all(|s| *s == sources[0]), "{sources:?}");
  }

  fn distinct(key: &str) -> usize {
    sources_of(key)
      .into_iter()
      .collect::<std::collections::HashSet<_>>()
      .len()
  }

  #[test]
  fn the_first_songs_of_one_album_do_not_hide_the_other_albums_behind() {
    let (out, _) = run(&[
      "F/a1.mp3", "F/b1.mp3", "F/c1.mp3", "F/d1.mp3", "F/e1.mp3", "F/f2.mp3", "F/g3.mp3",
      "F/h4.mp3",
    ]);
    assert_eq!(distinct(&out[0].1), 4);
  }

  #[test]
  fn a_nested_folders_parent_uses_the_songs_below_it() {
    let (out, _) = run(&[
      "P/F/a1.mp3",
      "P/F/b1.mp3",
      "P/G/c2.mp3",
      "P/H/d3.mp3",
      "P/H/e4.mp3",
    ]);
    let get = |path: &str| out.iter().find(|(p, _)| p == path).unwrap().1.clone();
    assert_eq!(distinct(&get("P")), 4);
    assert_eq!(distinct(&get("P/F")), 1);
    assert_eq!(
      distinct(&get("P/H")),
      1,
      "two pictures: the first over the square"
    );
  }

  #[test]
  fn no_picture_means_no_cover_and_the_top_and_skipped_folders_get_none() {
    let (out, _) = run(&["F/x.mp3", "F/y.mp3"]);
    assert!(out.is_empty());
    let (tree, uris) = tree_of(&["F/a1.mp3", "G/b2.mp3"]);
    let mut counts = HashMap::new();
    let out = pick_with(
      &tree,
      &uris,
      &|p| p == "F",
      &|| false,
      &mut reader(&mut counts),
    );
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].0, "G");
  }

  #[test]
  fn a_song_is_read_once_and_a_huge_folder_reads_only_a_spread_sample() {
    let paths: Vec<String> = (0..500).map(|n| format!("P/F/s{n}.mp3")).collect();
    let mut all: Vec<&str> = paths.iter().map(String::as_str).collect();
    all.push("P/G/z9.mp3");
    let (out, counts) = run(&all);
    assert!(counts.values().all(|n| *n == 1), "each song at most once");
    // F is read at most MAX_READS, P (below F and G) reuses those and adds its own sample.
    assert!(counts.len() <= 2 * MAX_READS + 1, "{}", counts.len());
    assert_eq!(out.len(), 3);
  }

  #[test]
  fn a_cancelled_pick_stops() {
    let (tree, uris) = tree_of(&["F/a1.mp3"]);
    let out = pick_with(&tree, &uris, &|_| false, &|| true, &mut |_| Some(1));
    assert!(out.is_empty());
  }
}
