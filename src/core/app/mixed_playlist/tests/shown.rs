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

fn songs(names: &[&str]) -> Vec<TrackInfo> {
  let named = |name: &&str| queued_track(&track(name), name);
  names.iter().map(named).collect()
}

/// A start of the filtered view r6, r1, l1, r2 of a longer playlist, shuffle on.
fn filtered_shuffle(target: Target) -> (App, Receiver<IoEvent>) {
  let (mut app, rx) = mixed_app();
  app.track_table.tracks = songs(&["r1", "r2", "r3", "r4", "r5", "r6"]);
  app.mixed_play(MixedPlay {
    playlist: LIST.to_owned(),
    order: Some(sorted()),
    shown: Some(None),
    shuffle: Some(true),
    target,
  });
  (app, rx)
}

#[test]
fn a_filtered_view_in_a_shuffle_plays_its_own_rows_once_each_as_the_queue_tab_lists_them() {
  let entry = Target::Entry {
    uri: track("r1"),
    position: Some(1),
    file: None,
  };
  let (mut app, rx) = filtered_shuffle(entry);
  // What the player would go on with is outside the view.
  let list = vec![track("r3"), track("r4")];
  let named: Vec<String> = app
    .mixed_upcoming(&list)
    .expect("a preview")
    .into_iter()
    .map(|next| match next {
      MixedNext::Named { track, .. } => track.uri.clone().unwrap(),
      MixedNext::Local { file, .. } => file,
      MixedNext::Spotify(at) => panic!("the player's own row {at}"),
    })
    .collect();
  assert_eq!(named.len(), 3);
  let mut played = Vec::new();
  let mut playing = track("r1");
  for _ in 0..3 {
    drain(&rx);
    if playing.starts_with("file:") {
      let name = playing.trim_start_matches("file:///music/");
      let name = name.trim_end_matches(".mp3").to_owned();
      at(&mut app, file_obs(&name, false, false));
      at(&mut app, file_obs(&name, false, true));
    } else {
      let name = playing.trim_start_matches("spotify:track:").to_owned();
      let mut seen = spotify_obs(&name, 100_000);
      seen.shuffle = true;
      at(&mut app, seen.clone());
      player_next(&mut app, &name, "r3");
      seen.remaining_ms = Some(300);
      at(&mut app, seen);
    }
    let (uris, offset) = context_start(&rx).expect("the next row starts");
    playing = uris[offset.unwrap()].clone();
    played.push(playing.clone());
  }
  assert_eq!(played, named);
}

#[test]
fn shuffle_off_in_a_shown_view_goes_on_in_the_shown_order() {
  let entry = Target::Entry {
    uri: track("r1"),
    position: Some(1),
    file: None,
  };
  let (mut app, rx) = filtered_shuffle(entry);
  at(&mut app, spotify_obs("r1", 100_000));
  // The hold of a change of ours is not in the way: the player reports it off.
  at(&mut app, spotify_obs("r1", 90_000));
  drain(&rx);
  at(&mut app, spotify_obs("r1", 300));
  assert!(is_file_start(&drain(&rx)[0], "l1"));
}

#[test]
fn a_queue_tab_row_of_a_shuffled_view_starts_that_song() {
  let entry = Target::Entry {
    uri: track("r1"),
    position: Some(1),
    file: None,
  };
  let (mut app, rx) = filtered_shuffle(entry);
  drain(&rx);
  let next = app.mixed_upcoming(&[]).expect("a preview");
  let row = next.into_iter().find_map(|next| match next {
    MixedNext::Named { entry, track } => Some((entry, track.uri.unwrap())),
    _ => None,
  });
  let (entry, uri) = row.expect("a Spotify row");
  assert!(app.mixed_play_entry(entry, &uri));
  let (uris, offset) = context_start(&rx).expect("a start");
  assert_eq!(uris[offset.unwrap()], uri);
}

#[test]
fn a_filtered_view_with_no_local_song_plays_only_its_rows() {
  for target in [
    Target::First,
    Target::Entry {
      uri: track("r2"),
      position: Some(1),
      file: None,
    },
  ] {
    let (mut app, rx) = mixed_app();
    app.track_table.tracks = songs(&["r1", "r2", "r3", "r4"]);
    app.mixed_play(MixedPlay {
      playlist: LIST.to_owned(),
      order: Some(vec![sp("r4"), sp("r2")]),
      shown: Some(None),
      shuffle: Some(false),
      target: target.clone(),
    });
    let first = if target == Target::First { "r4" } else { "r2" };
    assert_eq!(context_start(&rx), Some((vec![track(first)], Some(0))));
    assert_eq!(
      app.sorted_order(),
      Some(vec![track("r4"), track("r2")]),
      "the view is the list"
    );
    // And the playlist's own order is not adopted over it.
    app.mixed_order_read(LIST.to_owned(), Some(two_in_a_row()));
    at(&mut app, spotify_obs("r2", 100_000));
    assert_eq!(app.mixed_context(), None);
  }
}

#[test]
fn repeat_one_repeats_a_song_file_in_a_shuffle_too() {
  let (mut app, rx) = adopted(two_in_a_row(), "r2");
  let mut seen = spotify_obs("r2", 100_000);
  seen.shuffle = true;
  seen.repeat = Repeat::One;
  at(&mut app, seen);
  app.mixed_start_local(Some(2), None, "test");
  drain(&rx);
  let repeat = |finished| {
    let mut seen = file_obs("r3", false, finished);
    seen.decoded_repeat = Repeat::One;
    seen
  };
  at(&mut app, repeat(false));
  at(&mut app, repeat(true));
  assert!(is_file_start(&drain(&rx)[0], "r3"));
}

#[test]
fn a_pending_switch_starts_after_a_song_file_and_at_next() {
  let started = |rx: &Receiver<IoEvent>| {
    drain(rx).iter().any(|event| {
      matches!(event, IoEvent::StartPlayback(Some(context), _, _) if context == "spotify:album:n")
    })
  };
  for pressed in [false, true] {
    for on_file in [false, true] {
      let (mut app, rx) = adopted(two_in_a_row(), "r2");
      if on_file {
        at(&mut app, spotify_obs("r2", 300));
        at(&mut app, file_obs("r3", false, false));
      }
      app.request_context_switch("spotify:album:n".to_owned(), "N".to_owned());
      drain(&rx);
      if pressed {
        assert!(app.mixed_transport(MixedTransport::Next));
      } else if on_file {
        at(&mut app, file_obs("r3", false, true));
      } else {
        continue;
      }
      assert!(started(&rx), "pressed {pressed}, on a file {on_file}");
      assert_eq!(app.mixed_context(), None);
    }
  }
}

#[test]
fn the_playlist_a_start_just_left_is_not_taken_up_again() {
  let (mut app, rx) = adopted(two_in_a_row(), "r2");
  app.queue_track_started(&track("r2"), false);
  app.start_playback_context("spotify:album:n".to_owned(), None);
  drain(&rx);
  // The player still reports the end of the old song.
  at(&mut app, spotify_obs("r2", 1_000));
  at(&mut app, spotify_obs("r2", 100));
  assert_eq!(app.mixed_context(), None);
  assert!(drain(&rx).is_empty());
}
