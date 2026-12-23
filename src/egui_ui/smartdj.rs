//! Smart DJ, the pure half: what the button shows ([`DjView`]) and the rules the engine-side
//! driver (`runtime/smart_dj.rs`) plays by. No `App`, no I/O: when the order is
//! handed over, when a session ends, the re-plan of the remainder, and the way back to the original
//! playlist.
//!
//! How it takes over without restarting the track: the playlist plays on as it is while the
//! features are read and the order is built. At the end of a track (or on Next) the driver
//! starts the *next track* of the order, so the current track is never restarted. From there the
//! engine's list session (`App::sorted_play_uris`) plays the order through, song by song.

use crate::core::smart_order::{distance, smart_order_varied, TrackFeatures, VARIETY};
use rand::SeedableRng;
use std::ops::Range;

/// How close to the end of a track (milliseconds left) the order takes over.
pub const LEAD_MS: u64 = 1500;
/// How long nothing may play before a session counts as abandoned. Why: between two tracks the
/// player reports no item for a moment, and a pause keeps the item, so only a real stop gets here.
pub const GONE_MS: u64 = 5000;
/// How long after a hand-over the player may still report the playlist as its context.
pub const SETTLE_MS: u64 = 4000;

/// Where a session is. Per session; nothing about it is saved.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Stage {
  #[default]
  Off,
  /// Generating: the playlist's track list is being read.
  Reading,
  /// Generating: the tracks' tempo, key and loudness are being fetched.
  Analysing,
  /// Generating: the order is being built (off the UI thread).
  Ordering,
  /// The order is made; it takes over after the playing track.
  Ready,
  /// The player plays the order.
  Active,
  /// Switched off while it played: the playlist resumes after the playing track.
  Stopping,
}

/// What a click on the button asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DjCmd {
  /// The plain click: start with a new random order, or stop (or, while stopping, keep going).
  Toggle,
  /// A new order, also while one plays (it takes over at the next track boundary).
  New,
  /// The stored order of this playlist or album, from the playing track or the last position.
  Continue,
}

/// What the driver does with a click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Click {
  /// Begin a session (`resume`: from the stored order).
  Start {
    resume: bool,
  },
  /// End it (before the take-over at once, after it the playlist resumes at the boundary).
  Stop,
  /// It was switching off: stay on.
  Keep,
  /// Make the order again from the playing track.
  Regenerate {
    resume: bool,
  },
  Ignore,
}

/// The decision for `cmd` given the session's `stage` (`None`: no session) and whether it is
/// `exiting`. Why `Keep`: a click while "stopping" used to do nothing at all.
pub fn click(cmd: DjCmd, stage: Option<Stage>, exiting: bool) -> Click {
  match (cmd, stage) {
    (DjCmd::Toggle | DjCmd::New, None) => Click::Start { resume: false },
    (DjCmd::Continue, None) => Click::Start { resume: true },
    (DjCmd::Toggle, Some(_)) if exiting => Click::Keep,
    (DjCmd::Toggle, Some(_)) => Click::Stop,
    (DjCmd::New | DjCmd::Continue, Some(Stage::Ready)) => Click::Regenerate {
      resume: cmd == DjCmd::Continue,
    },
    (DjCmd::New | DjCmd::Continue, Some(_)) => Click::Ignore,
  }
}

/// What the window shows of the session: the button, its tooltip, the Queue tab's label.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DjView {
  pub stage: Stage,
  /// The playlist's name.
  pub name: String,
  /// Tracks analysed so far, of `total`.
  pub done: usize,
  pub total: usize,
  /// The playlists and albums that have a stored order ("Continue last order" is offered).
  pub stored: Vec<String>,
}

impl DjView {
  /// Reading, analysing or ordering: the work that shows motion.
  pub fn is_generating(&self) -> bool {
    matches!(
      self.stage,
      Stage::Reading | Stage::Analysing | Stage::Ordering
    )
  }

  /// The part of the work done while analysing, 0 to 1.
  pub fn fraction(&self) -> f32 {
    if self.total == 0 {
      0.0
    } else {
      (self.done as f32 / self.total as f32).min(1.0)
    }
  }

  /// The button's tooltip.
  pub fn tip(&self) -> String {
    match self.stage {
      Stage::Off => {
        "Smart DJ: play this playlist in a smooth order (right-click for more)".to_owned()
      }
      Stage::Reading => "Smart DJ: reading the playlist (click to cancel)".to_owned(),
      Stage::Analysing => format!(
        "Smart DJ: analysing {} of {} tracks (click to cancel)",
        self.done, self.total
      ),
      Stage::Ordering => "Smart DJ: finding an order (click to cancel)".to_owned(),
      Stage::Ready => "Smart DJ: ready, starts after this track (click to cancel)".to_owned(),
      Stage::Active => format!(
        "Smart DJ: {} (click to stop, the playlist resumes after this track)",
        self.name
      ),
      Stage::Stopping => {
        "Smart DJ: stopping, the playlist resumes after this track (click to keep the DJ)"
          .to_owned()
      }
    }
  }

  /// The Queue tab's context line while a session lives.
  pub fn queue_label(&self) -> Option<String> {
    Some(match self.stage {
      Stage::Off => return None,
      Stage::Reading => "Smart DJ: reading the playlist".to_owned(),
      Stage::Analysing => format!("Smart DJ: analysing {} of {}", self.done, self.total),
      Stage::Ordering => "Smart DJ: finding an order".to_owned(),
      Stage::Ready => "Smart DJ starts after this track".to_owned(),
      Stage::Active => format!("Smart DJ: {}", self.name),
      Stage::Stopping => "Smart DJ stops after this track".to_owned(),
    })
  }
}

/// How long the first hand-over is given to show up as playing before it counts as failed.
pub const VERIFY_MS: u64 = 8000;

/// How the first hand-over of a session went, for an engine whose acceptance of a uri list is
/// not known to work (Soloist).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
  /// Nothing to say yet.
  Waiting,
  /// One of the sent tracks plays: it works.
  Playing,
  /// The engine reported an error, or nothing of the list played in time: the session ends.
  Failed,
}

/// Judges the first hand-over: `playing` is the track on now, `sent` the uris handed over,
/// `elapsed_ms` the time since, `engine_error` whether the engine reported a new error since.
pub fn start_outcome(
  playing: Option<&str>,
  sent: &[String],
  elapsed_ms: u64,
  engine_error: bool,
) -> Start {
  if playing.is_some_and(|uri| sent.iter().any(|sent| sent == uri)) {
    Start::Playing
  } else if engine_error || elapsed_ms > VERIFY_MS {
    Start::Failed
  } else {
    Start::Waiting
  }
}

/// What a tick does while the order plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
  Wait,
  /// Hand the order over, starting at `order[from]`.
  Issue {
    from: usize,
  },
}

/// The tick's decision: `playing` is the track on, `remaining_ms` what is left of it, `sent` the
/// part of `order` already handed to the player. The hand-over is due when the next track is
/// not inside what was sent, the current one is about to end and it plays (is not paused).
pub fn step(
  order: &[String],
  playing: &str,
  remaining_ms: u64,
  sent: &Range<usize>,
  is_playing: bool,
) -> Step {
  // A paused player must stay paused: a hand-over would start the next track.
  if !is_playing {
    return Step::Wait;
  }
  let Some(at) = order.iter().position(|uri| uri == playing) else {
    return Step::Wait;
  };
  let next = at + 1;
  if next >= order.len() || sent.contains(&next) || remaining_ms > LEAD_MS {
    return Step::Wait;
  }
  Step::Issue { from: next }
}

/// Where Next sends the order: `Some(from)` when the next track is not inside what was sent (the
/// driver then plays the order from there at once), `None` when the player's own Next does it.
pub fn next_from(order: &[String], playing: &str, sent: &Range<usize>) -> Option<usize> {
  let next = order.iter().position(|uri| uri == playing)? + 1;
  (next < order.len() && !sent.contains(&next)).then_some(next)
}

/// Whether the session is over because the listener went elsewhere (something plays, but not
/// ours). Before the order took over: another context plays, or, with no context, a track that
/// is not in the list. After: a track outside the order plays and is no queued interlude (the
/// own queue's entries play between the order's tracks and the order goes on after them).
pub fn session_over(
  playing: &str,
  context_now: Option<&str>,
  context: &str,
  all: &[String],
  took_over: bool,
  interlude: bool,
) -> bool {
  if took_over {
    !interlude && !all.iter().any(|uri| uri == playing)
  } else {
    match context_now {
      Some(now) => now != context,
      None => !all.is_empty() && !all.iter().any(|uri| uri == playing),
    }
  }
}

/// Whether nothing having played for `ms` ends the session (a stop, not a gap between tracks).
pub fn gone_for_good(ms: u64) -> bool {
  ms >= GONE_MS
}

/// After the order took over, the player plays our list. When it reports the playlist itself as
/// its context again, with one of the sent tracks, the listener started the playlist anew (a
/// click on a row): the order must take over again. `since_issue_ms` guards the moment right
/// after a hand-over, when the old context may still be reported.
pub fn returned_to_context(
  context_now: Option<&str>,
  context: &str,
  playing: &str,
  sent: &[String],
  since_issue_ms: u64,
) -> bool {
  context_now == Some(context)
    && since_issue_ms > SETTLE_MS
    && sent.iter().any(|uri| uri == playing)
}

/// The listener switched shuffle on while the session had it off: they want shuffle, the DJ
/// steps aside. `seen_off` is whether the session has seen shuffle off since it began.
pub fn shuffle_turned_on(seen_off: bool, shuffle_now: bool) -> bool {
  seen_off && shuffle_now
}

/// Before the order took over, the playlist keeps playing on its own: when its track is no longer
/// the one the order starts with, the remainder is planned again from the track that plays.
pub fn needs_replan(order: &[String], playing: &str, took_over: bool, all: &[String]) -> bool {
  !took_over
    && order.first().is_some_and(|first| first != playing)
    && all.iter().any(|uri| uri == playing)
}

/// A new random order of `all` starting at `start`, from the features `known` has. The same
/// `seed` gives the same order; the DJ passes a fresh one each start.
pub fn plan(
  all: &[String],
  start: Option<&str>,
  known: impl Fn(&str) -> Option<TrackFeatures>,
  seed: u64,
) -> Vec<String> {
  let tracks: Vec<(String, Option<TrackFeatures>)> =
    all.iter().map(|uri| (uri.clone(), known(uri))).collect();
  let start = start.map(str::to_owned);
  let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
  smart_order_varied(&tracks, start.as_ref(), &mut rng, VARIETY)
}

/// The stored `order` brought up to date and rotated to where it continues: tracks that left
/// `all` are dropped, new ones are woven in where they cost the least (those without features
/// where their place in `all` suggests), and the result starts at `playing` when the stored order
/// has it, else at `playing` followed by what comes after `last` (the last position reached).
pub fn continue_order(
  stored: &[String],
  last: Option<&str>,
  all: &[String],
  playing: Option<&str>,
  known: impl Fn(&str) -> Option<TrackFeatures>,
) -> Vec<String> {
  let in_all: std::collections::HashSet<&str> = all.iter().map(String::as_str).collect();
  let mut seen = std::collections::HashSet::new();
  let mut kept: Vec<String> = stored
    .iter()
    .filter(|uri| in_all.contains(uri.as_str()) && seen.insert(uri.as_str()))
    .cloned()
    .collect();
  let was_stored: std::collections::HashSet<String> = kept.iter().cloned().collect();
  for (place, uri) in all.iter().enumerate() {
    if was_stored.contains(uri) {
      continue;
    }
    let at = match known(uri).filter(TrackFeatures::is_usable) {
      Some(features) => cheapest_slot(&kept, &features, &known),
      None => place * kept.len() / all.len().max(1),
    };
    kept.insert(at.min(kept.len()), uri.clone());
  }
  let find = |uri: &str| kept.iter().position(|k| k == uri);
  let (head, from) = match playing {
    Some(p) if was_stored.contains(p) => (None, find(p).unwrap_or(0)),
    other => (
      other.filter(|p| in_all.contains(p)).map(str::to_owned),
      last.and_then(find).map_or(0, |at| at + 1),
    ),
  };
  let mut out: Vec<String> = head.iter().cloned().collect();
  let from = from.min(kept.len());
  out.extend(
    kept[from..]
      .iter()
      .chain(&kept[..from])
      .filter(|uri| Some(uri.as_str()) != head.as_deref())
      .cloned(),
  );
  out
}

/// Where inserting a track with `features` into `order` lengthens the chain the least.
fn cheapest_slot(
  order: &[String],
  features: &TrackFeatures,
  known: &impl Fn(&str) -> Option<TrackFeatures>,
) -> usize {
  let at = |i: usize| {
    order
      .get(i)
      .and_then(|uri| known(uri))
      .filter(TrackFeatures::is_usable)
  };
  let mut best = (0, f32::MAX);
  for slot in 0..=order.len() {
    let before = slot.checked_sub(1).and_then(at);
    let after = at(slot);
    let cost = match (before, after) {
      (Some(a), Some(b)) => distance(&a, features) + distance(features, &b) - distance(&a, &b),
      (Some(a), None) => distance(&a, features),
      (None, Some(b)) => distance(features, &b),
      (None, None) => f32::MAX / 2.0,
    };
    if cost < best.1 {
      best = (slot, cost);
    }
  }
  best.0
}

/// Where the original playlist resumes when the DJ is switched off: the track after the one that
/// plays, in the playlist's own order. `None` when it was the last (or is not in the list).
pub fn exit_offset(all: &[String], playing: &str) -> Option<usize> {
  let at = all.iter().position(|uri| uri == playing)? + 1;
  (at < all.len()).then_some(at)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn uris(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("spotify:track:t{i}")).collect()
  }

  #[test]
  fn the_next_chunk_is_due_near_the_end_of_a_track_whose_successor_was_not_sent() {
    let order = uris(250);
    // Nothing sent yet: the playlist plays t3; at its end the order's chunk starts at t4.
    assert_eq!(
      step(&order, "spotify:track:t3", 5000, &(0..0), true),
      Step::Wait
    );
    assert_eq!(
      step(&order, "spotify:track:t3", LEAD_MS, &(0..0), true),
      Step::Issue { from: 4 }
    );
    // Inside a sent chunk the player advances itself.
    assert_eq!(
      step(&order, "spotify:track:t3", 100, &(0..100), true),
      Step::Wait
    );
    // At the last track of a sent chunk the next one goes out.
    assert_eq!(
      step(&order, "spotify:track:t99", 100, &(0..100), true),
      Step::Issue { from: 100 }
    );
    // The last track of the order has no successor; an unknown track waits.
    assert_eq!(
      step(&order, "spotify:track:t249", 0, &(150..250), true),
      Step::Wait
    );
    assert_eq!(
      step(&order, "spotify:track:zzz", 0, &(0..0), true),
      Step::Wait
    );
  }

  #[test]
  fn next_plays_the_chunk_at_once_only_when_the_next_track_was_not_sent() {
    let order = uris(250);
    assert_eq!(next_from(&order, "spotify:track:t3", &(0..0)), Some(4));
    assert_eq!(next_from(&order, "spotify:track:t3", &(0..100)), None);
    assert_eq!(next_from(&order, "spotify:track:t99", &(0..100)), Some(100));
    assert_eq!(next_from(&order, "spotify:track:t249", &(150..250)), None);
  }

  #[test]
  fn the_session_ends_when_the_listener_goes_elsewhere() {
    let all = uris(10);
    let ctx = "spotify:playlist:p";
    let t4 = "spotify:track:t4";
    // Before the take-over: another context ends it, the same one or none with a list track
    // does not (a transient "no context" must not kill a session).
    assert!(!session_over(t4, Some(ctx), ctx, &all, false, false));
    assert!(session_over(
      t4,
      Some("spotify:album:a"),
      ctx,
      &all,
      false,
      false
    ));
    assert!(!session_over(t4, None, ctx, &all, false, false));
    assert!(session_over(
      "spotify:track:other",
      None,
      ctx,
      &all,
      false,
      false
    ));
    // After it, a track outside the list ends it unless it is a queued interlude.
    assert!(!session_over(t4, None, ctx, &all, true, false));
    assert!(session_over(
      "spotify:track:other",
      None,
      ctx,
      &all,
      true,
      false
    ));
    assert!(!session_over(
      "spotify:track:other",
      None,
      ctx,
      &all,
      true,
      true
    ));
  }

  #[test]
  fn nothing_playing_ends_the_session_only_after_it_lasted() {
    assert!(!gone_for_good(0));
    assert!(!gone_for_good(GONE_MS - 1));
    assert!(gone_for_good(GONE_MS));
  }

  #[test]
  fn the_playlist_playing_again_after_the_take_over_means_a_pick_of_the_listener() {
    let sent = uris(5);
    let ctx = "spotify:playlist:p";
    let t2 = "spotify:track:t2";
    assert!(returned_to_context(
      Some(ctx),
      ctx,
      t2,
      &sent,
      SETTLE_MS + 1
    ));
    // Right after our own hand-over the old context may still show.
    assert!(!returned_to_context(Some(ctx), ctx, t2, &sent, 500));
    // Our list has no context; another context is not "back"; a track we did not send is no pick.
    assert!(!returned_to_context(None, ctx, t2, &sent, 9999));
    assert!(!returned_to_context(
      Some("spotify:album:a"),
      ctx,
      t2,
      &sent,
      9999
    ));
    assert!(!returned_to_context(
      Some(ctx),
      ctx,
      "spotify:track:x",
      &sent,
      9999
    ));
  }

  #[test]
  fn shuffle_switched_on_by_the_listener_ends_the_dj_but_our_own_switch_off_lag_does_not() {
    assert!(shuffle_turned_on(true, true));
    assert!(
      !shuffle_turned_on(false, true),
      "the snapshot has not shown it off yet"
    );
    assert!(!shuffle_turned_on(true, false));
  }

  #[test]
  fn a_click_while_stopping_keeps_the_dj_and_a_new_order_waits_for_the_order() {
    use DjCmd::*;
    assert_eq!(click(Toggle, None, false), Click::Start { resume: false });
    assert_eq!(click(Continue, None, false), Click::Start { resume: true });
    assert_eq!(click(Toggle, Some(Stage::Ready), false), Click::Stop);
    assert_eq!(click(Toggle, Some(Stage::Analysing), false), Click::Stop);
    assert_eq!(click(Toggle, Some(Stage::Ready), true), Click::Keep);
    assert_eq!(
      click(New, Some(Stage::Ready), false),
      Click::Regenerate { resume: false }
    );
    assert_eq!(click(New, Some(Stage::Ordering), false), Click::Ignore);
    assert_eq!(
      click(Continue, Some(Stage::Ready), true),
      Click::Regenerate { resume: true }
    );
  }

  #[test]
  fn a_paused_player_gets_no_hand_over() {
    let order = uris(10);
    assert_eq!(
      step(&order, "spotify:track:t3", 100, &(0..0), false),
      Step::Wait
    );
    assert_eq!(
      step(&order, "spotify:track:t3", 100, &(0..0), true),
      Step::Issue { from: 4 }
    );
  }

  #[test]
  fn the_remainder_is_planned_again_only_before_the_take_over_and_for_a_track_of_the_list() {
    let all = uris(10);
    let order = all.clone();
    assert!(needs_replan(&order, "spotify:track:t4", false, &all));
    assert!(!needs_replan(&order, "spotify:track:t0", false, &all));
    assert!(!needs_replan(&order, "spotify:track:t4", true, &all));
    assert!(!needs_replan(&order, "spotify:track:zzz", false, &all));
  }

  #[test]
  fn a_plan_starts_at_the_given_track_and_holds_every_track_once() {
    let all = uris(6);
    let out = plan(&all, Some("spotify:track:t3"), |_| None, 1);
    assert_eq!(out[0], "spotify:track:t3");
    let mut sorted = out.clone();
    sorted.sort();
    assert_eq!(sorted, all);
  }

  #[test]
  fn a_first_hand_over_that_does_not_play_or_errors_ends_the_session() {
    let sent = uris(3);
    let first = Some("spotify:track:t0");
    assert_eq!(start_outcome(first, &sent, 500, false), Start::Playing);
    // An error from the engine ends it at once, even while the old track still plays.
    assert_eq!(
      start_outcome(Some("spotify:track:old"), &sent, 500, true),
      Start::Failed
    );
    // Nothing of the list plays in time (or nothing plays at all).
    assert_eq!(
      start_outcome(None, &sent, VERIFY_MS + 1, false),
      Start::Failed
    );
    assert_eq!(
      start_outcome(Some("spotify:track:old"), &sent, VERIFY_MS + 1, false),
      Start::Failed
    );
    // Not yet: the engine is still switching.
    assert_eq!(start_outcome(None, &sent, 2000, false), Start::Waiting);
    // A track that did start wins over a late error.
    assert_eq!(start_outcome(first, &sent, 9000, true), Start::Playing);
  }

  #[test]
  fn switching_off_resumes_the_playlist_after_the_track_that_plays() {
    let all = uris(5);
    assert_eq!(exit_offset(&all, "spotify:track:t1"), Some(2));
    assert_eq!(exit_offset(&all, "spotify:track:t4"), None);
    assert_eq!(exit_offset(&all, "spotify:track:zzz"), None);
  }

  #[test]
  fn every_stage_has_its_own_tooltip_and_queue_line() {
    let mut view = DjView {
      stage: Stage::Analysing,
      name: "Mix".into(),
      done: 30,
      total: 120,
      stored: Vec::new(),
    };
    assert!((view.fraction() - 0.25).abs() < 1e-6);
    assert!(view.is_generating());
    assert!(view.tip().contains("30 of 120"));
    assert_eq!(
      view.queue_label().as_deref(),
      Some("Smart DJ: analysing 30 of 120")
    );
    let mut seen = std::collections::HashSet::new();
    for stage in [
      Stage::Off,
      Stage::Reading,
      Stage::Analysing,
      Stage::Ordering,
      Stage::Ready,
      Stage::Active,
      Stage::Stopping,
    ] {
      view.stage = stage;
      assert!(seen.insert(view.tip()), "{stage:?} shares a tooltip");
    }
    view.stage = Stage::Ready;
    assert_eq!(
      view.queue_label().as_deref(),
      Some("Smart DJ starts after this track")
    );
    assert!(!view.is_generating());
    view.stage = Stage::Active;
    assert_eq!(view.queue_label().as_deref(), Some("Smart DJ: Mix"));
    view.stage = Stage::Stopping;
    assert!(view.queue_label().unwrap().contains("stops after"));
    assert_eq!(DjView::default().queue_label(), None);
    assert!(DjView::default().tip().contains("smooth order"));
  }

  #[test]
  fn a_plan_with_another_seed_is_another_order() {
    let all = uris(40);
    let features = |uri: &str| {
      let n: f32 = uri.rsplit('t').next().unwrap().parse().unwrap();
      Some(TrackFeatures {
        tempo: Some(80.0 + (n * 7.0) % 60.0),
        key: Some((n as u8 * 5) % 12),
        mode: Some(1),
        loudness: Some(-20.0 + n % 9.0),
        ..TrackFeatures::default()
      })
    };
    let a = plan(&all, Some("spotify:track:t0"), features, 1);
    assert_eq!(a, plan(&all, Some("spotify:track:t0"), features, 1));
    assert_ne!(a, plan(&all, Some("spotify:track:t0"), features, 2));
  }

  fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
  }

  #[test]
  fn a_continued_order_drops_left_tracks_and_weaves_new_ones_in() {
    let stored = names(&["a", "b", "c", "d"]);
    let all = names(&["a", "c", "d", "e", "b2"]);
    let out = continue_order(&stored, None, &all, Some("c"), |_| None);
    // `b` left; `e` and `b2` are new; every current track once, starting at the playing one.
    assert_eq!(out[0], "c");
    let mut sorted = out.clone();
    sorted.sort();
    assert_eq!(sorted, names(&["a", "b2", "c", "d", "e"]));
    // The stored sequence survives for the tracks that stayed (a before c before d, wrapping).
    let at = |u: &str| out.iter().position(|x| x == u).unwrap();
    assert!(at("c") < at("d") && at("d") < at("a"));
  }

  #[test]
  fn a_continued_order_from_the_last_position_when_the_playing_track_is_not_in_it() {
    let stored = names(&["a", "b", "c", "d", "e"]);
    let all = names(&["a", "b", "c", "d", "e", "new"]);
    // "new" plays; the listener had reached "b": the order goes new, then c, d, e ... a, b.
    let out = continue_order(&stored, Some("b"), &all, Some("new"), |_| None);
    assert_eq!(out, names(&["new", "c", "d", "e", "a", "b"]));
  }

  #[test]
  fn a_new_track_with_features_goes_next_to_its_closest_stored_neighbour() {
    let feat = |tempo: f32| {
      Some(TrackFeatures {
        tempo: Some(tempo),
        key: Some(0),
        mode: Some(1),
        loudness: Some(-10.0),
        ..TrackFeatures::default()
      })
    };
    let known = |uri: &str| match uri {
      "a" => feat(70.0),
      "b" => feat(100.0),
      "c" => feat(130.0),
      "x" => feat(101.0),
      _ => None,
    };
    let out = continue_order(
      &names(&["a", "b", "c"]),
      None,
      &names(&["a", "b", "c", "x"]),
      Some("a"),
      known,
    );
    let at = |u: &str| out.iter().position(|x| x == u).unwrap();
    assert_eq!(at("x"), at("b") + 1, "{out:?}");
  }
}
