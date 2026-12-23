use super::*;

impl App {
  /// Coalesced Web API volume for an external device.
  fn queue_api_volume(&mut self, volume: u8) {
    if self.playback_owner() == PlaybackOwner::None {
      self.set_status_message(self.strings().status.app.nothing_playing, 4);
      return;
    }
    // Soloist: the value is the current volume now and goes straight to its socket.
    #[cfg(feature = "soloist")]
    if self.hold_soloist_volume(volume) {
      return;
    }
    if self.native_parked_here() {
      self.refuse_parked_gesture();
      return;
    }
    self.pending_volume = Some(volume);
    if !self.is_volume_change_in_flight {
      self.is_volume_change_in_flight = true;
      self.dispatch(IoEvent::ChangeVolume(volume));
    }
  }

  /// A volume change never reached Spotify (a failed request, a replay the
  /// owner change dropped): release the latches so the next one can go.
  pub(crate) fn cancel_volume_change(&mut self) {
    self.is_volume_change_in_flight = false;
    self.pending_volume = None;
    self.last_dispatched_volume = None;
  }

  pub fn flush_pending_volume(&mut self) {
    #[cfg(feature = "soloist")]
    self.settle_soloist_volume();
    #[cfg(feature = "soloist")]
    self.settle_soloist_press();
    // Music has its own coalescing state; discard any Spotify volume request.
    if self.apple_music_owns_playback() {
      self.cancel_volume_change();
      return;
    }
    if self.pending_volume.is_some() && self.playback_owner() == PlaybackOwner::None {
      self.pending_volume = None;
      return;
    }
    // A decoded source took the value in its own branch; a Web API call here
    // would only latch `is_volume_change_in_flight` with no Spotify reply to
    // clear it. Drop the latch so the value does not replay at Spotify when
    // the sink changes hands; `desired_volume` reads the decoded volume from
    // the runtime state meanwhile.
    if self.active_decoded_source() {
      self.pending_volume = None;
      self.last_dispatched_volume = None;
      return;
    }
    if self.is_volume_change_in_flight {
      return; // previous request still processing
    }
    if let Some(volume) = self.pending_volume {
      if self.last_dispatched_volume == Some(volume) {
        return; // already dispatched this value, waiting for API to confirm
      }
      self.is_volume_change_in_flight = true;
      self.last_dispatched_volume = Some(volume);
      self.dispatch(IoEvent::ChangeVolume(volume));
    }
  }

  /// Another Spotify device (a phone, a speaker) has the sound: the volume shown and set is that
  /// device's own.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub(crate) fn another_device_sounds(&self) -> bool {
    self.playback_owner() == PlaybackOwner::Spotify
      && self
        .cached_playback_device_id()
        .is_some_and(|id| self.native_device_id.as_deref() != Some(id))
  }

  /// Returns the volume the UI should show and volume-up/down should use as a base.
  ///
  /// If the user just pressed a volume key, we show their input (not what the API
  /// says) because Spotify can be slow to reflect the change. Without this, you'd
  /// see the percentage jump back to the old value for a split second before
  /// correcting — especially noticeable when spamming volume up/down.
  pub fn desired_volume(&self) -> u32 {
    if self.apple_music_owns_playback() {
      return self.apple_music_volume().into();
    }
    // A decoded owner's volume is the one its setters wrote; the pending value
    // and the Spotify device volume both describe the other player.
    if self.active_decoded_source() {
      return self.runtime_state.volume_percent as u32;
    }
    // A volume asked of Soloist is the current one until it settles (its echo may lag or differ).
    #[cfg(feature = "soloist")]
    if let Some(held) = self.soloist_volume_hold() {
      return held.into();
    }
    if let Some(pending) = self.pending_volume {
      return pending as u32;
    }
    self
      .current_playback_context
      .as_ref()
      .and_then(|c| c.device.volume_percent)
      // No Spotify device volume (e.g. a decoded source is playing, or the slim
      // build has no context): fall back to the configured volume, not 0, so the
      // playbar and volume-up/down base math stay correct for every source.
      .unwrap_or(self.runtime_state.volume_percent as u32)
  }

  /// Set volume to an absolute percentage (0-100). Routes through the same
  /// commit step as the keyboard volume keys ([`Self::commit_volume`]), so Lua
  /// actions and an MPRIS `SetVolume` behave identically to keypresses.
  #[cfg_attr(not(feature = "scripting"), allow(dead_code))]
  pub fn set_volume_percent(&mut self, volume: u8) {
    if self.apple_music_owns_playback() {
      self.set_apple_music_volume(volume);
      return;
    }
    let next_volume = volume.min(100);
    let current_volume = self.desired_volume() as u8;

    if next_volume != current_volume {
      info!("setting volume to {}", next_volume);
      self.commit_volume(next_volume);
    }
  }

  /// Bump volume up. Uses `desired_volume()` as the base so rapid presses
  /// don't accidentally calculate from a stale API value.
  pub fn increase_volume(&mut self) {
    if self.apple_music_owns_playback() {
      self.set_apple_music_volume(
        self
          .apple_music_volume()
          .saturating_add(self.user_config.behavior.volume_increment),
      );
      return;
    }
    let current_volume = self.desired_volume() as u8;
    let next_volume = min(
      current_volume.saturating_add(self.user_config.behavior.volume_increment),
      100,
    );

    if next_volume != current_volume {
      info!("increasing volume: {} -> {}", current_volume, next_volume);
      self.commit_volume(next_volume);
    }
  }

  /// Bump volume down. Uses `desired_volume()` as the base so rapid presses
  /// don't accidentally calculate from a stale API value.
  pub fn decrease_volume(&mut self) {
    if self.apple_music_owns_playback() {
      self.set_apple_music_volume(
        self
          .apple_music_volume()
          .saturating_sub(self.user_config.behavior.volume_increment),
      );
      return;
    }
    let current_volume = self.desired_volume() as u8;
    let next_volume = current_volume.saturating_sub(self.user_config.behavior.volume_increment);

    if next_volume != current_volume {
      info!("decreasing volume: {} -> {}", current_volume, next_volume);
      self.commit_volume(next_volume);
    }
  }

  /// The one commit step of a volume change (set, increase, decrease; the window,
  /// the keys, Lua and MPRIS all end here). It routes by who owns the sound; each
  /// route makes the value current at once, saves it and tells MPRIS, and none of
  /// them waits for the serial pump or the tick:
  ///
  /// - a decoded owner: the gain goes straight onto the shared `LocalPlayer`
  ///   ([`Self::commit_decoded_volume`]);
  /// - librespot: `StreamingPlayer::set_volume`, directly;
  /// - Soloist, an external Spotify device: [`Self::queue_api_volume`].
  ///
  /// The `match` has no `_` arm: a new `PlaybackOwner` must choose a route here.
  /// A new decoded *source* is not an owner of its own (it is `Decoded`) and joins
  /// through [`Self::decoded_player_of`].
  fn commit_volume(&mut self, volume: u8) {
    match self.playback_owner() {
      PlaybackOwner::Decoded => self.commit_decoded_volume(volume),
      // A queue slot plays either a decoded track (the sink's own gain) or a
      // Spotify track (librespot).
      PlaybackOwner::Queue if self.active_decoded_source() => self.commit_decoded_volume(volume),
      PlaybackOwner::Queue
      | PlaybackOwner::NativeSpotify
      | PlaybackOwner::Spotify
      | PlaybackOwner::None => self.commit_spotify_volume(volume),
      // Callers answer Music before they compute a value (its base and its floor differ).
      PlaybackOwner::AppleMusic => self.set_apple_music_volume(volume),
    }
  }

  /// A decoded owner's volume: set on the active session's player at once, then
  /// the common part. `LocalPlayer::set_volume` only stores atomics and sets the
  /// rodio player's gain (a short mutex, never the audio thread), so it is safe
  /// under the `App` lock even while a device is lost or reopening.
  ///
  /// With no player yet (a start still downloading or decoding, a lost device with
  /// no session) the value is only recorded: every start reads
  /// `runtime_state.volume_percent` when it builds its sink, so it applies then.
  fn commit_decoded_volume(&mut self, volume: u8) {
    #[cfg(feature = "audio-decode")]
    if let Some(player) = self.active_decoded_player() {
      player.set_volume(volume);
    }
    self.record_volume(volume);
    // A decoded value is not owed to Spotify: nothing may replay it there.
    self.pending_volume = None;
    self.last_dispatched_volume = None;
    // The next Spotify song of a mixed playlist plays on Soloist: keep its volume
    // the same one, so the slider does not move when the sink changes hands.
    #[cfg(feature = "soloist")]
    if self.soloist_engine_selected() {
      if let Some(link) = self.soloist_link.clone() {
        link.set_volume(volume);
      }
    }
    self.display_revisions.bump(DisplayDomain::Playback);
  }

  /// A Spotify owner's volume: librespot directly when it is the player, else the
  /// coalesced Web API path (Soloist, an external device).
  fn commit_spotify_volume(&mut self, volume: u8) {
    // Use native streaming player for instant control (bypasses event channel latency)
    #[cfg(feature = "streaming")]
    if self.is_native_streaming_active_for_playback() {
      if let Some(ref player) = self.streaming_player {
        player.set_volume(volume);
        // Update UI state immediately
        if let Some(ctx) = &mut self.current_playback_context {
          ctx.device.volume_percent = Some(volume.into());
        }
        self.record_volume(volume);
        self.pending_volume = Some(volume);
        return;
      }
    }
    self.queue_api_volume(volume);
  }

  /// The part every route shares: the value is the runtime volume at once (what
  /// `desired_volume` answers for a local owner and what each start reads), it is
  /// saved, and MPRIS is told now. The window's tick (`sync_volume`) only
  /// republishes the same number, so it cannot fight this one.
  fn record_volume(&mut self, volume: u8) {
    self.runtime_state.volume_percent = volume;
    self.schedule_state_save(PersistedRuntimeState::volume_percent(volume));
    // librespot never emits VolumeChanged for a local mixer change and a decoded
    // sink has no volume event at all, so this is the only way the Volume D-Bus
    // property stays in sync.
    #[cfg(all(feature = "mpris", target_os = "linux"))]
    if let Some(ref mpris) = self.mpris_manager {
      mpris.set_volume(volume);
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::app::test_support::*;

  #[cfg(feature = "streaming")]
  #[test]
  fn a_volume_change_on_the_parked_device_sends_no_web_api_volume() {
    let (mut app, rx, _recovery_rx) = parked_native_app();

    app.increase_volume();

    assert!(rx.try_recv().is_err());
    assert!(app.pending_volume.is_none());
    app.native_backend_pending = true;
    app.increase_volume();
    assert_eq!(app.status_message(), Some("Reconnecting native streaming…"));
  }

  // Regression for transport-4: with no Spotify device volume and no pending
  // volume (the state while a decoded source plays, and the whole slim build),
  // `desired_volume` must fall back to the configured volume, not 0. The old
  // `.unwrap_or(0)` made volume-down a dead no-op and the first volume-up snap
  // to the increment. This is the only hardware-free guard for that fix — a
  // source-active transport test needs a real audio device (see report).
  #[test]
  fn desired_volume_falls_back_to_config_when_no_context() {
    let mut app = make_app_simple();
    app.current_playback_context = None;
    app.pending_volume = None;
    app.runtime_state.volume_percent = 42;

    assert_eq!(
      app.desired_volume(),
      42,
      "with no device volume and no pending volume, base volume must come from config, not 0"
    );
  }

  #[cfg(feature = "youtube")]
  #[test]
  fn a_volume_set_under_a_decoded_owner_does_not_replay_at_spotify() {
    let (tx, rx) = channel();
    let mut app = App::new(tx, UserConfig::new(), Some(SystemTime::now()));
    app.claim_decoded_sink(Source::YouTube);
    app.current_playback_context = Some(make_external_context());
    app.runtime_state.volume_percent = 60;
    app.pending_volume = Some(60);

    app.flush_pending_volume();
    assert_eq!(app.desired_volume(), 60);
    assert!(app.pending_volume.is_none());

    app.release_decoded_sink_claim();
    app.flush_pending_volume();
    assert!(rx.try_recv().is_err());
  }

  /// Every decoded source the owner predicate knows. A source added to `Source`
  /// that decodes through `LocalPlayer` must be listed here too (the exhaustive
  /// `decoded_player_of` match is what forces the compile-time half).
  fn decoded_sources() -> [crate::core::source::Source; 5] {
    use crate::core::source::Source;
    [
      Source::Local,
      Source::Subsonic,
      Source::Radio,
      Source::YouTube,
      Source::Qobuz,
    ]
  }

  fn app_under_decoded_owner(
    source: crate::core::source::Source,
    volume: u8,
  ) -> (App, std::sync::mpsc::Receiver<IoEvent>) {
    let (tx, rx) = channel();
    let mut app = App::new(tx, UserConfig::new(), Some(SystemTime::now()));
    app.claim_decoded_sink(source);
    app.current_playback_context = Some(make_external_context());
    app.runtime_state.volume_percent = volume;
    (app, rx)
  }

  #[test]
  fn a_volume_change_under_any_decoded_owner_is_current_at_once_and_sends_no_event() {
    for source in decoded_sources() {
      // No player yet (a start still loading): the value is kept, for the start to read.
      let (mut app, rx) = app_under_decoded_owner(source, 50);
      let step = app.user_config.behavior.volume_increment;

      app.set_volume_percent(30);
      assert_eq!(app.desired_volume(), 30, "{source:?} set");
      assert_eq!(
        app.runtime_state.volume_percent, 30,
        "{source:?} start value"
      );
      app.increase_volume();
      assert_eq!(app.desired_volume(), 30 + step as u32, "{source:?} up");
      app.decrease_volume();
      app.decrease_volume();
      assert_eq!(app.desired_volume(), 30 - step as u32, "{source:?} down");
      assert!(rx.try_recv().is_err(), "{source:?} sent an event");
      assert!(
        app.pending_volume.is_none(),
        "{source:?} owes Spotify a volume"
      );
    }
  }

  #[test]
  fn quick_steps_under_a_decoded_owner_add_up() {
    let (mut app, rx) = app_under_decoded_owner(crate::core::source::Source::Local, 20);
    let step = app.user_config.behavior.volume_increment as u32;

    for _ in 0..5 {
      app.increase_volume();
    }
    assert_eq!(app.desired_volume(), 20 + 5 * step);
    // A system knob's absolute values land in order, the last one wins.
    app.set_volume_percent(70);
    app.set_volume_percent(65);
    assert_eq!(app.desired_volume(), 65);
    // The ends hold.
    app.set_volume_percent(250);
    assert_eq!(app.desired_volume(), 100);
    app.increase_volume();
    assert_eq!(app.desired_volume(), 100);
    app.set_volume_percent(0);
    app.decrease_volume();
    assert_eq!(app.desired_volume(), 0);
    assert!(rx.try_recv().is_err());
  }

  #[test]
  fn the_volume_kept_under_a_file_is_what_the_next_owner_starts_from() {
    // A mixed playlist: a file takes the sink from a Spotify song and gives it back.
    let (mut app, rx) = app_under_decoded_owner(crate::core::source::Source::Local, 50);
    app.set_volume_percent(35);
    app.release_decoded_sink_claim();
    app.flush_pending_volume();
    assert_eq!(app.runtime_state.volume_percent, 35);
    assert!(app.pending_volume.is_none());
    assert!(rx.try_recv().is_err(), "nothing replays at Spotify");
    app.claim_decoded_sink(crate::core::source::Source::Local);
    assert_eq!(app.desired_volume(), 35, "the slider does not move");
  }

  #[test]
  fn an_external_spotify_device_still_gets_the_coalesced_web_api_volume() {
    let (mut app, rx) = session_free_app();
    app.spotify_connected = true;
    app.current_playback_context = Some(make_external_context());
    app.runtime_state.volume_percent = 50;

    app.set_volume_percent(30);
    app.set_volume_percent(20);

    assert!(matches!(rx.try_recv(), Ok(IoEvent::ChangeVolume(30))));
    assert!(
      rx.try_recv().is_err(),
      "the second value waits for the first"
    );
    assert_eq!(app.desired_volume(), 20);
  }

  #[test]
  fn only_another_device_that_has_the_sound_counts_as_elsewhere() {
    let (mut app, _rx) = session_free_app();
    app.spotify_connected = true;
    assert!(!app.another_device_sounds(), "nothing plays");
    let mut context = make_external_context();
    context.device.id = Some("phone".to_string());
    app.current_playback_context = Some(context);
    assert!(app.another_device_sounds());
    // This computer's own device, whichever engine is behind it.
    app.native_device_id = Some("phone".to_string());
    assert!(!app.another_device_sounds());
    // A song file here, with the phone's playback still in the cache.
    app.native_device_id = Some("here".to_string());
    app.claim_decoded_sink(crate::core::source::Source::Local);
    assert!(!app.another_device_sounds());
  }

  #[test]
  fn nothing_playing_refuses_a_volume_change() {
    let (mut app, rx) = session_free_app();
    app.runtime_state.volume_percent = 50;

    app.increase_volume();

    assert!(rx.try_recv().is_err());
    assert_eq!(app.status_message(), Some("Nothing is playing"));
  }

  #[cfg(feature = "audio-decode")]
  #[test]
  fn no_source_has_a_player_before_a_session_starts() {
    let app = make_app_simple();
    for source in crate::core::source::Source::ALL {
      assert!(app.decoded_player_of(source).is_none(), "{source:?}");
    }
    assert!(app.active_decoded_player().is_none());
  }
}
