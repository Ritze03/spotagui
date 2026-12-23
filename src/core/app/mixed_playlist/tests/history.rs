//! Back and Next along what played: a line with a cursor, in a shuffle and without one.
//! A child of `mixed_playlist::tests`: it uses that module's scripted harness.

use super::*;

fn sh(name: &str, remaining_ms: u64) -> Observation {
  let mut obs = spotify_obs(name, remaining_ms);
  obs.shuffle = true;
  obs
}

fn shuffled(order: Vec<Entry>, first: &str) -> (App, Receiver<IoEvent>) {
  let (mut app, rx) = adopted(order, first);
  at(&mut app, sh(first, 119_000));
  holds(&mut app, first);
  drain(&rx);
  (app, rx)
}

/// What the player holds (Soloist's own report).
fn holds(app: &mut App, name: &str) {
  app.mixed.held_item_for_test = Some(Some(track(name)));
}

fn line(app: &App) -> &plan::Line {
  &app.mixed.session.as_ref().expect("a session").line
}

fn press(app: &mut App, key: MixedTransport) -> bool {
  app.song_progress_ms = 100;
  app.mixed_transport(key)
}

fn back(app: &mut App) -> bool {
  press(app, MixedTransport::Previous)
}

fn next(app: &mut App) -> bool {
  press(app, MixedTransport::Next)
}

fn short(uri: &str) -> String {
  uri
    .rsplit(['/', ':'])
    .next()
    .unwrap_or(uri)
    .trim_end_matches(".mp3")
    .to_owned()
}

/// What an event is, in a word.
fn word(event: &IoEvent) -> String {
  match event {
    IoEvent::StartPlayback(None, Some(uris), Some(0)) if uris[0].starts_with("file:") => {
      format!("file {}", short(&uris[0]))
    }
    IoEvent::StartPlayback(Some(_), Some(uris), _) => format!("ctx {}", short(&uris[0])),
    IoEvent::StartPlayback(None, None, None) => "resume".to_owned(),
    IoEvent::NextTrack => "next".to_owned(),
    IoEvent::ForcePreviousTrack => "force-prev".to_owned(),
    IoEvent::PreviousTrack => "prev".to_owned(),
    IoEvent::Seek(0) => "seek0".to_owned(),
    _ => "other".to_owned(),
  }
}

fn words(rx: &Receiver<IoEvent>) -> Vec<String> {
  drain(rx).iter().map(word).collect()
}

/// The boundary of `from` rolls "insert" and starts the file `name`, which then plays.
fn insert_local(app: &mut App, rx: &Receiver<IoEvent>, from: &str, name: &str) {
  app.mixed.dice.script = vec![0.0, 0.0];
  at(app, sh(from, 300));
  assert_eq!(words(rx), vec![format!("file {name}")]);
  at(app, file_obs(name, false, false));
}

/// The file ends by itself with the player still on `held`: Soloist skips and plays.
fn file_ends_and_player_moves(app: &mut App, rx: &Receiver<IoEvent>, name: &str, to: &str) {
  at(app, file_obs(name, false, true));
  assert_eq!(words(rx), vec!["next", "resume"]);
  at(app, sh(to, 100_000));
}

fn played(app: &App) -> Vec<plan::Played> {
  let session = app.mixed.session.as_ref().expect("a session");
  let mut line = session.line.clone();
  while line.step_back().is_some() {}
  let mut items = vec![line.current().cloned().expect("a song")];
  while let Some(item) = line.step_forward() {
    items.push(item);
  }
  items
}

fn spo(name: &str) -> Played {
  Played::Spotify(track(name))
}

/// s0, local l1, s1, local l2, s2 played in that order; s2 plays now.
fn long_line() -> (App, Receiver<IoEvent>) {
  let order = vec![sp("s0"), sp("s1"), sp("s2"), lo("l1"), lo("l2")];
  let (mut app, rx) = shuffled(order, "s0");
  insert_local(&mut app, &rx, "s0", "l1");
  file_ends_and_player_moves(&mut app, &rx, "l1", "s1");
  holds(&mut app, "s1");
  insert_local(&mut app, &rx, "s1", "l2");
  file_ends_and_player_moves(&mut app, &rx, "l2", "s2");
  holds(&mut app, "s2");
  assert_eq!(
    played(&app),
    vec![
      spo("s0"),
      Played::Local(3),
      spo("s1"),
      Played::Local(4),
      spo("s2")
    ]
  );
  (app, rx)
}

// The two sequences of the report.

#[test]
fn s0_then_a_local_song_then_back_then_next_plays_the_local_song_again() {
  let order = vec![sp("s0"), sp("s1"), sp("s2"), lo("l1")];
  let (mut app, rx) = shuffled(order, "s0");
  insert_local(&mut app, &rx, "s0", "l1");
  // The player stays on s0, paused, while the file plays.
  holds(&mut app, "s0");
  assert!(back(&mut app));
  // It holds s0: back to its start, no new order, no skip.
  assert_eq!(words(&rx), vec!["seek0", "resume"]);
  at(&mut app, sh("s0", 119_000));
  let taken = app.mixed.dice.taken;
  assert!(next(&mut app));
  assert_eq!(words(&rx), vec!["file l1"]);
  assert_eq!(
    app.mixed.dice.taken, taken,
    "no dice for a step along the line"
  );
}

#[test]
fn s0_local_next_s1_back_local_next_plays_s1_again_and_skips_nothing() {
  let order = vec![sp("s0"), sp("s1"), sp("s2"), lo("l1")];
  let (mut app, rx) = shuffled(order, "s0");
  insert_local(&mut app, &rx, "s0", "l1");
  holds(&mut app, "s0");
  // Next during the local song: the player skips to its next song, s1.
  assert!(next(&mut app));
  assert_eq!(words(&rx), vec!["next", "resume"]);
  at(&mut app, sh("s1", 100_000));
  holds(&mut app, "s1");
  // Back: the local song, started with the player holding s1.
  assert!(back(&mut app));
  assert_eq!(words(&rx), vec!["file l1"]);
  at(&mut app, file_obs("l1", false, false));
  // Next: s1 again. The player holds it: no skip to s2.
  assert!(next(&mut app));
  assert_eq!(words(&rx), vec!["seek0", "resume"]);
  at(&mut app, sh("s1", 119_000));
  assert_eq!(line(&app).position(), 2);
  assert_eq!(line(&app).len(), 3);
}

// The same two sequences without a shuffle follow the playlist's order.

#[test]
fn without_a_shuffle_back_and_next_around_a_local_song_follow_the_order() {
  let order = vec![sp("s0"), lo("l1"), sp("s1"), sp("s2")];
  let (mut app, rx) = adopted(order.clone(), "s0");
  at(&mut app, spotify_obs("s0", 300));
  assert_eq!(words(&rx), vec!["file l1"]);
  at(&mut app, file_obs("l1", false, false));
  assert!(back(&mut app));
  assert_eq!(words(&rx), vec!["ctx s0"]);
  at(&mut app, spotify_obs("s0", 119_000));
  assert!(next(&mut app));
  assert_eq!(words(&rx), vec!["file l1"]);
  // Next, then back, then next again lands on s1, never s2.
  at(&mut app, file_obs("l1", false, false));
  assert!(next(&mut app));
  assert_eq!(words(&rx), vec!["ctx s1"]);
  at(&mut app, spotify_obs("s1", 119_000));
  assert!(back(&mut app));
  assert_eq!(words(&rx), vec!["file l1"]);
  at(&mut app, file_obs("l1", false, false));
  assert!(next(&mut app));
  assert_eq!(words(&rx), vec!["ctx s1"]);
}

#[test]
fn a_second_previous_during_a_local_song_goes_back_even_after_a_tick() {
  let order = vec![sp("s0"), lo("l1"), sp("s1")];
  let (mut app, rx) = adopted(order, "s0");
  at(&mut app, spotify_obs("s0", 300));
  drain(&rx);
  at(&mut app, file_obs("l1", false, false));
  // What the tick read, before and after the first press.
  app.song_progress_ms = 60_000;
  assert!(app.mixed_transport(MixedTransport::Previous));
  assert_eq!(words(&rx), vec!["seek0"]);
  app.song_progress_ms = 60_000;
  assert!(app.mixed_transport(MixedTransport::Previous));
  assert_eq!(words(&rx), vec!["ctx s0"]);
}

// Walks over both kinds.

#[test]
fn a_long_walk_back_and_forth_goes_through_the_same_songs_in_both_kinds() {
  let (mut app, rx) = long_line();
  let taken = app.mixed.dice.taken;
  // Back from s2: the local song, then (the player holds s2) its skip back to s1, ...
  assert!(back(&mut app));
  assert_eq!(words(&rx), vec!["file l2"]);
  at(&mut app, file_obs("l2", false, false));
  assert!(back(&mut app));
  assert_eq!(words(&rx), vec!["force-prev", "resume"]);
  at(&mut app, sh("s1", 100_000));
  holds(&mut app, "s1");
  assert!(back(&mut app));
  assert_eq!(words(&rx), vec!["file l1"]);
  at(&mut app, file_obs("l1", false, false));
  assert!(back(&mut app));
  assert_eq!(words(&rx), vec!["force-prev", "resume"]);
  at(&mut app, sh("s0", 100_000));
  holds(&mut app, "s0");
  assert_eq!(line(&app).position(), 0);
  // The oldest end: the player's own previous, as before.
  assert!(!back(&mut app));
  assert!(words(&rx).is_empty());
  // Forward again through exactly the same songs.
  assert!(next(&mut app));
  assert_eq!(words(&rx), vec!["file l1"]);
  at(&mut app, file_obs("l1", false, false));
  assert!(next(&mut app));
  assert_eq!(words(&rx), vec!["next", "resume"]);
  at(&mut app, sh("s1", 100_000));
  holds(&mut app, "s1");
  assert!(next(&mut app));
  assert_eq!(words(&rx), vec!["file l2"]);
  at(&mut app, file_obs("l2", false, false));
  assert!(next(&mut app));
  assert_eq!(words(&rx), vec!["next", "resume"]);
  at(&mut app, sh("s2", 100_000));
  assert_eq!(line(&app).position(), 4);
  assert_eq!(line(&app).len(), 5);
  assert_eq!(app.mixed.dice.taken, taken, "the walk takes no dice");
}

#[test]
fn only_at_the_newest_end_does_next_pick_something_new() {
  let (mut app, rx) = long_line();
  let taken = app.mixed.dice.taken;
  assert!(back(&mut app));
  drain(&rx);
  at(&mut app, file_obs("l2", false, false));
  assert!(next(&mut app));
  assert_eq!(app.mixed.dice.taken, taken);
  drain(&rx);
  // At the newest end the dice roll again.
  app.mixed.dice.script = vec![0.99, 0.0];
  let _ = next(&mut app);
  assert_eq!(app.mixed.dice.taken, taken + 1);
}

#[test]
fn three_quick_backs_then_three_nexts_over_spotify_songs_lose_no_cursor() {
  let order = vec![sp("s0"), sp("s1"), sp("s2"), sp("s3"), lo("z")];
  let (mut app, rx) = shuffled(order, "s0");
  for name in ["s1", "s2", "s3"] {
    at(&mut app, sh(name, 100_000));
  }
  holds(&mut app, "s3");
  assert_eq!(line(&app).len(), 4);
  // Three presses before the player reports anything: its own previous each time.
  assert!(!back(&mut app));
  assert!(!back(&mut app));
  assert!(!back(&mut app));
  assert_eq!(line(&app).position(), 0);
  // It reports a stage on the way, then the end.
  at(&mut app, sh("s2", 100_000));
  at(&mut app, sh("s0", 100_000));
  assert_eq!((line(&app).position(), line(&app).len()), (0, 4));
  holds(&mut app, "s0");
  assert!(!next(&mut app));
  assert!(!next(&mut app));
  assert!(!next(&mut app));
  assert_eq!(line(&app).position(), 3);
  at(&mut app, sh("s1", 100_000));
  at(&mut app, sh("s3", 100_000));
  assert_eq!((line(&app).position(), line(&app).len()), (3, 4));
  assert!(drain(&rx).is_empty());
}

#[test]
fn three_quick_backs_then_three_nexts_across_both_kinds_add_up() {
  let (mut app, rx) = long_line();
  // Back to l2 (file), then s1 with the player's state unknown: the playlist starts at s1.
  assert!(back(&mut app));
  assert_eq!(words(&rx), vec!["file l2"]);
  at(&mut app, file_obs("l2", false, false));
  app.mixed.held_item_for_test = Some(None);
  assert!(back(&mut app));
  assert_eq!(words(&rx), vec!["ctx s1"]);
  // The start has not shown yet: the next presses still count.
  assert!(back(&mut app));
  assert_eq!(words(&rx), vec!["file l1"]);
  // s0 is not the neighbour of s1 any more: the start at s1 began a new order of the player.
  assert!(back(&mut app));
  assert_eq!(words(&rx), vec!["ctx s0"]);
  assert_eq!(line(&app).position(), 0);
  // And forward again, with no report in between.
  assert!(next(&mut app));
  assert_eq!(words(&rx), vec!["file l1"]);
  assert!(next(&mut app));
  assert_eq!(words(&rx), vec!["ctx s1"]);
  assert!(next(&mut app));
  assert_eq!(words(&rx), vec!["file l2"]);
  assert_eq!(line(&app).position(), 3);
  assert_eq!(line(&app).len(), 5);
  assert!(app.mixed.session.is_some());
}

// A natural end behaves like Next.

#[test]
fn a_natural_end_of_a_file_in_the_middle_of_the_line_goes_on_along_the_line() {
  let order = vec![sp("s0"), sp("s1"), sp("s2"), lo("l1")];
  let (mut app, rx) = shuffled(order, "s0");
  insert_local(&mut app, &rx, "s0", "l1");
  holds(&mut app, "s0");
  file_ends_and_player_moves(&mut app, &rx, "l1", "s1");
  holds(&mut app, "s1");
  assert!(back(&mut app));
  assert_eq!(words(&rx), vec!["file l1"]);
  at(&mut app, file_obs("l1", false, false));
  // It plays to its end: s1 follows (the player holds it), not a new pick.
  at(&mut app, file_obs("l1", false, true));
  assert_eq!(words(&rx), vec!["seek0", "resume"]);
}

#[test]
fn a_natural_end_of_a_spotify_song_in_the_middle_of_the_line_starts_the_local_song_ahead() {
  let order = vec![sp("s0"), sp("s1"), lo("l1"), sp("s2")];
  let (mut app, rx) = shuffled(order, "s0");
  at(&mut app, sh("s1", 100_000));
  holds(&mut app, "s1");
  insert_local(&mut app, &rx, "s1", "l1");
  // The file is over, back to s1 and then to s0 (its own previous), and the line is walked on.
  assert!(back(&mut app));
  assert_eq!(words(&rx), vec!["seek0", "resume"]);
  at(&mut app, sh("s1", 119_000));
  assert!(!back(&mut app));
  at(&mut app, sh("s0", 119_000));
  assert_eq!(line(&app).position(), 0);
  holds(&mut app, "s0");
  let taken = app.mixed.dice.taken;
  // s0 ends by itself: s1 is the player's neighbour and follows by itself.
  at(&mut app, sh("s0", 300));
  assert!(drain(&rx).is_empty());
  at(&mut app, sh("s1", 100_000));
  holds(&mut app, "s1");
  // s1 ends by itself: the local song comes next, no dice.
  at(&mut app, sh("s1", 300));
  assert_eq!(words(&rx), vec!["file l1"]);
  assert_eq!(app.mixed.dice.taken, taken);
}

// The history cap.

#[test]
fn the_line_is_capped_and_walking_back_stops_at_its_oldest_end() {
  let order = vec![sp("s0"), sp("s1"), sp("s2"), lo("z")];
  let (mut app, rx) = shuffled(order, "s0");
  for at_ in 1..=(plan::HISTORY_MAX + 6) {
    at(&mut app, sh(&format!("s{}", at_ % 3), 100_000));
  }
  assert_eq!(line(&app).len(), plan::HISTORY_MAX);
  let mut backs = 0;
  let newest = format!("s{}", (plan::HISTORY_MAX + 6) % 3);
  holds(&mut app, &newest);
  while line(&app).position() > 0 {
    assert!(!back(&mut app), "a neighbour is left to the player");
    backs += 1;
  }
  assert_eq!(backs, plan::HISTORY_MAX - 1);
  assert!(!back(&mut app));
  assert!(drain(&rx).is_empty());
}

// An edit during a walk.

#[test]
fn an_edit_that_renumbers_rows_keeps_the_cursor_on_its_song() {
  let order = vec![sp("s0"), sp("s1"), lo("l1")];
  let (mut app, rx) = shuffled(order, "s0");
  insert_local(&mut app, &rx, "s0", "l1");
  holds(&mut app, "s0");
  file_ends_and_player_moves(&mut app, &rx, "l1", "s1");
  holds(&mut app, "s1");
  assert!(back(&mut app));
  drain(&rx);
  at(&mut app, file_obs("l1", false, false));
  // A song is added in front: every place moves by one.
  app.mixed_order_read(
    LIST.to_owned(),
    Some(vec![sp("x"), sp("s0"), sp("s1"), lo("l1")]),
  );
  assert_eq!(line(&app).current(), Some(&Played::Local(3)));
  assert_eq!(line(&app).ahead(), &[spo("s1")]);
  // A song of the line removed by an edit leaves it; the walk goes on.
  app.mixed_order_read(LIST.to_owned(), Some(vec![sp("x"), sp("s0"), lo("l1")]));
  assert_eq!(line(&app).current(), Some(&Played::Local(2)));
  assert!(line(&app).ahead().is_empty());
}

// The player lands elsewhere.

#[test]
fn a_player_that_lands_on_another_song_is_accepted_and_what_lay_ahead_is_cut() {
  let (mut app, rx) = long_line();
  // Back to l2, then to s1 with the player's state unknown: the playlist starts at s1 ...
  assert!(back(&mut app));
  drain(&rx);
  at(&mut app, file_obs("l2", false, false));
  app.mixed.held_item_for_test = Some(None);
  assert!(back(&mut app));
  assert_eq!(words(&rx), vec!["ctx s1"]);
  // ... and the player plays s2 instead, when the start has had its time.
  let late = Instant::now() + START_PATIENCE + Duration::from_secs(1);
  app.mixed_apply(&sh("s2", 100_000), late);
  assert!(app.mixed.session.is_some(), "the session goes on");
  assert!(drain(&rx).is_empty(), "the player is never fought");
  assert_eq!(line(&app).current(), Some(&spo("s2")));
  assert!(line(&app).ahead().is_empty());
}

#[test]
fn a_skip_that_never_shows_leaves_the_cursor_on_what_still_plays() {
  let order = vec![sp("s0"), sp("s1"), sp("s2"), lo("z")];
  let (mut app, rx) = shuffled(order, "s0");
  at(&mut app, sh("s1", 100_000));
  at(&mut app, sh("s2", 100_000));
  holds(&mut app, "s2");
  assert!(!back(&mut app));
  assert_eq!(line(&app).position(), 1);
  // The player still plays s2 after its time: that is where the line is.
  let late = Instant::now() + WALK_PATIENCE + Duration::from_secs(1);
  app.mixed_apply(&sh("s2", 90_000), late);
  assert_eq!(line(&app).current(), Some(&spo("s2")));
  assert!(drain(&rx).is_empty());
}

#[test]
fn a_song_picked_elsewhere_ends_the_forward_part() {
  let order = vec![sp("s0"), sp("s1"), sp("s2"), sp("s3"), lo("z")];
  let (mut app, rx) = shuffled(order, "s0");
  at(&mut app, sh("s1", 100_000));
  at(&mut app, sh("s2", 100_000));
  holds(&mut app, "s2");
  assert!(!back(&mut app));
  at(&mut app, sh("s1", 100_000));
  assert_eq!(line(&app).ahead(), &[spo("s2")]);
  // A phone picks s3.
  at(&mut app, sh("s3", 100_000));
  assert_eq!(line(&app).current(), Some(&spo("s3")));
  assert!(line(&app).ahead().is_empty());
  assert!(drain(&rx).is_empty());
}

#[test]
fn turning_the_shuffle_off_and_on_in_the_middle_ends_the_forward_part() {
  let (mut app, rx) = long_line();
  assert!(back(&mut app));
  drain(&rx);
  at(&mut app, file_obs("l2", false, false));
  assert_eq!(line(&app).ahead().len(), 1);
  assert!(app.mixed_set_shuffle(Some(false)));
  assert!(line(&app).ahead().is_empty());
  assert!(app.mixed_set_shuffle(Some(true)));
  drain(&rx);
  // Next is a new pick now: the player's own next (it holds s2 and is skipped).
  holds(&mut app, "s2");
  assert!(next(&mut app));
  assert!(words(&rx).contains(&"next".to_owned()));
}

// Repeat one and the restart rule stay.

#[test]
fn previous_past_three_seconds_restarts_and_leaves_the_cursor_alone() {
  let (mut app, _rx) = long_line();
  app.song_progress_ms = 10_000;
  assert!(!app.mixed_transport(MixedTransport::Previous));
  assert_eq!(line(&app).position(), 4);
}

#[test]
fn repeat_one_leaves_next_to_the_player() {
  let (mut app, rx) = long_line();
  assert!(back(&mut app));
  drain(&rx);
  if let Some(session) = app.mixed.session.as_mut() {
    session.repeat = Repeat::One;
    session.phase = Phase::Spotify;
  }
  assert!(!next(&mut app));
  assert!(drain(&rx).is_empty());
}

// The preview shows the forward part first and equals what plays.

#[test]
fn the_preview_after_a_walk_back_shows_the_line_ahead_and_next_plays_it() {
  let (mut app, rx) = long_line();
  // Walk back to s0.
  assert!(back(&mut app));
  at(&mut app, file_obs("l2", false, false));
  assert!(back(&mut app));
  at(&mut app, sh("s1", 100_000));
  holds(&mut app, "s1");
  assert!(back(&mut app));
  at(&mut app, file_obs("l1", false, false));
  assert!(back(&mut app));
  at(&mut app, sh("s0", 100_000));
  holds(&mut app, "s0");
  drain(&rx);
  assert_eq!(line(&app).position(), 0);
  let list = vec![track("s1"), track("s2")];
  let shown = app.mixed_upcoming(&list).expect("a preview");
  let local = |entry: usize, name: &str| MixedNext::Local {
    entry,
    uri: format!("spotify:local:{name}"),
    file: file(name),
  };
  assert_eq!(
    shown[..4],
    [
      local(3, "l1"),
      MixedNext::Spotify(0),
      local(4, "l2"),
      MixedNext::Spotify(1)
    ]
  );
  // What Next then does, step by step.
  assert!(next(&mut app));
  assert_eq!(words(&rx), vec!["file l1"]);
  at(&mut app, file_obs("l1", false, false));
  assert!(next(&mut app));
  assert_eq!(words(&rx), vec!["next", "resume"]);
  at(&mut app, sh("s1", 100_000));
  holds(&mut app, "s1");
  assert!(next(&mut app));
  assert_eq!(words(&rx), vec!["file l2"]);
}

// The rhythm of a press every two seconds.

#[test]
fn s0_local_next_s1_heard_briefly_back_back_goes_one_song_back_with_one_forced_skip() {
  let order = vec![sp("s0"), sp("s1"), sp("s2"), lo("l1")];
  let (mut app, rx) = shuffled(order, "s0");
  insert_local(&mut app, &rx, "s0", "l1");
  holds(&mut app, "s0");
  assert!(next(&mut app));
  assert_eq!(words(&rx), vec!["next", "resume"]);
  at(&mut app, sh("s1", 100_000));
  holds(&mut app, "s1");
  // s1 was heard for under 3 s.
  assert!(back(&mut app));
  assert_eq!(words(&rx), vec!["file l1"]);
  at(&mut app, file_obs("l1", false, false));
  assert!(back(&mut app));
  // One forced previous (the network layer decides by Soloist's position whether a second
  // skip is due), no plain previous, no context start.
  assert_eq!(words(&rx), vec!["force-prev", "resume"]);
  at(&mut app, sh("s0", 100_000));
  assert_eq!((line(&app).position(), line(&app).len()), (0, 3));
}

#[test]
fn a_previous_that_the_player_restarts_leaves_the_line_in_step_with_what_plays() {
  let order = vec![sp("s0"), sp("s1"), sp("s2"), lo("z")];
  let (mut app, rx) = shuffled(order, "s0");
  at(&mut app, sh("s1", 100_000));
  holds(&mut app, "s1");
  // The cursor moves back and the player (by its own clock) only restarts s1.
  assert!(!back(&mut app));
  assert_eq!(line(&app).position(), 0);
  // A Next within the patience goes to the player's own next: no song is skipped or replayed.
  assert!(!next(&mut app));
  assert_eq!(line(&app).position(), 1);
  at(&mut app, sh("s2", 100_000));
  assert_eq!((line(&app).position(), line(&app).len()), (2, 3));
  assert!(drain(&rx).is_empty());
}
