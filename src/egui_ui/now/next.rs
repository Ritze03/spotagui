//! The next track ahead of time: when the playing track is within ten seconds of its end, the
//! covers of the track expected next are fetched into the cover cache, in the sizes the playing
//! surfaces use, so the switch finds them ready. The fetch is asked for once per expected track.

use crate::egui_ui::cache::{Covers, Size};
use crate::egui_ui::model::Snapshot;
use std::time::Instant;

/// How long before the end the next cover is fetched.
pub const AHEAD_MS: u64 = 10_000;

/// The sizes the now-playing surfaces draw (the left column's cover, the bar's thumbnail).
const SIZES: [Size; 2] = [Size::Large, Size::Thumb];

/// Which expected track the covers were last asked for.
#[derive(Debug, Default)]
pub struct Preloaded(Option<String>);

/// The cover URL to fetch now, if any: the expected next track's, once the playing track has
/// `AHEAD_MS` or less left and that track was not asked for yet.
pub fn due(
  remaining_ms: Option<u64>,
  next_uri: Option<&str>,
  next_cover: Option<&str>,
  done: &mut Preloaded,
) -> Option<String> {
  if remaining_ms? > AHEAD_MS {
    return None;
  }
  let uri = next_uri?;
  if done.0.as_deref() == Some(uri) {
    return None;
  }
  done.0 = Some(uri.to_owned());
  next_cover.map(str::to_owned)
}

/// Asks the cover cache for the expected next track's covers when they are due.
pub fn preload(view: &Snapshot, covers: &Covers, at: Instant, done: &mut Preloaded) {
  let Some(item) = view.playback.item.as_ref() else {
    return;
  };
  let remaining = (item.duration_ms > 0).then(|| {
    u64::from(item.duration_ms).saturating_sub(view.position.at(
      at,
      item.is_playing,
      item.duration_ms,
    ))
  });
  let next = view.queue.expected_next();
  let found = due(
    remaining,
    next.as_ref().and_then(|track| track.uri.as_deref()),
    next.as_ref().and_then(|track| track.image_url.as_deref()),
    done,
  );
  if let Some(url) = found {
    for size in SIZES {
      covers.preload(&url, size);
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_next_cover_is_asked_for_only_in_the_last_ten_seconds() {
    let mut done = Preloaded::default();
    let ask = |remaining, done: &mut Preloaded| {
      due(remaining, Some("t:next"), Some("http://c/next.jpg"), done)
    };
    assert_eq!(ask(Some(10_001), &mut done), None);
    assert_eq!(ask(None, &mut done), None);
    assert_eq!(
      ask(Some(10_000), &mut done).as_deref(),
      Some("http://c/next.jpg")
    );
  }

  #[test]
  fn it_is_asked_once_per_track_not_once_per_frame() {
    let mut done = Preloaded::default();
    assert!(due(Some(5_000), Some("t:a"), Some("u"), &mut done).is_some());
    assert!(due(Some(4_000), Some("t:a"), Some("u"), &mut done).is_none());
    assert!(due(Some(4_000), Some("t:b"), Some("v"), &mut done).is_some());
  }

  #[test]
  fn a_next_track_without_a_cover_is_not_asked_again() {
    let mut done = Preloaded::default();
    assert_eq!(due(Some(1_000), Some("t:a"), None, &mut done), None);
    assert_eq!(done.0.as_deref(), Some("t:a"));
  }
}
