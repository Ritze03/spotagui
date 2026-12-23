//! The bar's decisions, as plain functions and small state machines over scalars: what time to
//! show, when a seek or a volume change is sent, what a mute does. No `egui` in here.

use crate::egui_ui::model::Snapshot;
use crate::egui_ui::volume::{self, user_volume};
use crate::egui_ui::widgets::Slide;
use std::time::{Duration, Instant};

/// How long a value the user just set is shown before the engine's value takes over again.
pub const HOLD: Duration = Duration::from_millis(1500);
/// Volume changes go out at most this often while the knob is dragged.
pub const VOLUME_EVERY: Duration = Duration::from_millis(80);
/// A scroll step over the volume slider.
pub const VOLUME_STEP: i32 = 5;
/// The engine's position counts as having reached a seek target within this many milliseconds.
const SEEK_NEAR_MS: u64 = 800;
/// A position this far off the way it was on is another seek, not a late or corrected report.
const SEEK_ELSEWHERE_MS: u64 = 3000;
/// Points of pixel-precise wheel movement (a touchpad) that make one step. A mouse wheel's
/// notch is reported in lines and is one step by itself.
const SCROLL_NOTCH: f32 = 50.0;
/// The volume restored by un-muting when nothing was remembered.
const DEFAULT_VOLUME: u8 = 50;

/// A value the user just set, kept on screen until the engine has it. It ends at the first
/// confirmation, when the engine's value goes somewhere else (another control, another client),
/// with the track it was set for, and after [`HOLD`] at the latest. *Why at the first
/// confirmation:* a playhead moves on, so a target compared again later no longer matches and
/// would be shown a second time.
#[derive(Debug, Clone, PartialEq)]
pub struct Held<T> {
  pub value: T,
  /// The engine's value when this one was set.
  before: T,
  track: Option<String>,
  at: Instant,
}

impl<T: Copy> Held<T> {
  pub fn new(value: T, before: T, track: Option<&str>, now: Instant) -> Self {
    Held {
      value,
      before,
      track: track.map(str::to_owned),
      at: now,
    }
  }

  /// Drops the hold when it is over: its time is up, another track plays, or `over` says the
  /// engine confirmed the value or went elsewhere. What is left is the value to draw.
  pub fn settle(
    held: &mut Option<Held<T>>,
    track: Option<&str>,
    now: Instant,
    over: impl Fn(&Held<T>) -> bool,
  ) -> Option<T> {
    if held.as_ref().is_some_and(|held| {
      now.saturating_duration_since(held.at) >= HOLD || held.track.as_deref() != track || over(held)
    }) {
      *held = None;
    }
    held.as_ref().map(|held| held.value)
  }

  /// When the window must look again to let go of this value, if it is still held.
  pub fn expires_in(held: &Option<Held<T>>, now: Instant) -> Option<Duration> {
    held
      .as_ref()
      .and_then(|held| (held.at + HOLD).checked_duration_since(now))
      .filter(|left| !left.is_zero())
  }
}

/// `m:ss`, or `h:mm:ss` from an hour on.
pub fn clock(ms: u64) -> String {
  let seconds = ms / 1000;
  let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
  if hours > 0 {
    format!("{hours}:{minutes:02}:{seconds:02}")
  } else {
    format!("{minutes}:{seconds:02}")
  }
}

/// The time left, the way the mock's `#tRem` shows it: a leading `-`, the seconds rounded to the
/// nearest one, then the same shape as [`clock`] (`-1:21`, `-1:00:05` from an hour on).
pub fn remaining_clock(duration_ms: u64, position_ms: u64) -> String {
  let left = duration_ms.saturating_sub(position_ms);
  format!("-{}", clock((left + 500) / 1000 * 1000))
}

/// The position a click at `fraction` of the scrubber seeks to; none while the length is unknown.
pub fn seek_target(fraction: f32, duration_ms: u64) -> Option<u32> {
  (duration_ms > 0).then(|| {
    let ms = f64::from(fraction.clamp(0.0, 1.0)) * duration_ms as f64;
    ms.min(f64::from(u32::MAX)) as u32
  })
}

/// Where the engine says the playhead is, and what plays there.
#[derive(Debug, Clone, Copy)]
pub struct Head<'a> {
  pub ms: u64,
  pub playing: bool,
  /// The playing item's uri.
  pub track: Option<&'a str>,
}

impl<'a> Head<'a> {
  pub fn of(view: &'a Snapshot, now: Instant) -> Head<'a> {
    Head {
      ms: view.position_now(now),
      playing: view.is_playing(),
      track: (view.playback.item.as_ref()).and_then(|item| item.uri.as_deref()),
    }
  }
}

/// A seek the user asked for, until the engine is there; the scrubber and the lyrics page each
/// keep one. A seek and a drag belong to the track they began on.
#[derive(Debug, Default)]
pub struct Seek {
  held: Option<Held<u64>>,
  /// The track the running drag began on.
  drag: Option<Option<String>>,
}

impl Seek {
  /// The playhead to draw: the target of a seek the engine has not reached yet, moving on while
  /// the track plays, else the engine's position.
  pub fn shown(&mut self, head: Head, now: Instant) -> u64 {
    let ran = |held: &Held<u64>| match head.playing {
      true => now.saturating_duration_since(held.at).as_millis() as u64,
      false => 0,
    };
    // The engine may take the seek at any time since the click, so its playhead may be anywhere
    // from the target to where the target would be by now.
    let on_the_way_from = |from: u64, held: &Held<u64>, near: u64| {
      (from.saturating_sub(near)..=from + ran(held) + near).contains(&head.ms)
    };
    let since = self.held.as_ref().map_or(0, ran);
    Held::settle(&mut self.held, head.track, now, |held| {
      on_the_way_from(held.value, held, SEEK_NEAR_MS)
        || !on_the_way_from(held.before, held, SEEK_ELSEWHERE_MS)
    })
    .map_or(head.ms, |target| target + since)
  }

  /// A seek to `ms` was sent.
  pub fn hold(&mut self, ms: u64, head: Head, now: Instant) {
    self.held = Some(Held::new(ms, head.ms, head.track, now));
  }

  /// What the slider saw this frame: the playhead to show and the seek to send. Dragging only
  /// shows the position under the pointer; letting go sends exactly one seek and holds it. A drag
  /// the track changed under sends nothing: its place meant the song before.
  pub fn step(
    &mut self,
    slide: Slide,
    head: Head,
    duration_ms: u64,
    now: Instant,
  ) -> (u64, Option<u32>) {
    let (fraction, released) = match slide {
      Slide::Idle => {
        self.drag = None;
        return (self.shown(head, now), None);
      }
      Slide::Dragging(fraction) => (fraction, false),
      Slide::Released(fraction) => (fraction, true),
    };
    let track = head.track.map(str::to_owned);
    let same = *self.drag.get_or_insert_with(|| track.clone()) == track;
    if released {
      self.drag = None;
    }
    match seek_target(fraction, duration_ms).filter(|_| same) {
      Some(ms) => {
        if released {
          self.hold(u64::from(ms), head, now);
        }
        (u64::from(ms), released.then_some(ms))
      }
      None => (self.shown(head, now), None),
    }
  }

  pub fn expires_in(&self, now: Instant) -> Option<Duration> {
    Held::expires_in(&self.held, now)
  }
}

/// The volume's memory between frames: what is shown until the engine has it, when the last
/// change was sent, and the level a mute will restore.
#[derive(Debug, Default)]
pub struct Volume {
  held: Option<Held<u8>>,
  /// The levels sent since the engine last agreed: it passes through them on its way.
  sent: Vec<u8>,
  sent_at: Option<Instant>,
  /// The engine's level on the user's scale, as last seen.
  engine: Option<u8>,
  saved: Option<u8>,
  scroll: f32,
}

impl Volume {
  /// The level to draw before the slider has been asked: what the user chose until the engine
  /// has it, else the engine's volume as the user's own scale shows it ([`user_volume`]).
  pub fn shown(&mut self, actual: u8, now: Instant) -> u8 {
    // Soloist: the runtime's remembered slider, never one read off a (possibly stale) echo.
    let level = volume::slider().unwrap_or_else(|| user_volume(actual, volume::cap()));
    self.settle(level, now)
  }

  /// [`Volume::shown`] with the engine's `level` already on the user's scale.
  pub fn settle(&mut self, level: u8, now: Instant) -> u8 {
    self.engine = Some(level);
    let sent = &self.sent;
    let shown = Held::settle(&mut self.held, None, now, |held| {
      level == held.value || (level != held.before && !sent.contains(&level))
    });
    if self.held.is_none() {
      self.sent.clear();
    }
    shown.unwrap_or(level)
  }

  /// A level the user chose (the slider, the wheel, the mute button): the one to send now, if
  /// any. While dragging a change goes out at most every [`VOLUME_EVERY`]; the last one always
  /// goes out on release. Nothing is sent when the engine is at the level already, or was just
  /// told it; what this control sent some time ago says nothing about where the engine is.
  pub fn choose(&mut self, target: u8, now: Instant, released: bool) -> Option<u8> {
    let target = target.min(100);
    if self.sent.last().copied().or(self.engine) == Some(target) {
      // Already there or on its way; a level held but never sent is given up.
      self.held = (!self.sent.is_empty()).then(|| self.hold(target, now));
      return None;
    }
    self.held = Some(self.hold(target, now));
    let due = released
      || self
        .sent_at
        .is_none_or(|at| now.saturating_duration_since(at) >= VOLUME_EVERY);
    due.then(|| {
      self.sent_at = Some(now);
      self.sent.push(target);
      target
    })
  }

  fn hold(&self, target: u8, now: Instant) -> Held<u8> {
    Held::new(target, self.engine.unwrap_or(target), None, now)
  }

  /// The speaker button: mute (remembering the level) or restore it.
  pub fn toggle_mute(&mut self, current: u8, now: Instant) -> Option<u8> {
    if current > 0 {
      self.saved = Some(current);
      self.choose(0, now, true)
    } else {
      let restore = self
        .saved
        .take()
        .filter(|level| *level > 0)
        .unwrap_or(DEFAULT_VOLUME);
      self.choose(restore, now, true)
    }
  }

  /// A wheel step (positive scrolls up) on the level `current`.
  pub fn wheel(&mut self, current: u8, steps: i32, now: Instant) -> Option<u8> {
    let target = (i32::from(current) + steps * VOLUME_STEP).clamp(0, 100) as u8;
    (target != current)
      .then(|| self.choose(target, now, true))
      .flatten()
  }

  /// One wheel event over the slider (positive is up). A mouse wheel's notch (`line`) is one
  /// step at once, in either direction, from the very first one; pixel movement (a touchpad)
  /// adds up to a step per [`SCROLL_NOTCH`] points and starts over when the direction turns.
  pub fn wheel_event(&mut self, current: u8, line: bool, delta: f32, now: Instant) -> Option<u8> {
    if delta == 0.0 || !delta.is_finite() {
      return None;
    }
    let steps = if line {
      self.scroll = 0.0;
      delta.signum() as i32 * (delta.abs().round().max(1.0) as i32)
    } else {
      if self.scroll != 0.0 && self.scroll.signum() != delta.signum() {
        self.scroll = 0.0;
      }
      self.scroll += delta / SCROLL_NOTCH;
      let steps = self.scroll.trunc();
      self.scroll -= steps;
      steps as i32
    };
    (steps != 0)
      .then(|| self.wheel(current, steps, now))
      .flatten()
  }

  pub fn expires_in(&self, now: Instant) -> Option<Duration> {
    Held::expires_in(&self.held, now)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_clock_shows_minutes_and_seconds_and_hours_when_needed() {
    assert_eq!(clock(0), "0:00");
    assert_eq!(clock(61_999), "1:01");
    assert_eq!(clock(599_000), "9:59");
    assert_eq!(clock(3_600_000 + 5_000), "1:00:05");
  }

  #[test]
  fn the_time_left_has_a_leading_minus_rounds_to_a_second_and_never_goes_below_zero() {
    assert_eq!(remaining_clock(200_000, 0), "-3:20");
    assert_eq!(remaining_clock(200_000, 118_600), "-1:21");
    assert_eq!(remaining_clock(200_000, 200_000), "-0:00");
    assert_eq!(remaining_clock(200_000, 250_000), "-0:00");
    assert_eq!(remaining_clock(3_600_000 + 5_000, 0), "-1:00:05");
    assert_eq!(remaining_clock(3_600_000 + 5_000, 5_000), "-1:00:00");
  }

  #[test]
  fn a_click_on_the_scrubber_seeks_to_that_fraction_of_the_track() {
    assert_eq!(seek_target(0.5, 200_000), Some(100_000));
    assert_eq!(seek_target(1.5, 200_000), Some(200_000));
    assert_eq!(seek_target(0.0, 200_000), Some(0));
    assert_eq!(seek_target(0.5, 0), None);
  }

  /// The engine's playhead at `ms` in song `track`, paused.
  fn at(ms: u64, track: &str) -> Head<'_> {
    Head {
      ms,
      playing: false,
      track: Some(track),
    }
  }

  fn after(start: Instant, ms: u64) -> Instant {
    start + Duration::from_millis(ms)
  }

  #[test]
  fn dragging_the_scrubber_sends_nothing_and_letting_go_sends_exactly_one_seek() {
    let now = Instant::now();
    let mut seek = Seek::default();
    let mut sent = Vec::new();
    for fraction in [0.2, 0.4, 0.6] {
      let (shown, command) = seek.step(Slide::Dragging(fraction), at(10_000, "a"), 200_000, now);
      assert_eq!(shown, (fraction * 200_000.0) as u64);
      sent.extend(command);
    }
    assert!(sent.is_empty());
    let (shown, command) = seek.step(Slide::Released(0.6), at(10_000, "a"), 200_000, now);
    sent.extend(command);
    assert_eq!((shown, sent.as_slice()), (120_000, &[120_000][..]));
    // The frames after: still the target, no more commands.
    for ms in [0, 100, 1000] {
      assert_eq!(
        seek.step(Slide::Idle, at(10_000, "a"), 200_000, after(now, ms)),
        (120_000, None)
      );
    }
  }

  #[test]
  fn a_seek_the_engine_never_follows_is_given_up_after_a_second_and_a_half() {
    let now = Instant::now();
    let mut seek = Seek::default();
    seek.step(Slide::Released(0.5), at(10_000, "a"), 200_000, now);
    assert_eq!(seek.expires_in(now), Some(HOLD));
    assert_eq!(seek.shown(at(10_000, "a"), after(now, 1499)), 100_000);
    assert_eq!(seek.shown(at(10_000, "a"), now + HOLD), 10_000);
    assert_eq!(seek.expires_in(now + HOLD), None);
  }

  #[test]
  fn after_a_seek_the_playhead_only_goes_forward_whenever_the_engine_takes_it() {
    // The engine is at the target `late` ms after the click and plays on from there.
    for late in [30, 400, 1200] {
      let start = Instant::now();
      let mut seek = Seek::default();
      let head = |ms| Head {
        playing: true,
        ..at(ms, "a")
      };
      seek.step(Slide::Released(0.5), head(10_000), 200_000, start);
      let mut last = 100_000;
      for ms in (0..3000).step_by(20) {
        let actual = if ms < late {
          10_000 + ms
        } else {
          100_000 + ms - late
        };
        let shown = seek.shown(head(actual), after(start, ms));
        // The engine's lateness may cost what it cost, once; never more than it.
        assert!(shown + late >= last, "{late}: {last} then {shown} at {ms}");
        assert!(shown >= 100_000, "{late}: back to {shown} at {ms}");
        last = shown;
      }
      assert_eq!(last, 100_000 + 2980 - late);
    }
  }

  #[test]
  fn another_seek_shows_while_the_first_is_held() {
    let now = Instant::now();
    let mut seek = Seek::default();
    seek.step(Slide::Released(0.5), at(10_000, "a"), 200_000, now);
    assert_eq!(seek.shown(at(10_900, "a"), after(now, 20)), 100_000);
    assert_eq!(seek.shown(at(55_000, "a"), after(now, 40)), 55_000);
    assert_eq!(seek.shown(at(10_900, "a"), after(now, 60)), 10_900);
  }

  #[test]
  fn a_seek_and_a_drag_end_with_their_song() {
    let now = Instant::now();
    let mut seek = Seek::default();
    // Held for song a, song b plays.
    seek.step(Slide::Released(0.5), at(10_000, "a"), 200_000, now);
    assert_eq!(seek.shown(at(0, "b"), now), 0);
    // Dragged on song a, let go on song b: nothing is sent, song b's own place shows.
    seek.step(Slide::Dragging(0.9), at(190_000, "a"), 200_000, now);
    let drag = seek.step(Slide::Dragging(0.9), at(500, "b"), 300_000, now);
    assert_eq!(drag, (500, None));
    let release = seek.step(Slide::Released(0.9), at(600, "b"), 300_000, now);
    assert_eq!(release, (600, None));
    // The next drag is song b's.
    seek.step(Slide::Idle, at(700, "b"), 300_000, now);
    seek.step(Slide::Dragging(0.4), at(700, "b"), 300_000, now);
    let release = seek.step(Slide::Released(0.5), at(700, "b"), 300_000, now);
    assert_eq!(release, (150_000, Some(150_000)));
  }

  #[test]
  fn a_release_without_a_known_length_sends_nothing() {
    let mut seek = Seek::default();
    let now = Instant::now();
    let (shown, command) = seek.step(Slide::Released(0.5), at(7_000, "a"), 0, now);
    assert_eq!((shown, command), (7_000, None));
  }

  #[test]
  fn volume_changes_while_dragging_go_out_at_most_every_eighty_milliseconds() {
    let start = Instant::now();
    let mut volume = Volume::default();
    let mut sent = Vec::new();
    // A drag over one second at 200 Hz, one percent per frame.
    for frame in 0..200u64 {
      let now = start + Duration::from_millis(frame * 5);
      sent.extend(volume.choose(10 + frame as u8 / 4, now, false));
    }
    assert!(sent.len() >= 12 && sent.len() <= 14, "sent {}", sent.len());
    // Letting go sends the final value at once, even inside the window.
    let now = start + Duration::from_millis(1001);
    let last = volume.choose(77, now, true);
    assert_eq!(last, Some(77));
    // The same value again is not sent twice.
    assert_eq!(
      volume.choose(77, now + Duration::from_millis(500), true),
      None
    );
  }

  #[test]
  fn mute_remembers_the_level_and_the_next_press_restores_it() {
    let now = Instant::now();
    let mut volume = Volume::default();
    assert_eq!(volume.toggle_mute(64, now), Some(0));
    assert_eq!(
      volume.toggle_mute(0, now + Duration::from_secs(1)),
      Some(64)
    );
    // Nothing remembered (muted at start): a default level.
    let mut fresh = Volume::default();
    assert_eq!(fresh.toggle_mute(0, now), Some(DEFAULT_VOLUME));
  }

  #[test]
  fn the_wheel_moves_the_volume_by_five_and_stops_at_the_ends() {
    let now = Instant::now();
    let mut volume = Volume::default();
    assert_eq!(volume.wheel(50, 1, now), Some(55));
    assert_eq!(volume.wheel(98, 1, now), Some(100));
    assert_eq!(volume.wheel(100, 1, now), None);
    assert_eq!(volume.wheel(3, -1, now), Some(0));
    assert_eq!(volume.wheel(0, -1, now), None);
  }

  #[test]
  fn small_pixel_wheel_movements_add_up_to_a_step_and_start_over_when_the_direction_turns() {
    let now = Instant::now();
    let mut volume = Volume::default();
    assert_eq!(volume.wheel_event(50, false, 20.0, now), None);
    assert_eq!(volume.wheel_event(50, false, 20.0, now), None);
    assert_eq!(volume.wheel_event(50, false, 20.0, now), Some(55));
    assert_eq!(volume.wheel_event(55, false, -60.0, now), Some(50));
    // 40 up then 40 down: the turn drops what was gathered, so neither side makes a step.
    assert_eq!(volume.wheel_event(50, false, 40.0, now), None);
    assert_eq!(volume.wheel_event(50, false, -40.0, now), None);
  }

  #[test]
  fn every_line_notch_is_one_step_at_once_in_either_direction() {
    let now = Instant::now();
    let mut volume = Volume::default();
    let mut level = 50;
    let mut seen = Vec::new();
    for notch in [1.0, 1.0, -1.0, -1.0] {
      if let Some(next) = volume.wheel_event(level, true, notch, now) {
        level = next;
        seen.push(next);
      }
    }
    assert_eq!(seen, vec![55, 60, 55, 50]);
  }

  #[test]
  fn a_chosen_volume_is_shown_until_the_engine_has_it_and_no_longer() {
    let now = Instant::now();
    let mut volume = Volume::default();
    assert_eq!(volume.settle(80, now), 80);
    assert_eq!(volume.choose(30, now, true), Some(30));
    assert_eq!(volume.settle(80, after(now, 100)), 30, "not there yet");
    assert_eq!(volume.settle(30, after(now, 200)), 30);
    // Confirmed: a key press right after it shows at once.
    assert_eq!(volume.settle(40, after(now, 220)), 40);
    // Never confirmed: the engine's level comes back.
    volume.choose(10, now, true);
    assert_eq!(volume.settle(40, now + HOLD), 40);
  }

  #[test]
  fn a_change_from_elsewhere_shows_at_once_and_the_levels_of_a_drag_do_not_end_it() {
    let now = Instant::now();
    let mut volume = Volume::default();
    volume.settle(50, now);
    for (ms, level) in [(0, 55), (100, 60), (200, 65)] {
      assert_eq!(volume.choose(level, after(now, ms), false), Some(level));
    }
    assert_eq!(volume.settle(55, after(now, 210)), 65);
    assert_eq!(volume.settle(60, after(now, 220)), 65);
    assert_eq!(volume.settle(20, after(now, 230)), 20, "a phone");
    // The wheel counts from what is shown.
    assert_eq!(volume.wheel(20, 1, after(now, 240)), Some(25));
  }

  #[test]
  fn a_level_counts_as_sent_only_while_the_engine_is_there() {
    let now = Instant::now();
    let mut volume = Volume::default();
    let mut engine = volume.settle(60, now);
    let mute = |volume: &mut Volume, engine: &mut u8, ms| {
      let shown = volume.settle(*engine, after(now, ms));
      if let Some(level) = volume.toggle_mute(shown, after(now, ms)) {
        *engine = level;
      }
      volume.settle(*engine, after(now, ms + 1))
    };
    assert_eq!(mute(&mut volume, &mut engine, 0), 0);
    // The key raises it past the control; the next press mutes again.
    engine = 10;
    assert_eq!(mute(&mut volume, &mut engine, 100), 0);
    assert_eq!(engine, 0);
    assert_eq!(mute(&mut volume, &mut engine, 200), 10);
    assert_eq!(engine, 10);
    // The slider's own last level, after the keys moved on from it.
    volume.choose(50, after(now, 300), true);
    volume.settle(50, after(now, 310));
    volume.settle(60, after(now, 320));
    assert_eq!(volume.choose(50, after(now, 330), true), Some(50));
    // Back to where the engine still is, with another level on its way: that is sent too.
    assert_eq!(volume.choose(60, after(now, 340), true), Some(60));
  }
}
