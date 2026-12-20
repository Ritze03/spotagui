//! Matching the local rows of a Spotify playlist to the files of the music folder. A local row is
//! an entry Spotify holds as `spotify:local:<artist>:<album>:<title>:<seconds>`; the window plays
//! it by finding the scanned file it names (`core::local_entry::LocalIndex`, four tiers: title,
//! artist, album, duration).
//!
//! A [`Matcher`] is built once per scan, by the scan itself (off the engine's tick), and handed to
//! the `Publisher`, which resolves each local row of the open playlist with a hash lookup. It is
//! immutable and cheap to clone (the index is shared), so a change of state (the folder is being
//! read again) swaps the reason without rebuilding anything.

use super::model::{LocalRow, LocalWhy};
use crate::core::local_entry::{parse_uri, Candidate, LocalIndex};
use crate::core::plugin_api::TrackInfo;
use std::sync::Arc;

/// The scanned files and their lookup.
struct Built {
  index: LocalIndex,
  /// The `file://` uri of each file, by its place in the slice the index was built from.
  files: Vec<String>,
}

/// What resolves a local row to a file.
#[derive(Clone)]
pub struct Matcher {
  built: Option<Arc<Built>>,
  /// What an unmatched row says.
  why: LocalWhy,
  /// "Use local files" is off: local rows of a playlist are not matched at all, they stay as
  /// they were before the feature existed.
  off: bool,
  /// "Play local songs" is off: the files are still known (a row keeps its entry, so it can be
  /// removed and moved) but no row resolves to one, so none plays and no session starts.
  silent: bool,
}

impl Default for Matcher {
  fn default() -> Self {
    Matcher::empty(LocalWhy::default())
  }
}

/// The file name of a `file://` uri, "" when it has none.
fn file_name(uri: &str) -> String {
  url::Url::parse(uri)
    .ok()
    .and_then(|url| url.to_file_path().ok())
    .and_then(|path| {
      path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
    })
    .unwrap_or_default()
}

impl Matcher {
  /// A matcher with no files: every row is unmatched, for `why`.
  pub fn empty(why: LocalWhy) -> Matcher {
    Matcher {
      built: None,
      why,
      off: false,
      silent: false,
    }
  }

  /// The matcher while "Use local files" is off: no file, and no row is resolved either.
  pub fn off() -> Matcher {
    Matcher {
      built: None,
      why: LocalWhy::default(),
      off: true,
      silent: false,
    }
  }

  /// Whether the feature is off, so local rows are left alone.
  pub fn is_off(&self) -> bool {
    self.off
  }

  /// The matcher of a finished scan. Heavy for a big folder (one pass over the songs), so the
  /// scan builds it on its own thread.
  pub fn build(songs: &[TrackInfo]) -> Matcher {
    // A song with no uri cannot be played, so it is no candidate.
    let kept: Vec<(&TrackInfo, &str, String)> = songs
      .iter()
      .filter_map(|song| {
        let uri = song.uri.as_deref()?;
        Some((song, uri, file_name(uri)))
      })
      .collect();
    let candidates: Vec<Candidate<'_>> = kept
      .iter()
      .map(|(song, _, name)| Candidate {
        title: &song.name,
        artists: &song.artists,
        album: &song.album,
        duration_ms: song.duration_ms,
        file_name: name,
      })
      .collect();
    Matcher {
      built: Some(Arc::new(Built {
        index: LocalIndex::build(&candidates),
        files: kept.iter().map(|(_, uri, _)| (*uri).to_owned()).collect(),
      })),
      why: LocalWhy::NotFound,
      off: false,
      silent: false,
    }
  }

  /// The same files with another reason for the rows that find none (the folder is being read
  /// again, or no longer set).
  pub fn with_why(&self, why: LocalWhy) -> Matcher {
    Matcher {
      built: self.built.clone(),
      why,
      off: self.off,
      silent: self.silent,
    }
  }

  /// The same matcher with "Play local songs" applied: off, no row resolves to a file.
  pub fn with_playing(&self, playing: bool) -> Matcher {
    Matcher {
      silent: !playing,
      ..self.clone()
    }
  }

  /// Whether any scanned file can be matched (and may be played).
  pub fn has_files(&self) -> bool {
    !self.silent
      && self
        .built
        .as_ref()
        .is_some_and(|built| !built.files.is_empty())
  }

  /// Whether `other` resolves every row the same way.
  pub fn same_as(&self, other: &Matcher) -> bool {
    self.why == other.why
      && self.off == other.off
      && self.silent == other.silent
      && match (&self.built, &other.built) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
      }
  }

  /// The row for the entry `uri`: matched to a file when exactly one fits, else with the reason.
  pub fn resolve(&self, uri: &str) -> LocalRow {
    let found = self
      .built
      .as_ref()
      .filter(|_| !self.silent)
      .zip(parse_uri(uri))
      .and_then(|(built, entry)| {
        let at = built.index.find(&entry)?;
        built.files.get(at).cloned()
      });
    match found {
      Some(file) => LocalRow::matched(uri.to_owned(), file),
      None => LocalRow::unmatched(
        uri.to_owned(),
        if self.silent {
          LocalWhy::PlayingOff
        } else {
          self.why
        },
      ),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::local_entry::{build_uri, join_artists};

  fn song(name: &str, artist: &str, album: &str, seconds: u64, file: &str) -> TrackInfo {
    TrackInfo {
      uri: Some(format!("file:///music/{file}")),
      name: name.to_owned(),
      artists: vec![artist.to_owned()],
      album: album.to_owned(),
      duration_ms: seconds * 1000 + 400,
      is_local: true,
      ..crate::egui_ui::demo::track(name, artist, 1)
    }
  }

  fn entry(song: &TrackInfo) -> String {
    build_uri(
      &join_artists(&song.artists),
      &song.album,
      &song.name,
      song.duration_ms,
    )
  }

  #[test]
  fn an_entry_built_from_a_files_tags_finds_that_file() {
    let a = song("Aria", "Band", "First", 200, "a.mp3");
    let b = song("Brook", "Band", "First", 201, "b.mp3");
    let matcher = Matcher::build(&[a.clone(), b.clone()]);
    let row = matcher.resolve(&entry(&b));
    assert_eq!(row.file.as_deref(), Some("file:///music/b.mp3"));
    assert_eq!(row.cover.as_deref(), Some("localcover:file:///music/b.mp3"));
    assert_eq!(row.uri, entry(&b));
  }

  #[test]
  fn an_entry_with_no_file_is_unmatched_and_says_why() {
    let matcher = Matcher::build(&[song("Aria", "Band", "First", 200, "a.mp3")]);
    let row = matcher.resolve("spotify:local:Other:Album:Nowhere:90");
    assert_eq!(row.file, None);
    assert_eq!(row.why, LocalWhy::NotFound);
    assert!(row.why.text().contains("not in your music folder"));
  }

  #[test]
  fn two_different_songs_that_fit_an_entry_leave_it_unmatched() {
    // Same title and duration, no artist on the entry: both files fit, so none is chosen.
    let matcher = Matcher::build(&[
      song("Intro", "One", "A", 60, "one.mp3"),
      song("Intro", "Two", "B", 60, "two.mp3"),
    ]);
    let row = matcher.resolve("spotify:local:::Intro:60");
    assert_eq!(row.file, None);
  }

  #[test]
  fn a_matcher_with_no_files_gives_the_reason_it_was_made_with() {
    let matcher = Matcher::empty(LocalWhy::NoFolder);
    assert_eq!(
      matcher.resolve("spotify:local:a:b:c:1").why,
      LocalWhy::NoFolder
    );
    let built = Matcher::build(&[song("Aria", "Band", "First", 200, "a.mp3")]);
    let reading = built.with_why(LocalWhy::Waiting);
    assert!(!built.same_as(&reading));
    // The files stay: the old list still matches while the folder is read again.
    assert!(reading
      .resolve(&entry(&song("Aria", "Band", "First", 200, "a.mp3")))
      .file
      .is_some());
    assert!(built.same_as(&built.clone()));
  }

  #[test]
  fn a_file_name_with_an_encoded_space_is_read_back_for_the_title_tier() {
    // An untagged file is named by its stem; Spotify's own app writes the file name as the title.
    let mut plain = song("Some Song", "", "", 100, "Some%20Song.mp3");
    plain.artists.clear();
    let matcher = Matcher::build(&[plain]);
    let row = matcher.resolve("spotify:local:::Some+Song.mp3:100");
    assert!(row.file.is_some(), "{row:?}");
  }

  #[test]
  fn an_off_matcher_has_no_files_and_a_silent_one_keeps_them_but_resolves_none() {
    let songs = [song("Found", "Band", "Album", 200, "found.mp3")];
    let uri = entry(&songs[0]);
    let built = Matcher::build(&songs);
    assert!(built.has_files() && !built.is_off());
    assert!(built.resolve(&uri).file.is_some());
    let silent = built.with_playing(false);
    assert!(!silent.has_files(), "no mixed session may start");
    let row = silent.resolve(&uri);
    assert_eq!((row.file, row.why), (None, LocalWhy::PlayingOff));
    assert!(!silent.same_as(&built));
    assert!(silent.with_playing(true).same_as(&built));
    let off = Matcher::off();
    assert!(off.is_off() && !off.has_files());
    assert!(!off.same_as(&Matcher::default()));
  }

  /// Two people's real song files (`<dir>/host`, `<dir>/guest`): every guest song's entry, as a
  /// party sends it, is looked up in the host's scan. Run by hand with a folder of tagged test
  /// files: `SPOTAGUI_PARTY_FILES=<dir> cargo test ... -- --ignored two_peoples_copies`. A guest
  /// file named `e.*` is another artist's song of the same title and must find nothing.
  #[test]
  #[ignore = "needs a folder of test files (SPOTAGUI_PARTY_FILES)"]
  fn two_peoples_copies_of_real_files_find_each_other() {
    use crate::infra::local::LocalSource;
    let Ok(dir) = std::env::var("SPOTAGUI_PARTY_FILES") else {
      return;
    };
    let scan = |side: &str| {
      LocalSource::new(format!("{dir}/{side}"))
        .all_tracks(&|| false, &|_, _| {})
        .unwrap()
    };
    let (host, guest) = (scan("host"), scan("guest"));
    let matcher = Matcher::build(&host);
    for song in &guest {
      let entry = crate::egui_ui::model::playlist_uri_of(song).unwrap();
      let file = matcher.resolve(&entry).file;
      let name = song.uri.clone().unwrap_or_default();
      eprintln!("{name} -> {entry} -> {file:?}");
      if name.rsplit('/').next().is_some_and(|n| n.starts_with("e.")) {
        assert_eq!(file, None, "{name}");
      } else {
        assert!(file.is_some(), "{name}: {entry}");
      }
    }
  }
}
