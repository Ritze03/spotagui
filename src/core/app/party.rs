use super::*;

/// The host sends its state every 2 s; a guest that heard none for longer stops relaying.
const HOST_STATE_FRESH: Duration = Duration::from_secs(5);

#[cfg(test)]
const PARTY_NEEDS_SPOTIFY: &str =
  "Listening Party needs Spotify. Press `d` and pick Spotify to log in.";

impl App {
  pub(crate) fn party_status(&self) -> &PartyStatus {
    &self.party_status
  }

  pub(crate) fn party_session(&self) -> Option<&PartySession> {
    self.party_session.as_ref()
  }

  pub(crate) fn set_party_status(&mut self, status: PartyStatus) {
    self.party_status = status;
    self.display_revisions.bump(DisplayDomain::Party);
  }

  pub(crate) fn set_party_session(&mut self, session: Option<PartySession>) {
    self.party_session = session;
    self.party_seek = PartyFollowState::default();
    self.display_revisions.bump(DisplayDomain::Party);
  }

  /// The live session for an in-place update; bumps the party revision when one exists.
  pub(crate) fn party_session_mut(&mut self) -> Option<&mut PartySession> {
    let session = self.party_session.as_mut()?;
    self.display_revisions.bump(DisplayDomain::Party);
    Some(session)
  }

  /// Host a party; needs a Spotify session, the relay drives Spotify playback.
  pub(crate) fn start_party(&mut self) {
    if !self.spotify_connected {
      self.set_status_message(self.strings().status.app.party_needs_spotify, 6);
      return;
    }
    self.dispatch(IoEvent::StartParty(ControlMode::HostOnly));
  }

  /// Join a party; same session requirement as `start_party`.
  pub(crate) fn join_party(&mut self, code: String, name: String) {
    if !self.spotify_connected {
      self.set_status_message(self.strings().status.app.party_needs_spotify, 6);
      return;
    }
    self.dispatch(IoEvent::JoinParty { code, name });
    // The typed code and name are consumed only by a join that went out.
    self.view.party_input.clear();
    self.view.party_input_idx = 0;
    self.view.party_join_name.clear();
  }

  /// The local write is optimistic on purpose: the relay handler never writes
  /// the session back, so the popup's "Control" label renders from it.
  pub(crate) fn toggle_party_control_mode(&mut self) {
    let Some(session) = &mut self.party_session else {
      return;
    };
    let updated_mode = match session.control_mode {
      ControlMode::HostOnly => ControlMode::SharedControl,
      ControlMode::SharedControl => ControlMode::HostOnly,
    };
    session.control_mode = updated_mode.clone();
    self.display_revisions.bump(DisplayDomain::Party);
    self.dispatch(IoEvent::SetPartyControlMode(updated_mode));
  }

  /// The party follows Spotify transport only. Coarser than the transport
  /// guard on purpose: a queued Spotify track keeps librespot, but a guest must
  /// not drive the host's queue slot. A parked native backend has no Spotify
  /// playback to relay or follow.
  pub(crate) fn party_yields_to_local_playback(&self) -> bool {
    self.apple_music_owns_playback()
      || self.playback_owner().owns_local_sink()
      || self.native_parked_here()
  }

  /// A guest heard the host publish playback it can follow. No revision bump: nothing shows it.
  pub(crate) fn note_host_state(&mut self) {
    if let Some(session) = self.party_session.as_mut() {
      session.host_state_at = Some(Instant::now());
    }
  }

  /// A shared-control guest sends its transport to the host instead of playing it,
  /// while the host publishes playback the party follows.
  pub(crate) fn relay_party_transport(&mut self, action: PlaybackAction) -> bool {
    let relays = self.party_session().is_some_and(|session| {
      session.role == PartyRole::Guest
        && session.control_mode == ControlMode::SharedControl
        && session
          .host_state_at
          .is_some_and(|at| at.elapsed() < HOST_STATE_FRESH)
    }) && !self.party_yields_to_local_playback();
    if relays {
      self.dispatch(IoEvent::PartyPlaybackCommand(action));
    }
    relays
  }

  /// A shared-control guest sends the track it picked to the host instead of playing it, under
  /// the same conditions as [`Self::relay_party_transport`]. Why: the host's next sync state
  /// would overwrite a local start within 2 s, and the host is the one that must play it.
  pub(crate) fn relay_party_play_track(&mut self, uri: String) -> bool {
    let relayed = self.relay_party_transport(PlaybackAction::PlayTrack { uri: uri.clone() });
    log::debug!("[party] guest pick {uri}: relayed to host = {relayed}");
    relayed
  }

  /// A guest's pick of a track in a party: `true` when it was taken over (sent to the host in
  /// shared control, or refused with a status in host-controls), `false` to play it locally
  /// (no party, hosting, or the party yields to local playback). `uri` is `None` for a pick
  /// with no track (a whole context), which always stays local.
  pub(crate) fn party_guest_pick(&mut self, uri: Option<String>) -> bool {
    let Some(uri) = uri else {
      return false;
    };
    if self.relay_party_play_track(uri) {
      return true;
    }
    self.refuse_host_controls_guest()
  }

  /// A guest in Host controls: says so and returns `true`, so the caller does nothing. `false`
  /// for everyone else, and while the party yields to local playback.
  pub(crate) fn refuse_host_controls_guest(&mut self) -> bool {
    let host_only_guest = self.party_session().is_some_and(|session| {
      session.role == PartyRole::Guest && session.control_mode == ControlMode::HostOnly
    }) && !self.party_yields_to_local_playback();
    if host_only_guest {
      self.set_status_message(self.strings().status.app.party_host_controls, 4);
    }
    host_only_guest
  }

  /// The one answer to "may this seek happen" for a key, a bar or a lyric click: `true` means a
  /// guest in Host controls was refused (nothing may move). Otherwise a shared-control guest's
  /// seek is also sent to the host and a host notes it, see [`Self::note_party_seek`].
  #[cfg_attr(
    not(any(
      all(feature = "mpris", target_os = "linux"),
      all(feature = "windows-media", target_os = "windows")
    )),
    allow(dead_code)
  )]
  pub(crate) fn party_seek_gate(&mut self, position_ms: u32) -> bool {
    if self.refuse_host_controls_guest() {
      return true;
    }
    self.note_party_seek(position_ms);
    false
  }

  /// [`Self::note_party_seek`] for a seek about to be executed locally; `true` when the host
  /// takes it over entirely: a relayed seek past the end is the host's next track, and a guest
  /// that also skipped its own player would skip a queue the host does not play.
  pub(crate) fn party_swallows_seek(&mut self, position_ms: u32) -> bool {
    self.note_party_seek(position_ms)
      && self
        .playing_duration_ms()
        .is_some_and(|duration| position_ms >= duration)
  }

  /// A seek reached the Spotify player (`position_ms`). A shared-control guest sends it to the
  /// host too and holds off the host's older states ([`PartyFollowState::own`]); a host schedules
  /// a state for its guests at once. Called where the throttle lets a seek out, so a held key
  /// sends only what is executed. No-op outside a party; `true` when it was sent to the host.
  pub(crate) fn note_party_seek(&mut self, position_ms: u32) -> bool {
    let role = self.party_session().map(|session| session.role.clone());
    match role {
      Some(PartyRole::Host) => {
        let now = Instant::now();
        let first = self.party_seek.host_note.map_or(now, |(first, _)| first);
        self.party_seek.host_note = Some((first, now));
        false
      }
      Some(PartyRole::Guest) => {
        let relayed = self.relay_party_transport(PlaybackAction::Seek {
          position_ms: position_ms.into(),
        });
        if relayed {
          self.party_seek.own = Some((position_ms.into(), Instant::now()));
        }
        relayed
      }
      None => false,
    }
  }

  /// Whether the host should publish its state now because it seeked, once the seeking has
  /// paused (a held key or a drag sends one state, not one per step).
  pub(crate) fn party_seek_sync_due(&mut self) -> bool {
    let due = self
      .party_seek
      .host_note
      .is_some_and(|(first, last)| seek_sync_due(first.elapsed(), last.elapsed()));
    if due {
      self.party_seek.host_note = None;
    }
    due
  }

  /// Seeks the Spotify player and records it where a stale report cannot undo it: the bar, the
  /// settle window of the API clock and the native clock. What a party seek that is not the
  /// user's own gesture uses (the host's answer to a guest, a guest's drift correction).
  /// Never past the end of the song: a guest's estimate of the host's place can overshoot it.
  pub(crate) fn party_seek_player(&mut self, position_ms: u32) {
    if self.native_parked_here() {
      return;
    }
    let position_ms = self
      .playing_duration_ms()
      .map_or(position_ms, |d| position_ms.min(d.saturating_sub(1)));
    self.song_progress_ms = position_ms.into();
    self.seek_ms = None;
    let now = Instant::now();
    self.instant_since_last_current_playback_poll = now;
    self.last_api_seek = Some(now);
    #[cfg(feature = "streaming")]
    if self.is_native_streaming_active_for_playback() {
      self.record_native_seek(position_ms);
    }
    self.dispatch(IoEvent::Seek(position_ms));
  }

  /// A guest's seek that reached the host: it seeks, or skips when the place is past the end
  /// (what the same seek means for the user at home).
  pub(crate) fn party_host_seek(&mut self, position_ms: u32) {
    if self
      .playing_duration_ms()
      .is_some_and(|duration| position_ms >= duration)
    {
      self.dispatch(IoEvent::NextTrack);
    } else {
      self.party_seek_player(position_ms);
    }
  }

  /// A guest's drift correction for a host state: the position to seek to, or `None` when the
  /// guest is close enough, or a correction is still settling ([`follow_seek`]).
  pub(crate) fn party_follow_seek(
    &mut self,
    host_ms: u64,
    current_ms: u64,
    playing: bool,
  ) -> Option<u32> {
    follow_seek(
      &mut self.party_seek,
      Instant::now(),
      host_ms,
      current_ms,
      playing,
    )
  }

  /// A new track makes every seek memory of the old one meaningless.
  pub(crate) fn party_forget_seeks(&mut self) {
    self.party_seek.clear_track();
  }

  /// How long a host state was on its way, in ms, without trusting both clocks to agree: the
  /// smallest difference seen in this party is taken as the clock skew.
  pub(crate) fn party_transit_ms(&mut self, now_ms: u64, sent_ms: u64) -> u64 {
    self.party_seek.transit_ms(now_ms, sent_ms)
  }

  /// The song the guest's player reports as playing, canonical: Soloist's own report first,
  /// then librespot's, then the polled item (which can stay on the old song for seconds).
  pub(crate) fn party_current_uri(&self) -> Option<String> {
    self
      .soloist_reported_uri()
      .or_else(|| crate::infra::media_metadata::current_playback_snapshot(self)?.item_uri)
      .and_then(|uri| crate::infra::network::ids::playable_id(&uri).map(|id| id.uri()))
  }

  /// What a guest does about the host's track `host_uri` ([`follow_track`]).
  pub(crate) fn party_follow_track(
    &mut self,
    host_uri: &str,
    current: Option<String>,
  ) -> TrackFollow {
    follow_track(&mut self.party_seek, Instant::now(), host_uri, current)
  }

  /// An OS play (`Some(true)`), pause (`Some(false)`) or play/pause (`None`) key for a relaying guest.
  #[cfg_attr(
    not(any(
      all(feature = "mpris", target_os = "linux"),
      all(feature = "macos-media", target_os = "macos"),
      all(feature = "windows-media", target_os = "windows")
    )),
    allow(dead_code)
  )]
  pub(crate) fn relay_party_play_key(&mut self, play: Option<bool>) -> bool {
    match play {
      None => self.relay_party_toggle(),
      Some(true) => self.relay_party_transport(PlaybackAction::Play),
      Some(false) => self.relay_party_transport(PlaybackAction::Pause),
    }
  }

  /// Play or pause for a relaying guest, flipped at once so quick presses alternate.
  pub(crate) fn relay_party_toggle(&mut self) -> bool {
    let playing = crate::core::plugin_api::playback_state(self).is_some_and(|p| p.is_playing);
    let action = if playing {
      PlaybackAction::Pause
    } else {
      PlaybackAction::Play
    };
    if !self.relay_party_transport(action) {
      return false;
    }
    if self.native_is_playing.is_some() {
      self.native_is_playing = Some(!playing);
    }
    true
  }
}

/// Beyond this a guest is told to seek (ms).
const DRIFT_LIMIT_MS: u64 = 3000;
/// Two places this close count as the same one when a seek is checked against the host (ms).
const SAME_PLACE_MS: u64 = 1500;
/// A correction or a guest's own seek is given this long to take before it is judged again.
const SEEK_SETTLE: Duration = Duration::from_secs(5);
/// A host publishes its state this long after its last seek step, or after [`SEEK_SYNC_MAX`] of steps.
const SEEK_SYNC_QUIET: Duration = Duration::from_millis(250);
const SEEK_SYNC_MAX: Duration = Duration::from_secs(1);
/// The most a state's age is taken to be (ms); more is a clock that cannot be trusted.
const MAX_TRANSIT_MS: i64 = 5000;

/// What a party remembers about seeks. Why it exists: the host's state arrives every 2 s and
/// repeats while a seek settles, and the player reports the new place late, so a guest that
/// judged each state alone would seek again and again, or be pulled back by a state that was
/// sent before its own seek.
#[derive(Default)]
pub(crate) struct PartyFollowState {
  /// The drift correction a guest issued: the host's place it sought to, and when.
  follow: Option<(u64, Instant)>,
  /// The seek a shared-control guest sent to the host, and when; host states older than it
  /// are ignored until one agrees with it.
  own: Option<(u64, Instant)>,
  /// A host's seek steps not yet published: the first and the latest.
  host_note: Option<(Instant, Instant)>,
  /// The start a guest issued for the host's track ([`follow_track`]).
  start: Option<FollowStart>,
  /// The smallest `now - sent` seen: the clock skew plus the least latency.
  clock_floor_ms: Option<i64>,
}

impl PartyFollowState {
  /// Forget everything about the track that was playing.
  fn clear_track(&mut self) {
    self.follow = None;
    self.own = None;
  }

  fn transit_ms(&mut self, now_ms: u64, sent_ms: u64) -> u64 {
    let diff = now_ms as i64 - sent_ms as i64;
    let floor = self.clock_floor_ms.map_or(diff, |floor| floor.min(diff));
    self.clock_floor_ms = Some(floor);
    (diff - floor).clamp(0, MAX_TRANSIT_MS) as u64
  }
}

/// The decision behind [`App::party_follow_seek`]: `host_ms` is where the host is now (state
/// plus transit), `current_ms` where this guest is. A seek is due when they differ by more than
/// the drift limit, except while (1) a seek of the guest's own is on its way to the host and the
/// state predates it, or (2) the previous correction is settling and the host still is where
/// that correction put us. A host that moved somewhere else is followed at once.
fn follow_seek(
  state: &mut PartyFollowState,
  now: Instant,
  host_ms: u64,
  current_ms: u64,
  playing: bool,
) -> Option<u32> {
  let expected = |target: u64, at: Instant| {
    if playing {
      target + now.saturating_duration_since(at).as_millis() as u64
    } else {
      target
    }
  };
  if let Some((target, at)) = state.own {
    let over = now.saturating_duration_since(at) >= SEEK_SETTLE;
    if !over && host_ms.abs_diff(expected(target, at)) > DRIFT_LIMIT_MS {
      return None;
    }
    state.own = None;
  }
  if current_ms.abs_diff(host_ms) <= DRIFT_LIMIT_MS {
    return None;
  }
  if let Some((target, at)) = state.follow {
    if now.saturating_duration_since(at) < SEEK_SETTLE
      && host_ms.abs_diff(expected(target, at)) <= SAME_PLACE_MS
    {
      return None;
    }
  }
  let position = u32::try_from(host_ms).ok()?;
  state.follow = Some((host_ms, now));
  Some(position)
}

/// The decision behind [`App::party_seek_sync_due`].
fn seek_sync_due(since_first: Duration, since_last: Duration) -> bool {
  since_last >= SEEK_SYNC_QUIET || since_first >= SEEK_SYNC_MAX
}

/// A start is not issued again for the same host track inside this window: Soloist and librespot
/// take a few seconds to report the new track, and the host's state arrives every 2 s.
const SYNC_START_WINDOW: Duration = Duration::from_secs(6);
/// A start that never took is tried this often for one host track, then left alone.
const SYNC_START_ATTEMPTS: u8 = 3;

/// A start a guest issued because the host plays `host_uri`.
struct FollowStart {
  host_uri: String,
  at: Instant,
  /// What the player reported when it was issued: a different report later means it took.
  before: Option<String>,
  attempts: u8,
}

/// What [`follow_track`] decided for one host state.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TrackFollow {
  /// The guest plays the host's song: its player reports that uri, or a song other than the one
  /// before our start (the same song under another uri, since Spotify relinks tracks).
  pub on_track: bool,
  /// The start has to be issued now.
  pub start: bool,
}

/// The decision behind [`App::party_follow_track`]. `current` is what the player reports (not the
/// polled item alone), `before` in [`FollowStart`] what it reported at the start. Why: judging
/// by the polled item restarted the song at 0 every 6-8 s whenever that item stayed another uri
/// than the host's (a late poll, a relinked track): the guest was told "other track" each time
/// the window ran out. Now a start counts as taken as soon as the player moved off what it
/// played, until the host's uri changes; it is repeated only when it did not take.
fn follow_track(
  state: &mut PartyFollowState,
  now: Instant,
  host_uri: &str,
  current: Option<String>,
) -> TrackFollow {
  if current.as_deref() == Some(host_uri) {
    state.start = None;
    return TrackFollow {
      on_track: true,
      start: false,
    };
  }
  if let Some(start) = state.start.as_mut().filter(|s| s.host_uri == host_uri) {
    if current.is_some() && current != start.before {
      return TrackFollow {
        on_track: true,
        start: false,
      };
    }
    if now.saturating_duration_since(start.at) < SYNC_START_WINDOW
      || start.attempts >= SYNC_START_ATTEMPTS
    {
      return TrackFollow {
        on_track: false,
        start: false,
      };
    }
    start.attempts += 1;
    start.at = now;
    return TrackFollow {
      on_track: false,
      start: true,
    };
  }
  state.start = Some(FollowStart {
    host_uri: host_uri.to_string(),
    at: now,
    before: current,
    attempts: 1,
  });
  TrackFollow {
    on_track: false,
    start: true,
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::action::Action;
  use crate::core::app::test_support::*;

  #[test]
  fn start_party_without_a_session_dispatches_nothing_and_says_why() {
    let (mut app, rx) = session_free_app();

    app.apply(Action::StartParty);

    assert!(rx.try_recv().is_err());
    assert_eq!(app.status_message.as_deref(), Some(PARTY_NEEDS_SPOTIFY));
  }

  #[test]
  fn join_party_without_a_session_dispatches_nothing_and_keeps_the_input() {
    let (mut app, rx) = session_free_app();
    app.view.party_input = "ABC123".chars().collect();
    app.view.party_input_idx = 6;
    app.view.party_join_name = "Guest".chars().collect();

    app.apply(Action::JoinParty {
      code: "ABC123".to_string(),
      name: "Guest".to_string(),
    });

    assert!(rx.try_recv().is_err());
    assert_eq!(app.status_message.as_deref(), Some(PARTY_NEEDS_SPOTIFY));
    assert_eq!(app.view.party_input.iter().collect::<String>(), "ABC123");
    assert_eq!(app.view.party_input_idx, 6);
    assert_eq!(app.view.party_join_name.iter().collect::<String>(), "Guest");
  }

  #[test]
  fn join_party_with_a_session_dispatches_and_clears_the_input() {
    let (tx, rx) = channel();
    let mut app = App::new(tx, UserConfig::new(), Some(SystemTime::now()));
    app.view.party_input = "ABC123".chars().collect();
    app.view.party_input_idx = 6;
    app.view.party_join_name = "Guest".chars().collect();

    app.apply(Action::JoinParty {
      code: "ABC123".to_string(),
      name: "Guest".to_string(),
    });

    assert!(matches!(rx.try_recv(), Ok(IoEvent::JoinParty { .. })));
    assert!(app.view.party_input.is_empty());
    assert_eq!(app.view.party_input_idx, 0);
    assert!(app.view.party_join_name.is_empty());
  }

  fn app_in_party(
    role: PartyRole,
    control_mode: ControlMode,
  ) -> (App, std::sync::mpsc::Receiver<IoEvent>) {
    let (tx, rx) = channel();
    let mut app = App::new(tx, UserConfig::new(), Some(SystemTime::now()));
    app.set_party_session(Some(PartySession {
      role,
      code: "ABC123".to_string(),
      guests: Vec::new(),
      control_mode,
      host_name: "Host".to_string(),
      host_state_at: Some(Instant::now()),
    }));
    (app, rx)
  }

  fn relayed(rx: &std::sync::mpsc::Receiver<IoEvent>) -> Vec<PlaybackAction> {
    rx.try_iter()
      .filter_map(|event| match event {
        IoEvent::PartyPlaybackCommand(action) => Some(action),
        _ => None,
      })
      .collect()
  }

  #[test]
  fn a_shared_control_guest_sends_its_transport_to_the_host() {
    let (mut app, rx) = app_in_party(PartyRole::Guest, ControlMode::SharedControl);
    // The host's sync has the guest's native player playing.
    app.current_playback_context = Some(make_external_context());
    app.is_streaming_active = true;
    app.native_track_info = Some(NativeTrackInfo::default());
    app.native_is_playing = Some(true);

    app.apply(Action::TogglePlayback);
    app.apply(Action::TogglePlayback);
    app.apply(Action::NextTrack);
    app.apply(Action::PreviousTrack);
    app.apply(Action::ForcePreviousTrack);

    assert_eq!(
      relayed(&rx),
      vec![
        PlaybackAction::Pause,
        PlaybackAction::Play,
        PlaybackAction::NextTrack,
        PlaybackAction::PrevTrack,
        PlaybackAction::ForcePrevTrack,
      ]
    );
  }

  #[test]
  fn a_shared_control_guest_sends_os_play_and_pause_keys_to_the_host() {
    let (mut app, rx) = app_in_party(PartyRole::Guest, ControlMode::SharedControl);

    assert!(app.relay_party_play_key(Some(false)));
    assert!(app.relay_party_play_key(Some(true)));

    assert_eq!(
      relayed(&rx),
      vec![PlaybackAction::Pause, PlaybackAction::Play]
    );
  }

  #[test]
  fn a_guest_whose_host_publishes_nothing_to_follow_keeps_its_transport_local() {
    let (mut app, rx) = app_in_party(PartyRole::Guest, ControlMode::SharedControl);
    if let Some(session) = app.party_session.as_mut() {
      session.host_state_at = None;
    }

    app.apply(Action::NextTrack);

    assert!(relayed(&rx).is_empty());
  }

  #[test]
  fn a_host_only_guest_keeps_its_transport_local() {
    let (mut app, rx) = app_in_party(PartyRole::Guest, ControlMode::HostOnly);

    app.apply(Action::NextTrack);

    assert!(relayed(&rx).is_empty());
  }

  fn starts(rx: &std::sync::mpsc::Receiver<IoEvent>) -> usize {
    rx.try_iter()
      .filter(|event| matches!(event, IoEvent::StartPlayback(..)))
      .count()
  }

  #[test]
  fn a_shared_control_guest_sends_a_picked_track_to_the_host() {
    let (mut app, rx) = app_in_party(PartyRole::Guest, ControlMode::SharedControl);

    app.apply(Action::PlayTrackInContext {
      context: "spotify:playlist:x".into(),
      track: "spotify:track:a".into(),
    });
    app.apply(Action::PlayUris {
      uris: vec!["spotify:track:b".into(), "spotify:track:c".into()],
      offset: Some(1),
    });

    let events: Vec<IoEvent> = rx.try_iter().collect();
    let sent: Vec<&PlaybackAction> = events
      .iter()
      .filter_map(|e| match e {
        IoEvent::PartyPlaybackCommand(a) => Some(a),
        _ => None,
      })
      .collect();
    assert_eq!(
      sent,
      vec![
        &PlaybackAction::PlayTrack {
          uri: "spotify:track:a".into()
        },
        &PlaybackAction::PlayTrack {
          uri: "spotify:track:c".into()
        },
      ]
    );
    assert!(!events
      .iter()
      .any(|e| matches!(e, IoEvent::StartPlayback(..))));
  }

  #[test]
  fn a_host_controls_guest_cannot_start_a_track_and_is_told_so() {
    let (mut app, rx) = app_in_party(PartyRole::Guest, ControlMode::HostOnly);

    app.apply(Action::PlayUris {
      uris: vec!["spotify:track:a".into()],
      offset: None,
    });

    assert_eq!(starts(&rx), 0);
    assert_eq!(app.status_message(), Some("The host controls playback"));
  }

  #[test]
  fn a_pick_outside_a_party_or_while_hosting_plays_locally() {
    let (mut app, rx) = session_free_app();
    app.apply(Action::PlayUris {
      uris: vec!["spotify:track:a".into()],
      offset: None,
    });
    assert_eq!(starts(&rx), 1);

    let (mut host, rx) = app_in_party(PartyRole::Host, ControlMode::SharedControl);
    host.apply(Action::PlayUris {
      uris: vec!["spotify:track:a".into()],
      offset: None,
    });
    assert_eq!(starts(&rx), 1);
  }

  #[test]
  fn a_guest_pick_with_a_stale_host_state_in_shared_control_plays_locally() {
    let (mut app, rx) = app_in_party(PartyRole::Guest, ControlMode::SharedControl);
    if let Some(session) = app.party_session.as_mut() {
      session.host_state_at = None;
    }
    app.apply(Action::PlayUris {
      uris: vec!["spotify:track:a".into()],
      offset: None,
    });
    assert_eq!(starts(&rx), 1);
  }

  #[test]
  fn a_host_never_relays_its_own_transport() {
    let (mut app, rx) = app_in_party(PartyRole::Host, ControlMode::SharedControl);

    app.apply(Action::NextTrack);
    app.apply(Action::TogglePlayback);

    assert!(relayed(&rx).is_empty());
  }

  // ---- seeking ----

  const TRACK: &str = "0000000000000000000001";

  fn track_context() -> CurrentPlaybackContext {
    CurrentPlaybackContext {
      item: Some(PlayableItem::Track(full_track(TRACK, "A"))),
      ..make_external_context()
    }
  }

  fn guest_at(position_ms: u128, mode: ControlMode) -> (App, std::sync::mpsc::Receiver<IoEvent>) {
    let (mut app, rx) = app_in_party(PartyRole::Guest, mode);
    app.current_playback_context = Some(track_context());
    app.song_progress_ms = position_ms;
    (app, rx)
  }

  fn events(rx: &std::sync::mpsc::Receiver<IoEvent>) -> Vec<String> {
    rx.try_iter()
      .map(|event| match event {
        IoEvent::PartyPlaybackCommand(PlaybackAction::Seek { position_ms }) => {
          format!("relay seek {position_ms}")
        }
        IoEvent::PartyPlaybackCommand(other) => format!("relay {other:?}"),
        IoEvent::Seek(ms) => format!("seek {ms}"),
        IoEvent::NextTrack => "next".to_string(),
        IoEvent::SyncPlayback => "sync".to_string(),
        _ => "other".to_string(),
      })
      .collect()
  }

  #[test]
  fn a_shared_control_guest_seek_goes_to_the_host_and_moves_its_own_player() {
    let (mut app, rx) = guest_at(10_000, ControlMode::SharedControl);

    app.apply(Action::SeekTo(60_000));

    assert_eq!(events(&rx), ["relay seek 60000", "seek 60000"]);
    assert_eq!(app.song_progress_ms, 60_000);
  }

  #[test]
  fn the_seek_keys_of_a_shared_control_guest_relay_their_target() {
    let (mut app, rx) = guest_at(30_000, ControlMode::SharedControl);
    let step = u64::from(app.user_config.behavior.seek_milliseconds);

    app.apply(Action::SeekForward);
    app.last_api_seek = None;
    app.apply(Action::SeekBackward);

    assert_eq!(
      events(&rx),
      [
        format!("relay seek {}", 30_000 + step),
        format!("seek {}", 30_000 + step),
        format!("relay seek {}", 30_000),
        format!("seek {}", 30_000),
      ]
    );
  }

  #[test]
  fn a_held_seek_key_sends_only_the_target_that_is_executed() {
    let (mut app, rx) = guest_at(30_000, ControlMode::SharedControl);
    let step = u64::from(app.user_config.behavior.seek_milliseconds);

    app.apply(Action::SeekForward);
    app.apply(Action::SeekForward);
    app.apply(Action::SeekForward);
    assert_eq!(events(&rx).len(), 2, "the throttled steps wait");

    app.last_api_seek = Some(Instant::now() - Duration::from_secs(1));
    app.flush_pending_api_seek();

    assert_eq!(
      events(&rx),
      [
        format!("relay seek {}", 30_000 + 3 * step),
        format!("seek {}", 30_000 + 3 * step)
      ]
    );
  }

  #[test]
  fn a_media_key_seek_relays_and_a_host_controls_guest_is_refused() {
    let (mut shared, rx) = guest_at(0, ControlMode::SharedControl);
    assert!(!shared.party_seek_gate(45_000));
    assert_eq!(events(&rx), ["relay seek 45000"]);

    let (mut host_only, rx) = guest_at(0, ControlMode::HostOnly);
    assert!(host_only.party_seek_gate(45_000));
    assert!(events(&rx).is_empty());
    assert_eq!(
      host_only.status_message(),
      Some("The host controls playback")
    );
  }

  #[test]
  fn a_host_controls_guest_cannot_seek_and_is_told_so() {
    let (mut app, rx) = guest_at(30_000, ControlMode::HostOnly);

    app.apply(Action::SeekTo(90_000));
    assert_eq!(app.status_message(), Some("The host controls playback"));
    app.apply(Action::SeekForward);
    app.apply(Action::SeekBackward);

    assert!(events(&rx).is_empty());
    assert_eq!(app.song_progress_ms, 30_000);
  }

  #[test]
  fn a_seek_past_the_end_is_the_hosts_next_track_when_relayed() {
    let (mut app, rx) = guest_at(170_000, ControlMode::SharedControl);

    app.apply(Action::SeekTo(5_000_000));

    // The guest's own player is left to the host's next state.
    assert_eq!(events(&rx), ["relay seek 180000"]);
  }

  #[test]
  fn a_seek_outside_a_party_or_while_hosting_is_unchanged() {
    let (tx, rx) = channel();
    let mut app = App::new(tx, UserConfig::new(), Some(SystemTime::now()));
    app.current_playback_context = Some(track_context());
    app.apply(Action::SeekTo(60_000));
    assert_eq!(events(&rx), ["seek 60000"]);

    let (mut host, rx) = app_in_party(PartyRole::Host, ControlMode::SharedControl);
    host.current_playback_context = Some(track_context());
    host.apply(Action::SeekTo(60_000));
    assert_eq!(events(&rx), ["seek 60000"]);
  }

  #[test]
  fn a_hosts_seek_is_published_once_the_seeking_pauses() {
    let (mut host, _rx) = app_in_party(PartyRole::Host, ControlMode::SharedControl);
    host.current_playback_context = Some(track_context());

    host.apply(Action::SeekTo(60_000));
    host.apply(Action::SeekTo(70_000));
    assert!(!host.party_seek_sync_due(), "a drag does not send per step");

    let old = Instant::now() - Duration::from_secs(2);
    host.party_seek.host_note = Some((old, Instant::now() - Duration::from_millis(300)));
    assert!(host.party_seek_sync_due());
    assert!(!host.party_seek_sync_due(), "once per burst");

    assert!(seek_sync_due(
      Duration::from_millis(1200),
      Duration::from_millis(10)
    ));
    assert!(!seek_sync_due(
      Duration::from_millis(400),
      Duration::from_millis(10)
    ));
  }

  #[test]
  fn the_hosts_answer_to_a_guest_seek_records_the_target() {
    let (mut host, rx) = app_in_party(PartyRole::Host, ControlMode::SharedControl);
    host.current_playback_context = Some(track_context());
    host.song_progress_ms = 10_000;

    host.party_host_seek(60_000);

    assert_eq!(host.song_progress_ms, 60_000);
    assert!(host.last_api_seek.is_some());
    assert_eq!(events(&rx), ["seek 60000"]);

    host.party_host_seek(180_000);
    assert_eq!(events(&rx), ["next"]);
  }

  #[test]
  fn a_guest_is_not_sent_back_by_a_state_that_predates_its_own_seek() {
    let (mut app, _rx) = guest_at(10_000, ControlMode::SharedControl);
    app.apply(Action::SeekTo(120_000));

    // Host states from before the seek: the host is still at 12 s.
    assert_eq!(app.party_follow_seek(12_000, 120_000, true), None);
    assert_eq!(app.party_follow_seek(14_000, 120_000, true), None);
    // A state that agrees releases the hold; a later jump is followed again.
    assert_eq!(app.party_follow_seek(121_000, 121_000, true), None);
    assert_eq!(app.party_follow_seek(30_000, 124_000, true), Some(30_000));
  }

  /// Seconds after `t0`.
  fn at(t0: Instant, secs: f64) -> Instant {
    t0 + Duration::from_secs_f64(secs)
  }

  #[test]
  fn a_guest_corrects_a_host_seek_once_even_when_its_player_reports_late() {
    let t0 = Instant::now();
    let mut state = PartyFollowState::default();
    // Host plays on at 30 s, jumps to 120 s at t=1. The guest's player never reports the new
    // place in this run (the worst case), the host states come every 2 s.
    let guest = 31_000;
    let mut seeks = Vec::new();
    for (t, host) in [
      (0.0, 30_000u64),
      (1.2, 120_200),
      (3.2, 122_200),
      (5.2, 124_200),
    ] {
      if let Some(p) = follow_seek(&mut state, at(t0, t), host, guest, true) {
        seeks.push((t, p));
      }
    }
    assert_eq!(seeks, vec![(1.2, 120_200)], "one seek while it settles");

    // Past the window and still not there: tried again, once.
    let retry = follow_seek(&mut state, at(t0, 6.4), 125_400, guest, true);
    assert_eq!(retry, Some(125_400));
    assert_eq!(
      follow_seek(&mut state, at(t0, 8.4), 127_400, guest, true),
      None
    );
  }

  #[test]
  fn an_old_player_report_after_the_correction_does_not_restart_it() {
    let t0 = Instant::now();
    let mut state = PartyFollowState::default();
    assert_eq!(
      follow_seek(&mut state, t0, 120_000, 30_000, true),
      Some(120_000)
    );
    // The player then reports 31 s (an anchor from before the seek) while the host is at 122 s.
    assert_eq!(
      follow_seek(&mut state, at(t0, 2.0), 122_000, 31_000, true),
      None
    );
  }

  #[test]
  fn a_second_jump_of_the_host_is_followed_at_once() {
    let t0 = Instant::now();
    let mut state = PartyFollowState::default();
    follow_seek(&mut state, t0, 120_000, 30_000, true);
    // 1 s later the host jumped again, to 20 s.
    assert_eq!(
      follow_seek(&mut state, at(t0, 1.0), 20_000, 121_000, true),
      Some(20_000)
    );
  }

  #[test]
  fn a_paused_host_seek_is_followed_to_the_same_place() {
    let t0 = Instant::now();
    let mut state = PartyFollowState::default();
    assert_eq!(
      follow_seek(&mut state, t0, 90_000, 10_000, false),
      Some(90_000)
    );
    // Paused: the expected place does not run on, so 4 s later it is still the same place.
    assert_eq!(
      follow_seek(&mut state, at(t0, 4.0), 90_000, 10_000, false),
      None
    );
  }

  #[test]
  fn the_clock_skew_of_a_guest_is_not_taken_for_transit() {
    let mut state = PartyFollowState::default();
    // The guest's clock is 10 s ahead; the states take 40 to 90 ms.
    assert_eq!(state.transit_ms(110_040, 100_000), 0);
    assert_eq!(state.transit_ms(112_090, 102_000), 50);
    assert_eq!(state.transit_ms(114_030, 104_000), 0);
    // The cap stays.
    assert_eq!(state.transit_ms(130_000, 104_000), 5_000);
  }

  // ---- following a track ----

  fn started(f: TrackFollow) -> bool {
    f.start
  }

  #[test]
  fn a_late_poll_past_the_window_gives_no_second_start() {
    let t0 = Instant::now();
    let mut state = PartyFollowState::default();
    // The guest played "old"; the host plays "new". The start goes out once; the player
    // reports "new" only at 9 s (a late poll).
    assert!(started(follow_track(
      &mut state,
      t0,
      "new",
      Some("old".into())
    )));
    for t in [2.0, 4.0, 6.0, 8.0] {
      let f = follow_track(&mut state, at(t0, t), "new", Some("old".into()));
      assert!(!f.start || t >= 6.0, "no repeat inside the window");
      if f.start {
        // The window ran out and the player still plays the old song: a real retry.
        assert_eq!(t, 6.0);
      }
    }
    // Once it reports the new song nothing starts again.
    for t in (10..60).step_by(2) {
      let f = follow_track(&mut state, at(t0, f64::from(t)), "new", Some("new".into()));
      assert_eq!(
        f,
        TrackFollow {
          on_track: true,
          start: false
        }
      );
    }
  }

  #[test]
  fn a_relinked_uri_never_restarts_the_song() {
    let t0 = Instant::now();
    let mut state = PartyFollowState::default();
    assert!(started(follow_track(
      &mut state,
      t0,
      "host",
      Some("old".into())
    )));
    // The player plays the song under another uri for a minute of states.
    for t in (2..62).step_by(2) {
      let f = follow_track(
        &mut state,
        at(t0, f64::from(t)),
        "host",
        Some("relinked".into()),
      );
      assert_eq!(
        f,
        TrackFollow {
          on_track: true,
          start: false
        },
        "t={t}"
      );
    }
  }

  #[test]
  fn a_start_that_did_not_take_is_retried_after_the_window_and_then_given_up() {
    let t0 = Instant::now();
    let mut state = PartyFollowState::default();
    let mut starts = 0;
    for t in (0..40).step_by(2) {
      if follow_track(&mut state, at(t0, f64::from(t)), "host", Some("old".into())).start {
        starts += 1;
      }
    }
    assert_eq!(starts, SYNC_START_ATTEMPTS as usize);
    // Nothing playing at all counts as not taken too; a new host song starts at once.
    assert!(started(follow_track(
      &mut state,
      at(t0, 41.0),
      "next",
      None
    )));
  }
}
