//! The local songs of a mixed playlist in the Queue tab's continuation ("Next from ..."): the
//! engine says which songs follow and where (`App::mixed_upcoming`); this lays them over the
//! queue view the publisher built, as rows between Spotify's own.
//!
//! Spotify's list stays what the engine holds: every Spotify row keeps its engine index in
//! `QueueView::origin`, and a local row has none (`NO_ENGINE_PLACE`) and is addressed through
//! `QueueView::locals` instead.

use super::model::{local_cover_key, LocalNext, QueueView, NO_ENGINE_PLACE};
use crate::core::app::MixedNext;
use crate::core::local_entry::parse_uri;
use crate::core::plugin_api::{QueueItemSnapshot, TrackInfo};

/// The uris of the continuation's Spotify items (those after the hand-queued ones), in the order
/// the engine holds them; an item with no uri is an empty string. What `App::mixed_upcoming`
/// takes.
pub fn context_uris(view: &QueueView) -> Vec<String> {
  let manual = view.manual.min(view.spotify.items.len());
  view.spotify.items[manual..]
    .iter()
    .map(|item| {
      item
        .track
        .as_ref()
        .and_then(|track| track.uri.clone())
        .or_else(|| {
          item
            .episode
            .as_ref()
            .and_then(|episode| episode.uri.clone())
        })
        .unwrap_or_default()
    })
    .collect()
}

/// The row of a local song: the scanned file's own tags when the scan has it, else what the
/// playlist's entry says (title, artist, album and whole seconds), with the file's cover either
/// way.
fn local_track(file: &str, entry: &str, scanned: &[TrackInfo]) -> TrackInfo {
  let mut track = scanned
    .iter()
    .find(|song| song.uri.as_deref() == Some(file))
    .cloned()
    .unwrap_or_else(|| {
      let parsed = parse_uri(entry);
      TrackInfo {
        generated_name: None,
        uri: Some(file.to_owned()),
        name: parsed
          .as_ref()
          .map_or_else(String::new, |p| p.title.clone()),
        artists: parsed
          .as_ref()
          .map(|p| p.artist.clone())
          .filter(|artist| !artist.trim().is_empty())
          .into_iter()
          .collect(),
        album: parsed
          .as_ref()
          .map_or_else(String::new, |p| p.album.clone()),
        duration_ms: parsed.as_ref().map_or(0, |p| p.seconds * 1000),
        id: None,
        album_id: None,
        artist_refs: Vec::new(),
        is_playable: true,
        is_local: false,
        track_number: 0,
        explicit: false,
        image_url: None,
        release_date: None,
      }
    });
  track.image_url = local_cover_key(file);
  track
}

/// Replaces the continuation of `view` with `next`: Spotify rows by their index in the engine's
/// list (as `context_uris` gave it) and local songs from `scanned` (the music folder's songs).
/// Rows before the continuation (the hand-queued ones) are left alone. A `next` that is exactly
/// the engine's own list changes nothing, so a playlist with no local song in the way keeps the
/// view it had.
pub fn lay(view: &mut QueueView, next: Vec<MixedNext>, scanned: &[TrackInfo]) {
  let manual = view.manual.min(view.spotify.items.len());
  let tail = view.spotify.items.len() - manual;
  let same = next.len() == tail
    && next
      .iter()
      .enumerate()
      .all(|(at, item)| *item == MixedNext::Spotify(at));
  if same {
    return;
  }
  if view.origin.len() != view.spotify.items.len() {
    view.origin = (0..view.spotify.items.len()).collect();
  }
  let items = view.spotify.items.split_off(manual);
  let origin = view.origin.split_off(manual);
  view.locals.clear();
  for item in next {
    match item {
      MixedNext::Spotify(at) => {
        if let (Some(item), Some(&place)) = (items.get(at), origin.get(at)) {
          view.spotify.items.push(item.clone());
          view.origin.push(place);
        }
      }
      // A song of a sorted or filtered view the player does not list there.
      MixedNext::Named { entry, track } => {
        view.locals.push(LocalNext {
          at: view.spotify.items.len(),
          entry,
          uri: track.uri.clone().unwrap_or_default(),
        });
        view.spotify.items.push(QueueItemSnapshot {
          kind: "track".to_owned(),
          track: Some(*track),
          episode: None,
        });
        view.origin.push(NO_ENGINE_PLACE);
      }
      MixedNext::Local { entry, uri, file } => {
        view.locals.push(LocalNext {
          at: view.spotify.items.len(),
          entry,
          uri: uri.clone(),
        });
        view.spotify.items.push(QueueItemSnapshot {
          kind: "track".to_owned(),
          track: Some(local_track(&file, &uri, scanned)),
          episode: None,
        });
        view.origin.push(NO_ENGINE_PLACE);
      }
    }
  }
}

/// Replaces the continuation of `view` with the rows a sorted list plays next
/// (`App::sorted_upcoming`): the list's own order, not the player's. Each row starts the list at
/// its place (`QueueView::locals`, as a mixed playlist's local song does), because the player's
/// own list may not hold it where it is shown.
pub fn lay_sorted(view: &mut QueueView, next: Vec<(usize, TrackInfo)>) {
  let manual = view.manual.min(view.spotify.items.len());
  if view.origin.len() != view.spotify.items.len() {
    view.origin = (0..view.spotify.items.len()).collect();
  }
  view.spotify.items.truncate(manual);
  view.origin.truncate(manual);
  view.locals.clear();
  for (entry, track) in next {
    let uri = track.uri.clone().unwrap_or_default();
    view.locals.push(LocalNext {
      at: view.spotify.items.len(),
      entry,
      uri,
    });
    view.spotify.items.push(QueueItemSnapshot {
      kind: "track".to_owned(),
      track: Some(track),
      episode: None,
    });
    view.origin.push(NO_ENGINE_PLACE);
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::test_helpers::queued_track;

  #[test]
  fn a_sorted_list_replaces_the_players_continuation_and_keeps_the_hand_queued_rows() {
    let mut queue = view(&["q", "x", "y"], 1);
    let next = vec![
      (4, queued_track("spotify:track:b", "b")),
      (5, queued_track("spotify:track:a", "a")),
    ];
    lay_sorted(&mut queue, next);
    let names: Vec<String> = queue
      .spotify
      .items
      .iter()
      .map(|item| {
        item
          .track
          .as_ref()
          .map(|t| t.name.clone())
          .unwrap_or_default()
      })
      .collect();
    assert_eq!(names, ["q", "b", "a"]);
    assert_eq!(queue.origin, [0, NO_ENGINE_PLACE, NO_ENGINE_PLACE]);
    assert_eq!(queue.local_at(1).map(|l| l.entry), Some(4));
    assert_eq!(
      queue.local_at(2).map(|l| l.uri.as_str()),
      Some("spotify:track:a")
    );
  }

  fn item(name: &str) -> QueueItemSnapshot {
    QueueItemSnapshot::from_playable(&crate::core::plugin_api::PlayableInfo::Track(queued_track(
      &format!("spotify:track:{name}"),
      name,
    )))
  }

  fn view(names: &[&str], manual: usize) -> QueueView {
    let mut view = QueueView::default();
    view.spotify.items = names.iter().map(|name| item(name)).collect();
    view.origin = (0..names.len()).collect();
    view.manual = manual;
    view
  }

  fn local(entry: usize, name: &str) -> MixedNext {
    MixedNext::Local {
      entry,
      uri: format!("spotify:local:Band:Disc:{name}:200"),
      file: format!("file:///music/{name}.mp3"),
    }
  }

  fn titles(view: &QueueView) -> Vec<String> {
    view.titles()
  }

  #[test]
  fn local_songs_sit_between_the_spotify_rows_and_keep_their_engine_places() {
    let mut queue = view(&["r5", "r6"], 0);
    lay(
      &mut queue,
      vec![
        local(2, "r3"),
        MixedNext::Spotify(0),
        local(3, "r4"),
        MixedNext::Spotify(1),
      ],
      &[],
    );
    assert_eq!(titles(&queue), ["r3", "r5", "r4", "r6"]);
    assert_eq!(queue.origin, [NO_ENGINE_PLACE, 0, NO_ENGINE_PLACE, 1]);
    assert_eq!(queue.engine_index(1), 0);
    assert_eq!(queue.engine_index(3), 1);
    assert_eq!(queue.shown_place(1), Some(3));
    let places: Vec<_> = queue.locals.iter().map(|l| (l.at, l.entry)).collect();
    assert_eq!(places, [(0, 2), (2, 3)]);
  }

  #[test]
  fn a_local_row_shows_the_scanned_files_tags_and_cover() {
    let mut queue = view(&["r5"], 0);
    let mut song = queued_track("file:///music/r3.mp3", "Real Title");
    song.artists = vec!["Real Artist".to_owned()];
    song.duration_ms = 201_000;
    lay(&mut queue, vec![local(2, "r3")], &[song]);
    let row = queue.row(0).unwrap();
    assert_eq!(row.title, "Real Title");
    assert_eq!(row.artists, "Real Artist");
    assert_eq!(row.track.as_ref().unwrap().duration_ms, 201_000);
    assert_eq!(
      row.image_url.as_deref(),
      Some("localcover:file:///music/r3.mp3")
    );
  }

  #[test]
  fn a_local_row_with_no_scanned_file_shows_what_its_entry_says() {
    let mut queue = view(&[], 0);
    lay(&mut queue, vec![local(2, "r3")], &[]);
    let row = queue.row(0).unwrap();
    assert_eq!(row.title, "r3");
    assert_eq!(row.artists, "Band");
    assert_eq!(row.track.as_ref().unwrap().duration_ms, 200_000);
    assert_eq!(row.uri.as_deref(), Some("file:///music/r3.mp3"));
  }

  #[test]
  fn the_hand_queued_rows_stay_in_front_of_the_continuation() {
    let mut queue = view(&["q1", "r5"], 1);
    lay(&mut queue, vec![local(2, "r3"), MixedNext::Spotify(0)], &[]);
    assert_eq!(titles(&queue), ["q1", "r3", "r5"]);
    assert_eq!(queue.context_start(), 1);
    assert_eq!(queue.origin, [0, NO_ENGINE_PLACE, 1]);
    assert_eq!(context_uris(&view(&["q1", "r5"], 1)), ["spotify:track:r5"]);
  }

  #[test]
  fn the_engines_own_list_is_left_as_it_is() {
    let mut queue = view(&["r5", "r6"], 0);
    let before = queue.clone();
    lay(
      &mut queue,
      vec![MixedNext::Spotify(0), MixedNext::Spotify(1)],
      &[],
    );
    assert_eq!(queue, before);
  }

  #[test]
  fn dropping_stale_rows_keeps_the_places_of_the_rest() {
    let mut queue = view(&["old", "r5"], 0);
    lay(&mut queue, vec![local(3, "r4"), MixedNext::Spotify(1)], &[]);
    assert_eq!(titles(&queue), ["r4", "r5"]);
    assert_eq!(queue.engine_index(1), 1);
  }

  #[test]
  fn a_play_now_on_a_spotify_row_drops_the_local_rows_before_it_and_moves_the_rest_up() {
    let mut queue = view(&["r5", "r6"], 0);
    lay(
      &mut queue,
      vec![
        local(2, "r3"),
        MixedNext::Spotify(0),
        local(3, "r4"),
        MixedNext::Spotify(1),
      ],
      &[],
    );
    queue.drain_spotify_through(1);
    assert_eq!(titles(&queue), ["r4", "r6"]);
    assert_eq!(queue.origin, [NO_ENGINE_PLACE, 0]);
    assert_eq!(queue.locals.iter().map(|l| l.at).collect::<Vec<_>>(), [0]);
  }

  #[test]
  fn a_play_now_on_a_local_row_leaves_the_engines_places_alone() {
    let mut queue = view(&["r5", "r6"], 0);
    lay(
      &mut queue,
      vec![MixedNext::Spotify(0), local(3, "r4"), MixedNext::Spotify(1)],
      &[],
    );
    queue.drain_spotify_through(1);
    assert_eq!(titles(&queue), ["r6"]);
    assert_eq!(queue.origin, [1]);
    assert!(queue.locals.is_empty());
  }

  #[test]
  fn a_queue_saved_before_local_rows_existed_loads_without_them() {
    let mut json = serde_json::to_value(view(&["r5"], 0)).unwrap();
    json.as_object_mut().unwrap().remove("locals");
    let old: QueueView = serde_json::from_value(json).unwrap();
    assert!(old.locals.is_empty());
    assert_eq!(old.len(), 1);
  }
}
