//! The runtime half of a playlist that mixes Spotify songs with local files: it reads a
//! playlist's order when the engine asks (`App::mixed_take_read`), resolves the local entries to
//! files with the scan's matcher and hands the engine a plain list (`App::mixed_order_read`).
//!
//! Why here and not in the engine: the matcher belongs to the local library (`local_library.rs`),
//! and the read goes through the request funnel like every membership read.

use crate::core::app::App;
use crate::core::local_entry::is_local_uri;
use crate::core::mixed_plan::Entry;
use crate::egui_ui::local_match::Matcher;
use tokio::sync::mpsc::UnboundedSender;

/// A read that finished.
pub struct Read {
  pub playlist: String,
  /// `None` when the playlist could not be read.
  pub entries: Option<Vec<Entry>>,
  /// The service refused the read for good (403, 404): not asked again until an edit.
  pub refused: bool,
}

/// Every uri of a playlist as the playlist holds it, each local one resolved to its file (or
/// marked unplayable).
pub fn resolve(matcher: &Matcher, uris: Vec<String>) -> Vec<Entry> {
  uris
    .into_iter()
    .map(|uri| {
      if !is_local_uri(&uri) {
        return Entry::spotify(uri);
      }
      match matcher.resolve(&uri).file {
        Some(file) => Entry::local(uri, file),
        None => Entry::skipped(uri),
      }
    })
    .collect()
}

/// Starts the read the engine asked for, if it asked.
pub fn kick(app: &mut App, matcher: &Matcher, tx: &UnboundedSender<Read>) {
  let Some(playlist) = app.mixed_take_read() else {
    return;
  };
  let matcher = matcher.clone();
  let tx = tx.clone();
  tokio::spawn(async move {
    let read = super::read_uris(&playlist).await;
    // `Skip` is the funnel's answer for a playlist that is closed to us (403/404).
    let refused = matches!(read, Err(super::Outcome::Skip));
    let entries = read.ok().map(|uris| resolve(&matcher, uris));
    let _ = tx.send(Read {
      playlist,
      entries,
      refused,
    });
  });
}

/// Tells the engine whether a library exists to match against, when the matcher changed.
pub fn sync(app: &mut App, matcher: &Matcher, seen: &mut Matcher) {
  if matcher.same_as(seen) {
    return;
  }
  *seen = matcher.clone();
  app.mixed_set_library(matcher.has_files());
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::local_entry::{build_uri, join_artists};
  use crate::core::plugin_api::TrackInfo;

  fn song(name: &str, file: &str) -> TrackInfo {
    TrackInfo {
      uri: Some(format!("file:///music/{file}")),
      name: name.to_owned(),
      artists: vec!["Artist".to_owned()],
      album: "Album".to_owned(),
      duration_ms: 200_000,
      generated_name: None,
      id: None,
      album_id: None,
      artist_refs: vec![],
      is_playable: true,
      is_local: false,
      track_number: 0,
      explicit: false,
      image_url: None,
      release_date: None,
    }
  }

  fn entry_of(name: &str) -> String {
    build_uri(&join_artists(&["Artist"]), "Album", name, 200_000)
  }

  #[test]
  fn a_playlists_uris_become_spotify_local_and_unplayable_entries() {
    let matcher = Matcher::build(&[song("Found", "found.mp3")]);
    let local = entry_of("Found");
    let gone = entry_of("Gone");
    let entries = resolve(
      &matcher,
      vec!["spotify:track:a".to_owned(), local.clone(), gone.clone()],
    );
    assert_eq!(entries[0], Entry::spotify("spotify:track:a"));
    assert_eq!(entries[1], Entry::local(local, "file:///music/found.mp3"));
    assert_eq!(entries[2], Entry::skipped(gone));
  }

  #[test]
  fn no_files_means_no_library() {
    assert!(!Matcher::default().has_files());
    assert!(Matcher::build(&[song("Found", "found.mp3")]).has_files());
  }
}
