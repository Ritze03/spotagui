//! The user's volume and the engine's. The maximum-volume setting ("cap") is applied in one of
//! two ways, per playback engine ([`uses_internal_gain`]):
//!
//! - **Internally** (librespot and the decoded sources): the engine volume IS the slider, so
//!   Spotify Connect, MPRIS and `playerctl` see 100 % at the top, and the cap becomes an output
//!   gain inside the player ([`cap_gain`], pushed to `infra::player::gain` and the decoded
//!   sources' sink). [`cap`] is then 100 and the mapping below is the identity.
//! - **On Soloist's audio stream** (Soloist has no gain setting): the cap lowers the volume of
//!   Soloist's own sink-input (`infra::soloist::stream_gain`), and the mapping is the identity too.
//! - **By scaling the volume** (Soloist, when no stream control is found): the slider's 0..100
//!   maps onto 0..cap of the engine volume.
//!
//! A phone or a speaker that plays (Spotify Connect) is not limited: the maximum is about what
//! sounds here ([`set_elsewhere`]).
//!
//! Pure functions, no `egui` and no engine in them apart from the two gain setters, shared by the
//! bar (what it shows) and the runtime (what the engine is sent).
//!
//! In the scaled case every control in the window sends the slider's own value
//! (`Action::SetVolume(user)`), and the runtime turns that into the engine's value on its way in
//! ([`capped`]), so the bar, the wheel, the keys, the small layout and the device popup cannot
//! disagree. The bar shows [`user_volume`] of what the engine reports.

use crate::core::action::Action;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, Instant};

/// Whether Soloist's cap may go onto its audio stream (`infra::soloist::stream_gain`). **Off.**
/// *Why:* the stream method needs `Status::Stream` to mean "the stream that plays right now carries
/// our volume", and nothing can prove that per PipeWire node: Soloist re-creates its stream (pause,
/// track change, device change) at 100 %, and until the next set the engine volume (the unscaled
/// slider) times a full stream is full loudness. Reported on a real machine as "the volume keeps
/// going to 100 %" and "the maximum volume does not work". Under Soloist the engine volume is
/// therefore always the slider scaled onto 0..cap ([`Method::Scaled`]), safe at every instant.
/// The stream code stays, switched off here.
pub const STREAM_METHOD: bool = false;

/// The lowest maximum volume Preferences offers, in percent.
pub const MIN_CAP: u8 = 10;

/// The user's maximum volume (the setting); the settings handle keeps it current.
static CAP: AtomicU8 = AtomicU8::new(100);

/// Whether the cap is applied inside the player (the output gain) rather than by scaling the
/// volume the engine is sent. True unless the playback engine is Soloist.
static INTERNAL: AtomicBool = AtomicBool::new(true);

/// Whether Soloist is the selected engine (the bar then shows the remembered slider, see [`slider`]).
static SOLOIST: AtomicBool = AtomicBool::new(false);

/// Whether another Spotify device (a phone, a speaker) has the sound: the maximum volume is about
/// what plays here, so that device's volume is shown and sent as it is.
static ELSEWHERE: AtomicBool = AtomicBool::new(false);

/// The slider position the user chose, 0..100, [`UNKNOWN`] before the runtime knows it.
static SLIDER: AtomicU8 = AtomicU8::new(UNKNOWN);
const UNKNOWN: u8 = 255;

/// The slider the runtime remembers (the single truth for the user's level under Soloist), if it
/// is known and Soloist is the engine. *Why:* the bar used to derive the slider from the engine's
/// echoed volume under the current mapping, so a stale echo above the cap read as 100.
pub fn slider() -> Option<u8> {
  match SLIDER.load(Ordering::Relaxed) {
    UNKNOWN => None,
    v if SOLOIST.load(Ordering::Relaxed) && !elsewhere() => Some(v),
    _ => None,
  }
}

fn publish_slider(value: u8) {
  SLIDER.store(value.min(100), Ordering::Relaxed);
}

/// The cap the slider mapping uses right now: 100 while the player applies the cap internally
/// (the slider and the engine volume are then the same number) and while another device has the
/// sound, the user's cap otherwise.
pub fn cap() -> u8 {
  if INTERNAL.load(Ordering::Relaxed) || elsewhere() {
    100
  } else {
    user_cap()
  }
}

fn elsewhere() -> bool {
  ELSEWHERE.load(Ordering::Relaxed)
}

/// Tells whether another Spotify device has the sound; before every use of [`cap`], cheap.
pub fn set_elsewhere(elsewhere: bool) {
  ELSEWHERE.store(elsewhere, Ordering::Relaxed);
}

/// The maximum volume the user chose, 10 to 100, whichever way it is applied.
pub fn user_cap() -> u8 {
  CAP.load(Ordering::Relaxed)
}

pub(super) fn set_cap(percent: u8) {
  CAP.store(percent.clamp(MIN_CAP, 100), Ordering::Relaxed);
  crate::infra::soloist::stream_gain::set_start_cap(percent.clamp(MIN_CAP, 100));
  push_gain();
}

/// Tells which playback engine is selected; called every tick, cheap. Why Soloist differs:
/// its volume is a number inside its own process (`set_volume` over its socket) and it has no
/// gain setting, so the cap can only be applied by scaling the volume it is sent.
pub fn set_soloist(soloist: bool) {
  SOLOIST.store(soloist, Ordering::Relaxed);
  let internal = uses_internal_gain(soloist);
  if INTERNAL.swap(internal, Ordering::Relaxed) != internal {
    push_gain();
  }
}

/// Whether Soloist is the selected engine, as of the last tick.
pub fn soloist_selected() -> bool {
  SOLOIST.load(Ordering::Relaxed)
}

/// How the cap is applied, for the Preferences row's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
  /// Inside the player (librespot, the decoded sources).
  Gain,
  /// Soloist: the volume of its audio stream (`infra::soloist::stream_gain`).
  Stream,
  /// Soloist, no stream control found: the slider is scaled onto 0..cap of the engine volume.
  Scaled,
}

/// The method for the Preferences text. While the stream is not confirmed yet it still reads
/// `Stream` (that is the method wanted); only [`internal_for`] says what the volume does.
pub fn method(soloist: bool) -> Method {
  method_with(STREAM_METHOD, soloist, stream_status())
}

/// [`method`] with the switch and the status given. Pure.
pub fn method_with(
  stream_method: bool,
  soloist: bool,
  status: crate::infra::soloist::stream_gain::Status,
) -> Method {
  use crate::infra::soloist::stream_gain::Status;
  match (soloist, stream_method, status) {
    (false, _, _) => Method::Gain,
    (true, false, _) | (true, true, Status::Unavailable) => Method::Scaled,
    (true, true, Status::Stream | Status::Pending) => Method::Stream,
  }
}

/// Whether the engine volume is the slider itself (the cap applied elsewhere). Pure. Under
/// Soloist only once the stream's volume has been set and confirmed: until then (start of
/// playback, a restarted Soloist, a lost stream) the volume stays scaled onto the cap, which is
/// already safe. *Why:* Soloist plays at the engine volume from its first sample, and the stream
/// only exists (and can be attenuated) after that, so the slider's full value would be a loud
/// burst. Order: the stream is lowered first, the engine volume rises after the confirmation
/// (`sync_volume` reads this after the controller took the result); on loss this turns false
/// first and the volume is lowered.
pub fn internal_for(soloist: bool, status: crate::infra::soloist::stream_gain::Status) -> bool {
  internal_with(STREAM_METHOD, soloist, status)
}

/// [`internal_for`] with the [`STREAM_METHOD`] switch given. Pure.
pub fn internal_with(
  stream_method: bool,
  soloist: bool,
  status: crate::infra::soloist::stream_gain::Status,
) -> bool {
  !soloist || (stream_method && status == crate::infra::soloist::stream_gain::Status::Stream)
}

fn stream_status() -> crate::infra::soloist::stream_gain::Status {
  crate::infra::soloist::stream_gain::status()
}

/// The linear amplitude the Soloist stream should have for the user's cap.
pub fn stream_factor() -> f32 {
  cap_gain(user_cap())
}

/// The per-engine decision: librespot and the decoded sources apply the cap as an output gain,
/// and so does Soloist while its audio stream can be controlled; otherwise Soloist keeps the
/// scaled volume.
pub fn uses_internal_gain(soloist: bool) -> bool {
  internal_for(soloist, stream_status())
}

/// The linear output factor for a cap: librespot's own volume curve (`1000^(p/100 - 1)`, the
/// 60 dB logarithmic mapping both the native player and the decoded sources use) at `cap`
/// percent. *Why that curve:* the slider's top then sounds exactly like the old behaviour with
/// the engine volume at `cap` percent, so a 40 % cap is as loud as the old slider at 40.
pub fn cap_gain(cap: u8) -> f32 {
  match cap.clamp(MIN_CAP, 100) {
    100 => 1.0,
    cap => ((f64::from(cap) / 100.0 - 1.0) * 1000f64.ln()).exp() as f32,
  }
}

/// Hands the gain in force to the players (librespot's wrapper and the decoded sources' sink).
fn push_gain() {
  let gain = if INTERNAL.load(Ordering::Relaxed) {
    cap_gain(user_cap())
  } else {
    1.0
  };
  #[cfg(feature = "streaming")]
  crate::infra::player::gain::set_output_gain(gain);
  #[cfg(feature = "audio-decode")]
  crate::infra::audio::set_output_gain(gain);
  let _ = gain;
}

/// The engine's volume for the user's slider position `user` (0 to 100) when the slider's top is
/// `cap` percent of the engine's: `user * cap / 100`, rounded. At cap 100 it is `user`.
pub fn engine_volume(user: u8, cap: u8) -> u8 {
  let cap = u32::from(cap.clamp(MIN_CAP, 100));
  ((u32::from(user.min(100)) * cap + 50) / 100) as u8
}

/// The slider position (0 to 100) that shows the engine's volume `engine` under `cap`: the
/// inverse of [`engine_volume`], and 100 for a volume above the cap (set by another client).
pub fn user_volume(engine: u8, cap: u8) -> u8 {
  let cap = u32::from(cap.clamp(MIN_CAP, 100));
  ((u32::from(engine.min(100)) * 100 + cap / 2) / cap).min(100) as u8
}

/// What the engine is sent for `action` under `cap`, given the engine's volume `engine` and the
/// step of the volume keys. Only the three volume actions change, and none at cap 100.
#[cfg(test)]
pub fn capped(action: Action, engine: u8, step: u8, cap: u8) -> Action {
  capped_with(action, user_volume(engine, cap), step, cap)
}

/// [`capped`] from the slider position `user` instead of the engine's volume: the runtime passes
/// the remembered slider, so a stale engine reading cannot move a key step's base.
pub fn capped_with(action: Action, user: u8, step: u8, cap: u8) -> Action {
  if cap >= 100 {
    return action;
  }
  match action {
    Action::SetVolume(chosen) => Action::SetVolume(engine_volume(chosen, cap)),
    Action::VolumeUp => Action::SetVolume(engine_volume(user.saturating_add(step).min(100), cap)),
    Action::VolumeDown => Action::SetVolume(engine_volume(user.saturating_sub(step), cap)),
    other => other,
  }
}

/// How long after a send or a choice an engine reading that differs is not taken as the user's.
const HOLD: Duration = Duration::from_secs(1);
/// How often an owed engine volume is sent again while the engine still reads another one.
const RESEND_EVERY: Duration = Duration::from_millis(500);

/// What the runtime has told the engine and MPRIS about the volume, and the user's slider: the one
/// place that keeps the chosen 0..100. The engine volume is derived from it for the mapping in
/// force ([`engine_volume`]); the slider is never derived back from an engine reading except for a
/// change that did not come from here (another client), and never from a reading above the cap.
#[derive(Debug, Default)]
pub struct Watch {
  cap: Option<u8>,
  slider: Option<u8>,
  /// The engine is owed `engine_volume(slider, cap)` and has not read it back yet.
  owed: bool,
  at: Option<Instant>,
  mpris: Option<u8>,
  /// Another device had the sound at the last look.
  away: bool,
}

impl Watch {
  /// The slider the user has, from the remembered one, else read off `engine` under `cap`.
  pub fn slider_or(&self, engine: u8, cap: u8) -> u8 {
    self.slider.unwrap_or_else(|| user_volume(engine, cap))
  }

  /// A volume action from the window, before it is converted for the engine: remember the level
  /// the user chose. The volume keys step from the remembered slider.
  pub fn note_action(&mut self, action: &Action, engine: u8, step: u8, cap: u8, now: Instant) {
    let current = self.slider_or(engine, cap);
    let chosen = match action {
      Action::SetVolume(user) => Some((*user).min(100)),
      Action::VolumeUp => Some(current.saturating_add(step).min(100)),
      Action::VolumeDown => Some(current.saturating_sub(step)),
      _ => None,
    };
    if let Some(chosen) = chosen {
      self.slider = Some(chosen);
      self.owed = false;
      self.at = Some(now);
      publish_slider(chosen);
    }
  }

  /// Another device has the sound: nothing is sent to it, and the slider for what plays here is
  /// kept for when the sound comes back. Returns the engine volume a player here has meanwhile
  /// under the maximum `cap`, once the slider is known.
  pub fn look_away(&mut self, cap: u8) -> Option<u8> {
    self.away = true;
    self.slider.map(|slider| engine_volume(slider, cap))
  }

  /// Called every tick with the engine's volume `engine` and the cap in force `cap`: the engine
  /// volume to send now, if any. It keeps the engine at `engine_volume(slider, cap)`:
  ///
  /// - the cap in force changed (the maximum volume, the engine, a mode switch): send the volume
  ///   the unchanged slider needs under it;
  /// - the engine reads above the cap while the cap is below 100 (a stale echo, a dropped send,
  ///   another client): send it down again, the slider stays; an owed volume is sent again every
  ///   [`RESEND_EVERY`] until it reads back;
  /// - the engine reads another value within the cap long after the last send: another client
  ///   chose it, the slider follows.
  ///
  /// - the sound came back from another device under a cap below 100: the engine is owed the
  ///   slider that was kept ([`Watch::look_away`]). At cap 100 the engine's own volume is read.
  ///
  /// The first look reads the slider off the engine volume under `cap` (a saved volume above the
  /// cap reads as the slider's top and is sent down).
  pub fn resend(&mut self, engine: u8, cap: u8, now: Instant) -> Option<u8> {
    let cap = cap.clamp(MIN_CAP, 100);
    let engine = engine.min(100);
    let first = self.cap.is_none();
    let mut edge = self.cap.replace(cap).is_some_and(|old| old != cap);
    if std::mem::take(&mut self.away) && !edge {
      if cap < 100 && self.slider.is_some() {
        edge = true;
      } else {
        self.slider = None;
      }
    }
    let slider = *self.slider.get_or_insert_with(|| user_volume(engine, cap));
    publish_slider(slider);
    let wanted = engine_volume(slider, cap);
    if edge {
      self.owed = true;
    }
    if engine == wanted {
      self.owed = false;
      return None;
    }
    if !self.owed {
      let recent = self
        .at
        .is_some_and(|at| now.saturating_duration_since(at) < HOLD);
      if engine > cap || first {
        self.owed = true;
      } else if recent {
        return None;
      } else {
        let followed = user_volume(engine, cap);
        self.slider = Some(followed);
        publish_slider(followed);
        return None;
      }
    }
    let due = edge
      || self
        .at
        .is_none_or(|at| now.saturating_duration_since(at) >= RESEND_EVERY);
    due.then(|| {
      self.at = Some(now);
      wanted
    })
  }

  /// The volume to publish on MPRIS now, if it differs from the last one published. It is the
  /// engine's own 0..100, because `playerctl volume X` is written back as the engine's volume
  /// by the engine's MPRIS handler, so a read and a write mean the same thing.
  pub fn mpris(&mut self, engine: u8) -> Option<u8> {
    (self.mpris.replace(engine) != Some(engine)).then_some(engine)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_slider_position_maps_onto_zero_to_the_maximum_volume_and_back() {
    assert_eq!(engine_volume(100, 40), 40);
    assert_eq!(engine_volume(50, 40), 20);
    assert_eq!(engine_volume(0, 40), 0);
    assert_eq!(engine_volume(77, 100), 77);
    assert_eq!(user_volume(40, 40), 100);
    assert_eq!(user_volume(20, 40), 50);
    // Set from outside above the cap: shows full.
    assert_eq!(user_volume(90, 40), 100);
    assert_eq!(user_volume(100, 10), 100);
    // The ends and an out-of-range cap clamp.
    assert_eq!(engine_volume(200, 40), 40);
    assert_eq!(engine_volume(100, 0), 10);
    assert_eq!(engine_volume(100, 250), 100);
    // A round trip settles: the engine value read back and sent again does not drift.
    for cap in [10, 25, 40, 70, 100] {
      for user in 0..=100u8 {
        let engine = engine_volume(user, cap);
        assert_eq!(
          engine_volume(user_volume(engine, cap), cap),
          engine,
          "{user}@{cap}"
        );
      }
    }
    for user in 0..=100u8 {
      assert_eq!(user_volume(engine_volume(user, 100), 100), user);
    }
  }

  #[test]
  fn the_cap_gain_is_the_native_volume_curve_at_the_cap() {
    assert_eq!(cap_gain(100), 1.0);
    // 40 % on the 60 dB curve: 1000^(-0.6), the old slider at 40.
    assert!((cap_gain(40) - 0.015_849).abs() < 1e-5, "{}", cap_gain(40));
    // Out-of-range caps clamp to what Preferences offers.
    assert_eq!(cap_gain(200), 1.0);
    assert_eq!(cap_gain(0), cap_gain(MIN_CAP));
    // A lower cap is never louder.
    for cap in MIN_CAP..100 {
      assert!(cap_gain(cap) < cap_gain(cap + 1), "{cap}");
    }
  }

  #[test]
  fn soloist_always_scales_the_volume_while_the_stream_method_is_off() {
    use crate::infra::soloist::stream_gain::Status;
    assert!(!STREAM_METHOD);
    for status in [Status::Pending, Status::Stream, Status::Unavailable] {
      // Not Soloist: always the player's own gain.
      assert!(internal_with(false, false, status));
      assert!(internal_with(true, false, status));
      // Soloist, stream method off: never, whatever a stale status says.
      assert!(!internal_with(false, true, status));
      assert_eq!(method_with(false, true, status), Method::Scaled);
      assert_eq!(method_with(false, false, status), Method::Gain);
      assert_eq!(method_with(true, false, status), Method::Gain);
    }
    // The switched-off stream method keeps its old rule: only a confirmed stream.
    assert!(!internal_with(true, true, Status::Pending));
    assert!(internal_with(true, true, Status::Stream));
    assert!(!internal_with(true, true, Status::Unavailable));
    assert_eq!(method_with(true, true, Status::Pending), Method::Stream);
    assert_eq!(method_with(true, true, Status::Unavailable), Method::Scaled);
  }

  #[test]
  fn soloist_never_starts_louder_than_the_cap() {
    use crate::infra::soloist::stream_gain::start_volume_with;
    assert_eq!(start_volume_with(100, 40), 40);
    assert_eq!(start_volume_with(60, 40), 40);
    assert_eq!(start_volume_with(24, 40), 24);
    assert_eq!(start_volume_with(100, 100), 100);
    assert_eq!(start_volume_with(250, 100), 100);
  }

  #[test]
  fn at_cap_100_every_action_goes_through_unchanged() {
    for action in [
      Action::SetVolume(37),
      Action::VolumeUp,
      Action::VolumeDown,
      Action::NextTrack,
    ] {
      assert_eq!(capped(action.clone(), 50, 10, 100), action);
    }
  }

  #[test]
  fn under_a_cap_the_slider_value_and_the_volume_keys_become_engine_volumes() {
    // Slider at the top with a cap of 40: the engine gets 40.
    assert_eq!(
      capped(Action::SetVolume(100), 0, 10, 40),
      Action::SetVolume(40)
    );
    // The engine is at 20 (the slider's 50 %): a key step is 10 slider points, so 60 % = 24.
    assert_eq!(capped(Action::VolumeUp, 20, 10, 40), Action::SetVolume(24));
    assert_eq!(
      capped(Action::VolumeDown, 20, 10, 40),
      Action::SetVolume(16)
    );
    // At the top and at the bottom they stay there.
    assert_eq!(capped(Action::VolumeUp, 40, 10, 40), Action::SetVolume(40));
    assert_eq!(capped(Action::VolumeDown, 0, 10, 40), Action::SetVolume(0));
    // An engine volume set above the cap from outside counts as 100 %.
    assert_eq!(capped(Action::VolumeUp, 90, 10, 40), Action::SetVolume(40));
    assert_eq!(
      capped(Action::VolumeDown, 90, 10, 40),
      Action::SetVolume(36)
    );
    // Other actions are not touched.
    assert_eq!(capped(Action::NextTrack, 20, 10, 40), Action::NextTrack);
  }

  fn at(ms: u64) -> Instant {
    static BASE: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *BASE.get_or_init(Instant::now) + Duration::from_millis(ms)
  }

  #[test]
  fn changing_the_cap_resends_the_volume_that_keeps_the_slider_where_it_was() {
    let mut watch = Watch::default();
    // The first look at cap 100 only learns the slider.
    assert_eq!(watch.resend(50, 100, at(0)), None);
    assert_eq!(watch.resend(50, 100, at(100)), None);
    // The slider's 50 % at cap 40 is 20.
    assert_eq!(watch.resend(50, 40, at(200)), Some(20));
    assert_eq!(watch.resend(20, 40, at(300)), None);
    // Back to 100: the slider's 50 % is 50 again.
    assert_eq!(watch.resend(20, 100, at(400)), Some(50));
    assert_eq!(watch.resend(50, 100, at(500)), None);
  }

  #[test]
  fn a_first_look_with_a_saved_volume_above_the_cap_sends_it_down_to_the_cap() {
    let mut watch = Watch::default();
    assert_eq!(watch.resend(100, 40, at(0)), Some(40));
    // A saved 60 (an old unscaled slider) is above 40 too: the slider reads as full, never louder.
    let mut watch = Watch::default();
    assert_eq!(watch.resend(60, 40, at(0)), Some(40));
    // A saved volume within the cap is the engine's own: the slider is read off it, nothing sent.
    let mut watch = Watch::default();
    assert_eq!(watch.resend(20, 40, at(0)), None);
    assert_eq!(watch.slider_or(0, 40), 50);
  }

  #[test]
  fn an_engine_reading_above_the_cap_is_sent_down_again_and_the_slider_stays() {
    let mut watch = Watch::default();
    assert_eq!(watch.resend(24, 40, at(0)), None);
    let slider = watch.slider_or(0, 40);
    assert_eq!(slider, 60);
    // A stale echo or another client puts the engine at 90: down to the slider's 24, at once.
    assert_eq!(watch.resend(90, 40, at(5000)), Some(24));
    // Still reading 90 right after: owed, but not sent again before RESEND_EVERY.
    assert_eq!(watch.resend(90, 40, at(5100)), None);
    assert_eq!(watch.resend(90, 40, at(5600)), Some(24));
    assert_eq!(watch.resend(24, 40, at(5700)), None);
    assert_eq!(watch.slider_or(0, 40), slider);
  }

  #[test]
  fn the_slider_the_user_chose_never_changes_by_itself_across_cap_and_engine_changes() {
    for cap in [10u8, 25, 40, 70, 100] {
      for chosen in [0u8, 1, 37, 50, 99, 100] {
        let mut watch = Watch::default();
        let mut t = 0;
        let mut engine = 100;
        let mut tick = |watch: &mut Watch, engine: &mut u8, cap: u8, t: &mut u64| {
          *t += 2000;
          if let Some(send) = watch.resend(*engine, cap, at(*t)) {
            *engine = send;
          }
        };
        tick(&mut watch, &mut engine, 100, &mut t);
        watch.note_action(&Action::SetVolume(chosen), engine, 10, 100, at(t));
        engine = chosen;
        // Round trips through every mode and cap, with stale high echoes in between.
        for step in [cap, 100, cap, 100, cap] {
          tick(&mut watch, &mut engine, step, &mut t);
          assert_eq!(watch.slider_or(engine, step), chosen, "{chosen}@{cap}");
          let wanted = engine_volume(chosen, step);
          assert_eq!(engine, wanted, "{chosen}@{cap} step {step}");
          // The engine is never above the slider's own mapping once settled.
          assert!(engine <= step.max(MIN_CAP));
          engine = 100; // a stale echo reads full ...
          tick(&mut watch, &mut engine, step, &mut t);
          // ... and is put back (at cap 100 it is the user's 100, an external change).
          if step < 100 {
            assert_eq!(engine, wanted, "{chosen}@{cap} stale echo");
            assert_eq!(watch.slider_or(engine, step), chosen);
          }
          engine = engine_volume(chosen, step);
          watch.slider = Some(chosen);
        }
      }
    }
  }

  #[test]
  fn engine_volume_never_exceeds_slider_times_cap_in_the_scaled_mapping() {
    for cap in [10u8, 25, 40, 70, 100] {
      for slider in 0..=100u8 {
        // Scaled (the only Soloist mapping): the stream is not touched, factor 1.
        assert!(engine_volume(slider, cap) <= cap);
        assert!(
          u32::from(engine_volume(slider, cap)) * 100 <= u32::from(slider) * u32::from(cap) + 50
        );
      }
    }
  }

  #[test]
  fn the_volume_keys_step_from_the_remembered_slider_not_from_an_engine_reading() {
    let mut watch = Watch::default();
    assert_eq!(watch.resend(24, 40, at(0)), None); // slider 60
    watch.note_action(&Action::VolumeUp, 90, 10, 40, at(10));
    assert_eq!(watch.slider_or(90, 40), 70);
    let action = capped_with(Action::VolumeUp, 60, 10, 40);
    assert_eq!(action, Action::SetVolume(28));
  }

  #[test]
  fn another_clients_change_within_the_cap_is_followed_after_the_hold() {
    let mut watch = Watch::default();
    assert_eq!(watch.resend(40, 40, at(0)), None); // slider 100
    watch.note_action(&Action::SetVolume(100), 40, 10, 40, at(100));
    // Right after our own choice a different reading is not the user's.
    assert_eq!(watch.resend(20, 40, at(200)), None);
    assert_eq!(watch.slider_or(20, 40), 100);
    // Seconds later the same reading is another client's choice.
    assert_eq!(watch.resend(20, 40, at(3000)), None);
    assert_eq!(watch.slider_or(20, 40), 50);
  }

  #[test]
  fn another_device_is_sent_nothing_and_the_slider_comes_back_with_the_sound() {
    let mut watch = Watch::default();
    assert_eq!(watch.resend(20, 40, at(0)), None); // slider 50
                                                   // A phone at 80 has the sound for a while; a player here stays at the slider under the cap.
    assert_eq!(watch.look_away(40), Some(20));
    // The user lowers the maximum meanwhile.
    assert_eq!(watch.look_away(30), Some(15));
    // Back here, still reading the phone's number: the slider's own volume is sent.
    assert_eq!(watch.resend(80, 30, at(9000)), Some(15));
    assert_eq!(watch.resend(15, 30, at(9100)), None);
    assert_eq!(watch.slider_or(0, 30), 50);
    // Below the cap too: it is not taken for a choice made elsewhere.
    watch.look_away(30);
    assert_eq!(watch.resend(9, 30, at(20_000)), Some(15));
    // With no cap to keep, the engine's own volume is what the slider shows.
    let mut watch = Watch::default();
    assert_eq!(watch.resend(20, 100, at(0)), None);
    watch.look_away(100);
    assert_eq!(watch.resend(70, 100, at(100)), None);
    assert_eq!(watch.slider_or(0, 100), 70);
  }

  #[test]
  fn mpris_is_told_the_engine_volume_once_per_change() {
    let mut watch = Watch::default();
    assert_eq!(watch.mpris(100), Some(100));
    assert_eq!(watch.mpris(100), None);
    assert_eq!(watch.mpris(35), Some(35));
    assert_eq!(watch.mpris(35), None);
  }
}
