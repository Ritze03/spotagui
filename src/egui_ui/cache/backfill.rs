//! The background fill of mosaics: which image-less playlist to look up next, and when. One
//! playlist at a time, about one a second, never one the user has a mosaic for or is opening,
//! at most [`BUDGET`] a session, and a failure that may repeat pauses the run, longer each time in
//! a row (the playlist stays unmarked, so it is tried again after the pause). Pure: the caller owns the clock and the
//! request.

use std::collections::HashSet;
use std::time::{Duration, Instant};

/// The pause between two lookups.
pub const EVERY: Duration = Duration::from_secs(1);
/// At most this many playlists are looked up in one session.
pub const BUDGET: usize = 200;

/// The pause after a failed lookup; it doubles with every further one, up to [`LONGEST_PAUSE`].
pub const PAUSE: Duration = Duration::from_secs(120);
const LONGEST_PAUSE: Duration = Duration::from_secs(30 * 60);

/// What one lookup came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
  /// The playlist was read (whatever its covers were).
  Read,
  /// The playlist cannot be read (forbidden, gone): leave it alone, go on with the others.
  Skip,
  /// The request failed in a way that may repeat (rate limit, network, session): pause the run.
  Stop,
}

#[derive(Default)]
pub struct Backfill {
  /// Looked up (or skipped) this session.
  tried: HashSet<String>,
  asked: usize,
  /// A lookup is on its way.
  inflight: bool,
  /// How long the next failure pauses; `None` after a lookup that worked.
  pause: Option<Duration>,
  next_at: Option<Instant>,
}

impl Backfill {
  /// The playlist to look up now, if any: the first of `wanted` (image-less playlists in the
  /// library's order) that `known` does not hold and this session has not tried. Nothing while
  /// `busy` (the user is opening something), while one is in flight, before the pause is over or
  /// past the budget.
  pub fn next<'a>(
    &mut self,
    now: Instant,
    busy: bool,
    mut wanted: impl Iterator<Item = &'a str>,
    known: impl Fn(&str) -> bool,
  ) -> Option<String> {
    let waiting = self.next_at.is_some_and(|at| now < at);
    if busy || self.inflight || waiting || self.asked >= BUDGET {
      return None;
    }
    let uri = wanted
      .find(|uri| !known(uri) && !self.tried.contains(*uri))?
      .to_owned();
    self.inflight = true;
    self.asked += 1;
    self.tried.insert(uri.clone());
    Some(uri)
  }

  /// The lookup of `uri` ended.
  pub fn done(&mut self, uri: &str, outcome: &Outcome, now: Instant) {
    self.inflight = false;
    if *outcome == Outcome::Stop {
      self.tried.remove(uri);
      let pause = self.pause.unwrap_or(PAUSE);
      self.next_at = Some(now + pause);
      self.pause = Some((pause * 2).min(LONGEST_PAUSE));
    } else {
      self.next_at = Some(now + EVERY);
      self.pause = None;
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn ask(b: &mut Backfill, now: Instant, wanted: &[&str], known: &[&str]) -> Option<String> {
    b.next(now, false, wanted.iter().copied(), |uri| {
      known.contains(&uri)
    })
  }

  #[test]
  fn the_first_playlist_without_a_mosaic_is_asked_for_in_the_library_order() {
    let mut b = Backfill::default();
    let now = Instant::now();
    assert_eq!(ask(&mut b, now, &["a", "b", "c"], &["a"]), Some("b".into()));
  }

  #[test]
  fn nothing_is_asked_when_everything_is_known() {
    let mut b = Backfill::default();
    assert_eq!(ask(&mut b, Instant::now(), &["a", "b"], &["a", "b"]), None);
    assert_eq!(ask(&mut b, Instant::now(), &[], &[]), None);
  }

  #[test]
  fn lookups_come_one_at_a_time_a_second_apart() {
    let mut b = Backfill::default();
    let t0 = Instant::now();
    let all = ["a", "b", "c"];
    assert_eq!(ask(&mut b, t0, &all, &[]), Some("a".into()));
    assert_eq!(ask(&mut b, t0, &all, &[]), None, "one in flight");
    b.done("a", &Outcome::Read, t0);
    assert_eq!(
      ask(&mut b, t0 + Duration::from_millis(900), &all, &[]),
      None
    );
    assert_eq!(
      ask(&mut b, t0 + Duration::from_millis(1000), &all, &[]),
      Some("b".into())
    );
  }

  #[test]
  fn a_playlist_is_asked_once_a_session_even_when_nothing_was_stored() {
    let mut b = Backfill::default();
    let t0 = Instant::now();
    assert_eq!(ask(&mut b, t0, &["a"], &[]), Some("a".into()));
    b.done("a", &Outcome::Read, t0);
    assert_eq!(ask(&mut b, t0 + EVERY, &["a"], &[]), None);
  }

  #[test]
  fn a_failure_pauses_the_run_longer_each_time_and_the_playlist_is_tried_again() {
    let mut b = Backfill::default();
    let mut now = Instant::now();
    let all = ["a", "b"];
    assert_eq!(ask(&mut b, now, &all, &[]), Some("a".into()));
    for pause in [PAUSE, PAUSE * 2, PAUSE * 4] {
      b.done("a", &Outcome::Stop, now);
      assert_eq!(ask(&mut b, now + pause - EVERY, &all, &[]), None);
      now += pause;
      assert_eq!(ask(&mut b, now, &all, &[]), Some("a".into()));
    }
    // One that works: back to the usual pace, and the next failure pauses briefly again.
    b.done("a", &Outcome::Read, now);
    now += EVERY;
    assert_eq!(ask(&mut b, now, &all, &[]), Some("b".into()));
    b.done("b", &Outcome::Stop, now);
    assert_eq!(ask(&mut b, now + PAUSE, &all, &[]), Some("b".into()));
  }

  #[test]
  fn an_unreadable_playlist_is_skipped_and_the_run_goes_on() {
    let mut b = Backfill::default();
    let t0 = Instant::now();
    assert_eq!(ask(&mut b, t0, &["a", "b"], &[]), Some("a".into()));
    b.done("a", &Outcome::Skip, t0);
    assert_eq!(ask(&mut b, t0 + EVERY, &["a", "b"], &[]), Some("b".into()));
  }

  #[test]
  fn nothing_is_asked_while_the_user_is_opening_a_playlist_and_the_budget_is_bounded() {
    let mut b = Backfill::default();
    let t0 = Instant::now();
    assert_eq!(b.next(t0, true, ["a"].into_iter(), |_| false), None);
    let names: Vec<String> = (0..BUDGET + 5).map(|n| format!("p{n}")).collect();
    let mut now = t0;
    let mut asked = 0;
    while let Some(uri) = b.next(now, false, names.iter().map(String::as_str), |_| false) {
      asked += 1;
      b.done(&uri, &Outcome::Read, now);
      now += EVERY;
    }
    assert_eq!(asked, BUDGET);
  }
}
