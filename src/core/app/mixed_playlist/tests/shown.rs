//! A sorted or filtered playlist with local songs: the player is never trusted with the order.
//! A child of `mixed_playlist::tests`: it uses that module's scripted harness.

use super::*;

/// The shown order of a playlist sorted some way: r6, r1, a local song, r2.
fn sorted() -> Vec<Entry> {
  vec![sp("r6"), sp("r1"), lo("l1"), sp("r2")]
}

/// A start from the first row of the sorted table.
fn started() -> (App, Receiver<IoEvent>) {
  let (mut app, rx) = mixed_app();
  app.mixed_play(MixedPlay {
    playlist: LIST.to_owned(),
    order: Some(sorted()),
    shown: Some(Some("title".to_owned())),
    shuffle: Some(false),
    target: Target::Entry {
      uri: track("r6"),
      position: Some(0),
      file: None,
    },
  });
  (app, rx)
}

/// The offset and the Spotify uris of the last context start.
fn context_start(rx: &Receiver<IoEvent>) -> Option<(Vec<String>, Option<usize>)> {
  drain(rx).into_iter().rev().find_map(|event| match event {
    IoEvent::StartPlayback(None, Some(uris), offset) => Some((uris.clone(), offset)),
    _ => None,
  })
}

/// The player says what it plays next for `playing` (its queue read).
fn player_next(app: &mut App, playing: &str, next: &str) {
  app.queue = Some(crate::core::app::QueueState {
    currently_playing: Some(PlayableInfo::Track(queued_track(&track(playing), playing))),
    queue: vec![PlayableInfo::Track(queued_track(&track(next), next))],
  });
}

#[test]
fn a_shown_list_starts_with_its_spotify_songs_in_the_shown_order() {
  let (_app, rx) = started();
  assert_eq!(
    context_start(&rx),
    Some((vec![track("r6"), track("r1"), track("r2")], Some(0)))
  );
}

#[test]
fn the_boundary_starts_the_shown_next_when_the_players_own_next_differs() {
  let (mut app, rx) = started();
  drain(&rx);
  at(&mut app, spotify_obs("r6", 100_000));
  // The player sorted the playlist its own way: after r6 it would play r2.
  player_next(&mut app, "r6", "r2");
  at(&mut app, spotify_obs("r6", 300));
  assert_eq!(context_start(&rx).map(|(_, offset)| offset), Some(Some(1)));
}

#[test]
fn the_boundary_leaves_a_player_that_follows_the_shown_list_alone() {
  let (mut app, rx) = started();
  drain(&rx);
  at(&mut app, spotify_obs("r6", 100_000));
  player_next(&mut app, "r6", "r1");
  at(&mut app, spotify_obs("r6", 300));
  assert!(drain(&rx).is_empty());
  // r1 shows, and the local song follows it at its place.
  at(&mut app, spotify_obs("r1", 100_000));
  at(&mut app, spotify_obs("r1", 300));
  let events = drain(&rx);
  assert!(is_file_start(&events[0], "l1"));
}

#[test]
fn a_wrong_song_at_a_natural_end_is_replaced_by_the_shown_next() {
  let (mut app, rx) = started();
  drain(&rx);
  at(&mut app, spotify_obs("r6", 100_000));
  player_next(&mut app, "r6", "r1");
  at(&mut app, spotify_obs("r6", 300));
  at(&mut app, spotify_obs("r2", 100_000));
  assert_eq!(context_start(&rx).map(|(_, offset)| offset), Some(Some(1)));
}

#[test]
fn next_and_previous_follow_the_shown_list_not_the_player() {
  let (mut app, rx) = started();
  drain(&rx);
  at(&mut app, spotify_obs("r6", 100_000));
  app.song_progress_ms = 100;
  assert!(app.mixed_transport(MixedTransport::Next));
  assert_eq!(context_start(&rx).map(|(_, offset)| offset), Some(Some(1)));
  at(&mut app, spotify_obs("r1", 100_000));
  app.song_progress_ms = 100;
  assert!(app.mixed_transport(MixedTransport::Previous));
  assert_eq!(context_start(&rx).map(|(_, offset)| offset), Some(Some(0)));
}
