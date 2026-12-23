use super::*;
use rspotify::model::enums::RepeatState;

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
    self.party_unpark();
    self.party_session = session;
    self.party_seek = PartyFollowState::default();
    self.display_revisions.bump(DisplayDomain::Party);
    // The Queue tab and the mode buttons were the host's.
    self.display_revisions.bump(DisplayDomain::Queue);
    self.display_revisions.bump(DisplayDomain::Playback);
  }

  /// The app quits inside a party: a guest gives its player its own queue, shuffle and repeat
  /// back and takes the song the party pushed into Spotify's queue out, as leaving does. `true`
  /// when that sent something to the player, so the quit gives the pump a moment for it.
  pub(crate) fn party_leave_on_quit(&mut self) -> bool {
    if self.party_session.is_none() {
      return false;
    }
    let parked = self.party_seek.parked.is_some();
    log::info!("[party] the app quits inside a party");
    self.set_party_status(PartyStatus::Disconnected);
    self.set_party_session(None);
    // The tick that sends the restored queue does not run any more.
    self.flush_user_queue();
    parked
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

  /// Whether this guest follows the host now. A host of this version or newer is always followed
  /// (joining is a wish to hear the room, so a song file that plays here gives way), an older one
  /// only while Spotify plays here, as before. Music.app stays its own player.
  pub(crate) fn party_follows_host(&self) -> bool {
    self
      .party_session()
      .is_some_and(|session| session.role == PartyRole::Guest)
      && if self.party_seek.host_v > 0 {
        !self.apple_music_owns_playback()
      } else {
        !self.party_yields_to_local_playback()
      }
  }

  /// What plays here, from the most exact source: Soloist's own push, then librespot, then the
  /// poll, which can name the previous song for seconds.
  pub(crate) fn party_now(&self) -> PartyNow {
    // The bench has no decoded player: a song file it plays is reported here.
    #[cfg(test)]
    if let Some(now) = &self.party_seek.file_for_test {
      return now.clone();
    }
    let canonical = |uri: String| {
      if uri.starts_with("file:") {
        return Some(uri);
      }
      crate::infra::network::ids::playable_id(&uri).map(|id| id.uri())
    };
    let snapshot = crate::infra::media_metadata::current_playback_snapshot(self);
    let reported = self.soloist_reported_uri().and_then(canonical);
    let shown = snapshot
      .as_ref()
      .and_then(|snapshot| snapshot.item_uri.clone())
      .and_then(canonical);
    // The title, the length and the snapshot's clock belong to the song the snapshot names.
    let dressed = reported.is_none() || reported == shown;
    let settling_seek = self
      .last_api_seek
      .is_some_and(|at| at.elapsed().as_millis() < SEEK_POSITION_IGNORE_MS);
    let position_ms = match (&reported, self.soloist_position_ms()) {
      (Some(_), Some(position_ms)) if !settling_seek => position_ms,
      _ if dressed => snapshot.as_ref().map_or(0, |s| s.progress_ms as u64),
      _ => 0,
    };
    let metadata = snapshot
      .as_ref()
      .filter(|_| dressed)
      .map(|snapshot| &snapshot.metadata);
    PartyNow {
      title: metadata.map(|m| m.title.clone()).filter(|t| !t.is_empty()),
      duration_ms: metadata
        .map(|m| u64::from(m.duration_ms))
        .filter(|d| *d > 0),
      position_ms,
      is_playing: snapshot.as_ref().is_some_and(|s| s.is_playing),
      uri: reported.or(shown),
    }
  }

  /// The state a host publishes. A host that plays nothing a guest can follow says so with an
  /// [`NO_SONG`]: it keeps the room open (the relay closes a silent one after 5 minutes) and the
  /// guests know it is still there.
  pub(crate) fn party_host_state(&self) -> crate::infra::network::sync::SyncMessage {
    use crate::infra::network::sync::{now_ms, PartyInfo, SyncMessage, NO_SONG};
    // A song file is shared by its tags; any other player of ours (Apple Music, a radio, a
    // stream) has nothing a guest can follow.
    let now = (!self.party_host_cannot_share())
      .then(|| self.party_now())
      .map(|mut now| {
        now.uri = now.uri.and_then(|uri| {
          if uri.starts_with("file:") {
            self.party_playing_entry(&uri)
          } else {
            (!self.party_yields_to_local_playback()).then_some(uri)
          }
        });
        now
      })
      .filter(|now| now.uri.is_some())
      .unwrap_or_default();
    let mut info = PartyInfo {
      v: PARTY_VERSION,
      title: now.title.map(|title| clean_text(&title)),
      dur: now.duration_ms,
      ..PartyInfo::default()
    };
    if let Some(uri) = &now.uri {
      self.party_share(&mut info, uri);
    } else {
      // An idle host is still somebody: its name and picture go along.
      self.party_share_profile(&mut info);
    }
    SyncMessage::SyncState {
      track_uri: now.uri.unwrap_or_else(|| NO_SONG.to_string()),
      position_ms: now.position_ms,
      is_playing: now.is_playing,
      timestamp: now_ms(),
      party: Some(Box::new(info)),
      received: None,
    }
  }

  /// A guest's name, kept to join again with after a broken connection.
  pub(crate) fn party_set_me(&mut self, name: &str) {
    self.party_seek.me = Some(name.to_string());
  }

  pub(crate) fn party_me(&self) -> Option<&str> {
    self.party_seek.me.as_deref()
  }

  /// The next try to join again, counted from 1; `None` when the tries are used up (or there
  /// is no session to join again).
  pub(crate) fn party_next_rejoin(&mut self) -> Option<u8> {
    let can = self
      .party_session()
      .is_some_and(|session| session.role == PartyRole::Guest)
      && self.party_seek.me.is_some()
      && usize::from(self.party_seek.rejoins) < REJOIN_WAITS.len();
    can.then(|| {
      self.party_seek.rejoins += 1;
      self.party_seek.rejoins
    })
  }

  /// A guest is joining again after a broken connection (until the relay lets it in).
  pub(crate) fn party_rejoining(&self) -> bool {
    self.party_seek.rejoins > 0
  }

  pub(crate) fn party_rejoined(&mut self) {
    self.party_seek.rejoins = 0;
  }

  /// The host's list of guests: every guest sees them all (itself once left out).
  pub(crate) fn party_take_members(&mut self, members: &[String]) {
    let mut members: Vec<String> = members
      .iter()
      .take(MAX_MEMBERS)
      .map(|name| clean_text(name))
      .filter(|name| !name.is_empty())
      .collect();
    if let Some(me) = &self.party_seek.me {
      if let Some(at) = members.iter().position(|name| name == me) {
        members.remove(at);
      }
    }
    if self.party_session().is_some_and(|s| s.guests != members) {
      if let Some(session) = self.party_session_mut() {
        session.guests = members;
      }
    }
  }

  /// The host plays nothing a guest can follow: a guest that still plays the room's song pauses
  /// once it has been so for a moment. Why: the host stopped or went to a radio; the guest would
  /// else play on alone.
  pub(crate) fn party_host_idle(&mut self) {
    let since = *self.party_seek.idle_since.get_or_insert_with(Instant::now);
    if since.elapsed() < HOST_IDLE && self.party_seek.on.is_some() {
      return;
    }
    self.party_seek.last_host = None;
    if self.party_seek.on.take().is_some()
      && crate::core::plugin_api::playback_state(self).is_some_and(|p| p.is_playing)
    {
      log::info!("[party] the host plays nothing: the guest pauses");
      self.dispatch(IoEvent::PausePlayback);
    }
  }

  pub(crate) fn party_host_plays(&mut self) {
    self.party_seek.idle_since = None;
  }

  /// Whether the host plays something no guest can follow (Apple Music, a parked backend).
  pub(crate) fn party_host_cannot_share(&self) -> bool {
    self.apple_music_owns_playback() || self.native_parked_here()
  }

  /// A host state arrived: whether the host speaks the `party` object.
  pub(crate) fn party_note_host_version(&mut self, version: u8) {
    self.party_seek.host_v = version;
  }

  /// Puts the guest's own queue, shuffle and repeat aside while it follows the host. Why: a
  /// queue that stays armed starts its own songs at the host's song changes, and the guest's
  /// shuffle would mix the host's list. [`Self::party_unpark`] brings them back on every way out
  /// of the party; what is saved to disk meanwhile is the parked state, never the party's.
  pub(crate) fn party_park(&mut self) {
    if self.party_seek.parked.is_some() {
      return;
    }
    let context = self.current_playback_context.as_ref();
    let repeat = context.map_or(RepeatState::Off, |context| context.repeat_state);
    let shuffle = context.map_or(self.runtime_state.shuffle_enabled, |c| c.shuffle_state);
    let parked = Parked {
      queue: std::mem::take(&mut self.native_queue),
      shuffle,
      repeat,
      decoded_shuffle: std::mem::take(&mut self.decoded_shuffle),
      decoded_repeat: std::mem::replace(&mut self.decoded_repeat, RepeatMode::Off),
    };
    log::debug!(
      "[party] guest parks its own queue ({} songs), shuffle={shuffle} repeat={repeat:?}",
      parked.queue.len()
    );
    self.party_seek.parked = Some(parked);
    self.cancel_context_switch();
    // A list of its own that the window keeps in order would correct the host's.
    self.sorted_end("a party guest follows its host");
    self.mixed_end_for_party();
    if !self.queue_pushed.is_empty() {
      self.queue_pushed.clear();
      if self.queue_delegating() {
        self.dispatch(IoEvent::SetUserQueue(Vec::new()));
      }
    }
    if shuffle {
      self.dispatch(IoEvent::Shuffle(false));
    }
    if repeat != RepeatState::Off {
      self.dispatch(IoEvent::Repeat(RepeatState::Off));
    }
    self
      .plugin_data_generations
      .bump(crate::core::app::PluginDataKind::Queue);
  }

  /// Gives a guest its own queue, shuffle and repeat back. The playing song plays on.
  fn party_unpark(&mut self) {
    let delegating = self.queue_delegating();
    let Some(parked) = self.party_seek.parked.take() else {
      return;
    };
    log::debug!(
      "[party] guest gets its own queue back ({} songs)",
      parked.queue.len()
    );
    let (pushed, repeats_one) = self.party_leftovers();
    // What the party left in Spotify's queue is taken out by the push below.
    self.queue_pushed.extend(pushed);
    if repeats_one && parked.repeat == RepeatState::Off {
      self.dispatch(IoEvent::Repeat(RepeatState::Off));
    }
    let added = std::mem::replace(&mut self.native_queue, parked.queue);
    self.native_queue.extend(added);
    self.decoded_shuffle = parked.decoded_shuffle;
    self.decoded_repeat = parked.decoded_repeat;
    self.runtime_state.shuffle_enabled = parked.shuffle;
    if parked.shuffle {
      self.dispatch(IoEvent::Shuffle(true));
    }
    if parked.repeat != RepeatState::Off {
      self.dispatch(IoEvent::Repeat(parked.repeat));
    }
    self.note_user_queue_edit();
    if delegating && !self.queue_delegating() {
      // Only the party gave the app a say on this device (a phone): the push would wait for ever.
      self.queue_take_back();
    }
    self
      .plugin_data_generations
      .bump(crate::core::app::PluginDataKind::Queue);
  }

  /// The guest's own queue while the party has it put aside: what is saved to disk.
  pub(crate) fn party_parked_queue(&self) -> Option<&[TrackInfo]> {
    self
      .party_seek
      .parked
      .as_ref()
      .map(|parked| parked.queue.as_slice())
  }

  /// Starts the host's song here at the host's place: `uris[0]` at `position_ms`, paused when the
  /// host is, with shuffle and repeat off. `start_playback` picks the place up with
  /// [`Self::party_start_for`], so nothing starts at 0 first and jumps.
  pub(crate) fn party_start(&mut self, uris: Vec<String>, position_ms: u64, playing: bool) {
    self.party_seek.begin = Some(PartyStart {
      uris: uris.clone(),
      position_ms,
      playing,
      at: Instant::now(),
    });
    self.start_playback_uris(uris, None);
  }

  /// Where and how the list `uris` starts when it is the one [`Self::party_start`] asked for:
  /// the place moved on by the time the start waited, and whether it starts paused.
  pub(crate) fn party_start_for(&self, uris: &[String]) -> Option<PartyStartAt> {
    let begin = self
      .party_seek
      .begin
      .as_ref()
      .filter(|begin| begin.uris == uris && begin.at.elapsed() < START_PLACE_VALID)?;
    let waited = if begin.playing {
      begin.at.elapsed().as_millis() as u64
    } else {
      0
    };
    Some(PartyStartAt {
      position_ms: u32::try_from(begin.position_ms.saturating_add(waited)).unwrap_or(0),
      paused: !begin.playing,
    })
  }

  /// A guest picked `uri`: the host starts it, inside the list the guest picked it from when the
  /// pick carries one, so what plays next is the guest's list for everyone. The same pick again
  /// while it starts (a double click, two guests on one song) is the same start and not a second
  /// one at 0.
  pub(crate) fn party_host_pick(
    &mut self,
    uri: &str,
    info: &crate::infra::network::sync::PartyInfo,
    by: Option<String>,
  ) {
    use crate::core::party_plan::{is_spotify, read_uri, LIST_MAX};
    let Some(uri) = read_uri(uri) else {
      return;
    };
    if let Some((last, at)) = &self.party_seek.picked {
      if *last == uri && at.elapsed() < SAME_PICK {
        log::info!("[party] host ignores a repeated pick of {uri}");
        return;
      }
    }
    // A guest's song file: the host plays its own copy, or skips it for the room.
    if crate::core::local_entry::is_local_uri(&uri) {
      match self.party_file_of(&uri) {
        // Play now on a row of the host's own list: it plays from there.
        Some(file) if info.list.is_empty() && self.party_jump_to(&file) => {
          self.party_seek.picked = Some((uri.clone(), Instant::now()));
        }
        Some(file) => {
          log::info!("[party] host plays its copy of a guest's song file");
          self.party_seek.picked = Some((uri.clone(), Instant::now()));
          self.start_playback_uris(vec![file], Some(0));
          self.party_set_provider(info.name.clone(), by, &[], None);
        }
        None => {
          self.party_host_lacks(&uri);
          let rest: Vec<String> = info
            .list
            .iter()
            .skip(info.at.map_or(info.list.len(), |at| at.saturating_add(1)))
            .filter_map(|song| read_uri(song))
            .collect();
          if let Some(next) = rest.iter().find(|song| is_spotify(song)).cloned() {
            let skipped = crate::infra::network::sync::PartyInfo {
              list: rest,
              at: None,
              ..info.clone()
            };
            self.party_host_pick(&next, &skipped, by);
          }
        }
      }
      return;
    }
    if !is_spotify(&uri) {
      return;
    }
    log::info!(
      "[party] host starts a guest's pick {uri}, list of {}, context={}",
      info.list.len(),
      info.context.is_some()
    );
    self.party_seek.picked = Some((uri.clone(), Instant::now()));
    let public_context = info.context.clone().filter(|context| {
      ["album", "artist", "show"].iter().any(|kind| {
        context
          .strip_prefix(&format!("spotify:{kind}:"))
          .is_some_and(|id| id.len() == 22 && id.chars().all(|c| c.is_ascii_alphanumeric()))
      })
    });
    if let Some(context) = public_context {
      if info.at.is_some() {
        self.start_playback_track_in_context(context.clone(), uri);
      } else {
        self.start_playback_context(context.clone(), None);
      }
      self.party_set_provider(info.name.clone(), by, &[], Some(context));
      return;
    }
    // A song of the list that plays (a row of the Queue tab, or a search hit that is next
    // anyway): the host jumps there and the list stays.
    if info.list.is_empty() && self.party_jump_to(&uri) {
      return;
    }
    let mut at = None;
    let mut list = Vec::new();
    for (place, song) in info.list.iter().take(LIST_MAX).enumerate() {
      let Some(song) = read_uri(song).filter(|song| is_spotify(song)) else {
        continue;
      };
      if song == uri && (at.is_none() || info.at == Some(place)) {
        at = Some(list.len());
      }
      list.push(song);
    }
    let Some(at) = at else {
      self.start_playback_uris(vec![uri.clone()], None);
      self.party_set_provider(info.name.clone(), by, &[uri], None);
      return;
    };
    // The list is kept in its order by the sorted session, as one the host's window starts. Why:
    // Soloist resolves a list with no context as the one song that names it
    // (`infra/spotify/player.rs:play_command`), so left to the player the room would stop, or go
    // on with songs of Spotify's own, after the pick.
    let tracks: Vec<TrackInfo> = list
      .iter()
      .map(|uri| {
        self
          .recent_played_track(uri)
          .or_else(|| self.loaded_track(uri))
          .unwrap_or_else(|| super::party_list::unnamed_track(uri))
      })
      .collect();
    let unnamed: Vec<String> = tracks[at..]
      .iter()
      .chain(&tracks[..at])
      .filter(|track| track.id.is_none())
      .filter_map(|track| {
        let id = track.uri.as_deref()?.strip_prefix("spotify:track:")?;
        Some(id.to_string())
      })
      .collect();
    self.sorted_play(super::SortedStart {
      context: None,
      tracks,
      offset: at,
      sort: None,
      controlled: false,
    });
    // The Queue tab's rows show by name once they are read (50 a request).
    for ids in unnamed.chunks(50) {
      self.dispatch_without_spinner(IoEvent::GetPartyTracks(ids.to_vec()));
    }
    self.party_set_provider(info.name.clone(), by, &list, None);
  }

  /// Whether a guest's pick is still starting here: until it settled, a track change is the
  /// pick's own (the poll can go back to the old song and forth again), so the own queue's
  /// boundary check must not answer it with a start of its own.
  pub(super) fn party_pick_settles(&self) -> bool {
    self
      .party_seek
      .picked
      .as_ref()
      .is_some_and(|(_, at)| at.elapsed() < PICK_SETTLE)
  }

  /// Every start, skip and seek a player gets while a party runs, with the time since the last
  /// guest's pick: what tells whether a song that began again was asked to.
  pub(super) fn party_log_start(&self, event: &IoEvent) {
    let Some(session) = self.party_session() else {
      return;
    };
    let what = match event {
      IoEvent::StartPlayback(None, None, _) => "resume".to_string(),
      IoEvent::StartPlayback(context, uris, offset) => format!(
        "start context={} songs={} offset={offset:?}",
        context.is_some(),
        uris.as_ref().map_or(0, Vec::len)
      ),
      IoEvent::Seek(position_ms) => format!("seek {position_ms}"),
      IoEvent::NextTrack => "next".to_string(),
      IoEvent::PreviousTrack | IoEvent::ForcePreviousTrack => "previous".to_string(),
      IoEvent::PlayQueueEntry(..) => "queue entry".to_string(),
      IoEvent::ResumeSpotifyContext(..) => "context resume".to_string(),
      _ => return,
    };
    log::info!(
      "[party] {:?} player gets {what}, {:?} ms after a guest's pick",
      session.role,
      self
        .party_seek
        .picked
        .as_ref()
        .map(|(_, at)| at.elapsed().as_millis())
    );
  }

  /// One step of a guest towards the host's song `host`: its song, its place, playing or paused.
  pub(crate) fn party_follow_host(&mut self, host: &PartyNow) {
    let Some(track_uri) = host.uri.clone() else {
      return;
    };
    let is_playing = host.is_playing;
    self.party_seek.last_host = Some((host.clone(), Instant::now()));
    let guest = self.party_now();
    if self.party_holds_its_pause(guest.is_playing) {
      log::debug!("[party] guest stays paused: it pressed pause itself");
      return;
    }
    if self.party_rolls_on(host, &guest) {
      log::debug!("[party] guest rolls into {track_uri} by itself");
      return;
    }
    let follow = self.party_follow_track(host, &guest);
    log::debug!(
      "[party] guest sync: host={track_uri} at {} playing={is_playing}, here={:?} at {} playing={}, {follow:?}",
      host.position_ms,
      guest.uri,
      guest.position_ms,
      guest.is_playing
    );
    if follow.hold {
      return;
    }
    if follow.start {
      self.party_forget_seeks();
      let list = self.party_list_to_load(&track_uri);
      self.party_start(list, host.position_ms, is_playing);
    }
    if follow.on_track {
      self.party_keep_next(&track_uri);
    }

    // Play/pause sync
    // After a track switch, explicitly apply host pause state since starting playback may
    // begin playing even when host is paused.
    if (!follow.on_track && !is_playing) || (follow.on_track && guest.is_playing != is_playing) {
      if is_playing {
        self.dispatch(IoEvent::StartPlayback(None, None, None));
      } else {
        self.dispatch(IoEvent::PausePlayback);
      }
    }

    // Position drift correction (>3s triggers one seek, then the guest waits for it to settle)
    if follow.on_track {
      let place = match host.duration_ms.filter(|_| self.party_host_repeats_one()) {
        Some(length) => crate::core::party_plan::place_in_loop(
          host.position_ms,
          guest.position_ms,
          length,
          DRIFT_LIMIT_MS,
        ),
        None => Some(host.position_ms),
      };
      if let Some(position_ms) =
        place.and_then(|place| self.party_follow_seek(place, guest.position_ms, is_playing))
      {
        log::debug!("[party] guest follows the host to {position_ms} ms");
        self.party_seek_player(position_ms);
      }
    }
  }

  /// Whether this guest pressed pause itself and has not pressed play since. A player that plays
  /// all the same (started from a phone) ends it.
  fn party_holds_its_pause(&mut self, playing: bool) -> bool {
    let Some(at) = self.party_seek.paused_here else {
      return false;
    };
    if playing && at.elapsed() >= PAUSE_TAKES {
      self.party_seek.paused_here = None;
    }
    self.party_seek.paused_here.is_some()
  }

  /// A following guest's own play or pause key. In Host controls a pause is its own and holds,
  /// over the host's song changes too, until it presses play: then it goes on where the host is
  /// (`true`: that play is done here). `false` leaves the key to whoever asked.
  fn party_own_play_key(&mut self, play: bool) -> bool {
    if !self.party_guest_follows() {
      return false;
    }
    if !play {
      let host_controls = self
        .party_session()
        .is_some_and(|session| session.control_mode == ControlMode::HostOnly);
      if host_controls
        && crate::core::plugin_api::playback_state(self).is_some_and(|p| p.is_playing)
      {
        self.party_seek.paused_here = Some(Instant::now());
        self.set_status_message(
          "Paused here. Play goes on where the host is.".to_string(),
          4,
        );
      }
      return false;
    }
    if self.party_seek.paused_here.take().is_none() {
      return false;
    }
    let host = self.party_seek.last_host.clone().map(|(mut host, at)| {
      if host.is_playing {
        host.position_ms = host
          .position_ms
          .saturating_add(at.elapsed().as_millis() as u64);
      }
      host
    });
    match host {
      // Its song is over by now: the host's next state says what plays.
      Some(host) if host.duration_ms.is_some_and(|d| host.position_ms >= d) => {}
      Some(host) if host.is_playing => self.party_follow_host(&host),
      _ => self.set_status_message("The host is not playing right now".to_string(), 4),
    }
    true
  }

  /// A guest heard the host. No revision bump: nothing shows it.
  pub(crate) fn note_host_state(&mut self) {
    if let Some(session) = self.party_session.as_mut() {
      session.host_state_at = Some(Instant::now());
    }
  }

  /// A shared-control guest sends its transport to the host instead of playing it,
  /// while the host publishes playback the party follows.
  pub(crate) fn relay_party_transport(&mut self, action: PlaybackAction) -> bool {
    if matches!(action, PlaybackAction::Play | PlaybackAction::Pause)
      && self.party_own_play_key(action == PlaybackAction::Play)
    {
      return true;
    }
    // A guest in Host controls skips nothing: its player would only be put back.
    if matches!(
      action,
      PlaybackAction::NextTrack | PlaybackAction::PrevTrack | PlaybackAction::ForcePrevTrack
    ) && self.refuse_host_controls_guest()
    {
      return true;
    }
    let relays = self.party_relays();
    if relays {
      self.dispatch(IoEvent::PartyPlaybackCommand(action));
    }
    relays
  }

  /// Whether what this member does goes to the host instead of its own player.
  pub(crate) fn party_relays(&self) -> bool {
    self.party_session().is_some_and(|session| {
      session.role == PartyRole::Guest
        && session.control_mode == ControlMode::SharedControl
        // A host of this version says when it plays nothing and the relay says when it leaves, so
        // a late state (a slow pump) does not turn the guest's keys local.
        && (self.party_seek.host_v > 0
          || session
            .host_state_at
            .is_some_and(|at| at.elapsed() < HOST_STATE_FRESH))
    }) && self.party_follows_host()
  }

  /// A guest in Host controls: says so and returns `true`, so the caller does nothing. `false`
  /// for everyone else, and while the party yields to local playback.
  pub(crate) fn refuse_host_controls_guest(&mut self) -> bool {
    let host_only_guest = self.party_session().is_some_and(|session| {
      session.role == PartyRole::Guest && session.control_mode == ControlMode::HostOnly
    }) && self.party_follows_host();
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
    // A relayed seek past the end is the host's next song, not this player's own.
    self.party_swallows_seek(position_ms)
  }

  /// [`Self::note_party_seek`] for a seek about to be executed locally; `true` when the host
  /// takes it over entirely: a relayed seek past the end is the host's next track, and a guest
  /// that also skipped its own player would skip a queue the host does not play.
  pub(crate) fn party_swallows_seek(&mut self, position_ms: u32) -> bool {
    self.note_party_seek(position_ms)
      && self
        .playing_duration_ms()
        .map(u64::from)
        .or_else(|| {
          self
            .active_decoded_source()
            .then(|| self.party_now().duration_ms)
            .flatten()
        })
        .is_some_and(|duration| u64::from(position_ms) >= duration)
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

  /// What a guest does about the host's song ([`follow_track`]); `current` is what plays here.
  pub(crate) fn party_follow_track(&mut self, host: &PartyNow, current: &PartyNow) -> TrackFollow {
    follow_track(&mut self.party_seek, Instant::now(), host, current)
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
/// How many host states the clock skew is taken from (about a minute of states).
const CLOCK_WINDOW: usize = 30;
/// A timestamp further than this from the own clock is ignored.
const CLOCK_TRUST_MS: u64 = 24 * 60 * 60 * 1000;

/// The `party` object this version sends.
pub(crate) const PARTY_VERSION: u8 = 2;
/// The most characters of a title or a name that go out or are taken in.
const MAX_TEXT: usize = 100;
/// A place given to a start is too old to use after this long (a start parked for a player).
const START_PLACE_VALID: Duration = Duration::from_secs(30);

/// The waits (s) before each try of a guest to join again after its connection broke, over a
/// minute together. Why: three tries within 12 s were used up before a Wi-Fi was back. Not more
/// of them: the relay lets one address join ten times an hour.
const REJOIN_WAITS: [u64; 5] = [2, 5, 10, 20, 30];

/// The wait before the n-th try, counted from 1.
pub(crate) fn rejoin_wait(tries: u8) -> Duration {
  let at = usize::from(tries.saturating_sub(1)).min(REJOIN_WAITS.len() - 1);
  if cfg!(test) {
    Duration::from_millis(REJOIN_WAITS[at] * 10)
  } else {
    Duration::from_secs(REJOIN_WAITS[at])
  }
}

/// A player still reports playing for this long after a pause was pressed.
const PAUSE_TAKES: Duration = Duration::from_secs(5);
/// The most members a state names (the relay lets 8 in).
pub(super) const MAX_MEMBERS: usize = 8;
/// How long the host may play nothing before a guest pauses.
#[cfg(not(test))]
const HOST_IDLE: Duration = Duration::from_secs(3);
#[cfg(test)]
const HOST_IDLE: Duration = Duration::from_millis(30);

/// What a member reads when its connection to the party could not be got back.
pub(crate) fn party_lost_text(host: bool) -> String {
  if host {
    "The connection to the party was lost. Start a new party to go on.".to_string()
  } else {
    "The party could not be reached again. Your own queue is back.".to_string()
  }
}

/// The same pick inside this time is the same start.
const SAME_PICK: Duration = Duration::from_secs(2);
/// How long a guest's pick takes to settle at the host, see [`App::party_pick_settles`].
const PICK_SETTLE: Duration = Duration::from_secs(12);

/// Text from or for other people: no control characters, at most [`MAX_TEXT`] characters.
pub(crate) fn clean_text(text: &str) -> String {
  text
    .chars()
    .filter(|c| !c.is_control())
    .take(MAX_TEXT)
    .collect::<String>()
    .trim()
    .to_string()
}

/// A playing song as the party compares it: the host's, or what plays here.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PartyNow {
  pub uri: Option<String>,
  pub title: Option<String>,
  pub duration_ms: Option<u64>,
  pub position_ms: u64,
  pub is_playing: bool,
}

/// How a party start begins, see [`App::party_start_for`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PartyStartAt {
  pub position_ms: u32,
  pub paused: bool,
}

struct PartyStart {
  uris: Vec<String>,
  position_ms: u64,
  playing: bool,
  at: Instant,
}

/// A guest's own queue and modes, put aside while it follows the host.
struct Parked {
  queue: Vec<TrackInfo>,
  shuffle: bool,
  repeat: RepeatState,
  decoded_shuffle: bool,
  decoded_repeat: RepeatMode,
}

/// What a party remembers about seeks. Why it exists: the host's state arrives every 2 s and
/// repeats while a seek settles, and the player reports the new place late, so a guest that
/// judged each state alone would seek again and again, or be pulled back by a state that was
/// sent before its own seek.
#[derive(Default)]
pub(crate) struct PartyFollowState {
  /// The names and pictures members share.
  pub(super) profiles: super::party_profile::Profiles,
  /// What is shared about the list that plays.
  pub(super) list: super::party_list::ListState,
  /// A host's memory of guests' requests.
  pub(super) commands: super::party_commands::CommandState,
  /// The drift correction a guest issued: the host's place it sought to, and when.
  follow: Option<(u64, Instant)>,
  /// The seek a shared-control guest sent to the host, and when; host states older than it
  /// are ignored until one agrees with it.
  own: Option<(u64, Instant)>,
  /// A host's seek steps not yet published: the first and the latest.
  host_note: Option<(Instant, Instant)>,
  /// The start a guest issued for the host's track ([`follow_track`]).
  start: Option<FollowStart>,
  /// The host song this guest's player was last seen on, and since when it left it while the
  /// host stayed.
  on: Option<String>,
  left_at: Option<Instant>,
  /// The place the next start begins at ([`App::party_start`]).
  begin: Option<PartyStart>,
  /// The guest's own queue and modes while it follows.
  parked: Option<Parked>,
  /// The last guest's pick this host started, and when.
  pub(super) picked: Option<(String, Instant)>,
  /// The version of the `party` object in the host's last state; 0 for an older host.
  pub(super) host_v: u8,
  /// The host's song file this guest has no copy of (said once).
  pub(super) lacked: Option<String>,
  /// The host's note this guest said last.
  pub(super) heard_note: Option<String>,
  /// A guest's own name in the party (to join again with), and how often it tried in a row.
  me: Option<String>,
  rejoins: u8,
  /// When this guest pressed pause itself ([`App::party_own_play_key`]).
  paused_here: Option<Instant>,
  /// The host's song as this guest was last to follow it, and when.
  pub(super) last_host: Option<(PartyNow, Instant)>,
  /// Since when the host has played nothing.
  idle_since: Option<Instant>,
  /// The latest `now - sent` values (at most [`CLOCK_WINDOW`]); their smallest is the clock skew
  /// plus the least latency. A window, not an all-time minimum: one early wrong timestamp or a
  /// clock step ages out instead of making every later state look old.
  clock_seen: std::collections::VecDeque<i64>,
  /// Tests: the song file that plays here (the bench models no decoded player).
  #[cfg(test)]
  pub(super) file_for_test: Option<PartyNow>,
}

impl PartyFollowState {
  /// The host song this guest's player was last seen on.
  pub(super) fn on_song(&self) -> Option<&str> {
    self.on.as_deref()
  }

  /// Forget everything about the track that was playing.
  fn clear_track(&mut self) {
    self.follow = None;
    self.own = None;
  }

  fn transit_ms(&mut self, now_ms: u64, sent_ms: u64) -> u64 {
    let diff = i64::try_from(now_ms)
      .unwrap_or(i64::MAX)
      .saturating_sub(i64::try_from(sent_ms).unwrap_or(i64::MAX));
    // A timestamp a day away from this clock is not a clock skew: it is not believed.
    if diff.unsigned_abs() > CLOCK_TRUST_MS {
      return 0;
    }
    if self.clock_seen.len() >= CLOCK_WINDOW {
      self.clock_seen.pop_front();
    }
    self.clock_seen.push_back(diff);
    let floor = self.clock_seen.iter().copied().min().unwrap_or(diff);
    diff.saturating_sub(floor).clamp(0, MAX_TRANSIT_MS) as u64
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
      target.saturating_add(now.saturating_duration_since(at).as_millis() as u64)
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

/// A guest whose player ran on into another song waits this long for the host to follow before
/// it is brought back: two players never end a song at the same moment.
const RUN_ON_GRACE: Duration = Duration::from_secs(5);
/// Two reports of one song's length differ by no more than this (ms); the same rule as the play
/// counter's (`core/driver/play_count.rs`).
const SAME_LENGTH_MS: u64 = 2000;

/// A start a guest issued because the host plays `host_uri`.
struct FollowStart {
  host_uri: String,
  at: Instant,
  /// What the player reported when it was issued: a different report later means it took.
  before: Option<String>,
  /// The uri the player reports for the host's song: Spotify relinks a track to another one.
  alias: Option<String>,
  attempts: u8,
}

/// What [`follow_track`] decided for one host state.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct TrackFollow {
  /// The guest plays the host's song, under the host's uri or another one of the same song.
  pub on_track: bool,
  /// The start has to be issued now.
  pub start: bool,
  /// This player ran on before the host did: neither a start nor a pause, the host's next
  /// state settles it.
  pub hold: bool,
}

impl TrackFollow {
  const ON: Self = Self {
    on_track: true,
    start: false,
    hold: false,
  };
  const START: Self = Self {
    on_track: false,
    start: true,
    hold: false,
  };
  const WAIT: Self = Self {
    on_track: false,
    start: false,
    hold: false,
  };
  const HOLD: Self = Self {
    on_track: false,
    start: false,
    hold: true,
  };
}

/// Whether two songs have the same title and length; `None` when one of them does not say.
fn same_by_name(host: &PartyNow, guest: &PartyNow) -> Option<bool> {
  let (a, b) = (host.title.as_deref()?, guest.title.as_deref()?);
  let (x, y) = (host.duration_ms?, guest.duration_ms?);
  // The host cleaned its title for the message.
  Some(a == clean_text(b) && x.abs_diff(y) <= SAME_LENGTH_MS)
}

/// The decision behind [`App::party_follow_track`]. Why it is not a plain comparison of uris:
/// judging by the polled item restarted the song at 0 every 6-8 s whenever that item stayed
/// another uri than the host's (a late poll, a relinked track). The song is the host's when
/// the player reports the host's uri, the same title and length, or the uri it changed to when
/// our start took (its `alias`). A player that then moves on to something else has run past the
/// song's end: it is given [`RUN_ON_GRACE`], then started again.
fn follow_track(
  state: &mut PartyFollowState,
  now: Instant,
  host: &PartyNow,
  guest: &PartyNow,
) -> TrackFollow {
  let Some(host_uri) = host.uri.as_deref() else {
    return TrackFollow::WAIT;
  };
  let current = guest.uri.as_deref();
  // A start for another song is still on its way: what plays now is about to go.
  let superseded = state.start.as_ref().is_some_and(|start| {
    start.host_uri != host_uri
      && start.alias.is_none()
      && start.before.as_deref() == current
      && now.saturating_duration_since(start.at) < SYNC_START_WINDOW
  });
  let mut took = false;
  if !superseded {
    let by_name = same_by_name(host, guest);
    if let Some(start) = state.start.as_mut().filter(|s| s.host_uri == host_uri) {
      if start.alias.is_none()
        && current.is_some()
        && current != start.before.as_deref()
        && by_name != Some(false)
      {
        start.alias = current.map(str::to_owned);
      }
      took = current.is_some() && start.alias.as_deref() == current;
    }
    if current == Some(host_uri) || (current.is_some() && by_name == Some(true)) || took {
      if !took {
        state.start = None;
      }
      state.on = Some(host_uri.to_string());
      state.left_at = None;
      return TrackFollow::ON;
    }
    if state.on.as_deref() == Some(host_uri) {
      let left = *state.left_at.get_or_insert(now);
      if now.saturating_duration_since(left) < RUN_ON_GRACE {
        return TrackFollow::HOLD;
      }
    } else if let Some(start) = state.start.as_mut().filter(|s| s.host_uri == host_uri) {
      if now.saturating_duration_since(start.at) < SYNC_START_WINDOW
        || start.attempts >= SYNC_START_ATTEMPTS
      {
        return TrackFollow::WAIT;
      }
      start.attempts += 1;
      start.at = now;
      return TrackFollow::START;
    }
  }
  state.on = None;
  state.left_at = None;
  state.start = Some(FollowStart {
    host_uri: host_uri.to_string(),
    at: now,
    before: guest.uri.clone(),
    alias: None,
    attempts: 1,
  });
  TrackFollow::START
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
        IoEvent::PartyPick(pick) => pick.uri.map(|uri| PlaybackAction::PlayTrack { uri }),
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
    // Each pick goes with the list it was made in (the host plays the list).
    let sent: Vec<(Option<&str>, usize)> = events
      .iter()
      .filter_map(|e| match e {
        IoEvent::PartyPick(pick) => Some((pick.uri.as_deref(), pick.list.len())),
        _ => None,
      })
      .collect();
    assert_eq!(
      sent,
      vec![(Some("spotify:track:a"), 0), (Some("spotify:track:c"), 2),]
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

  #[test]
  fn an_early_wrong_timestamp_ages_out_and_a_hostile_one_is_ignored() {
    let mut state = PartyFollowState::default();
    // One state stamped 4 s in the future would make every later one look 4 s old.
    assert_eq!(state.transit_ms(100_000, 104_000), 0);
    for i in 0..CLOCK_WINDOW as u64 {
      state.transit_ms(102_050 + i * 2_000, 102_000 + i * 2_000);
    }
    assert_eq!(state.transit_ms(200_050, 200_000), 0);
    // Timestamps a day away (or at the ends of u64) change nothing.
    assert_eq!(state.transit_ms(200_050, u64::MAX), 0);
    assert_eq!(state.transit_ms(u64::MAX, 0), 0);
    assert_eq!(state.transit_ms(202_090, 202_000), 40);
  }

  #[test]
  fn a_media_key_seek_past_the_end_moves_only_the_host() {
    let (mut shared, rx) = guest_at(0, ControlMode::SharedControl);
    let past = shared.playing_duration_ms().unwrap() + 1;
    assert!(
      shared.party_seek_gate(past),
      "the player does not skip by itself"
    );
    assert_eq!(events(&rx), [format!("relay seek {past}")]);
  }

  #[test]
  fn a_host_controls_guest_playing_its_copy_of_the_hosts_file_is_still_refused() {
    let (mut app, rx) = guest_at(0, ControlMode::HostOnly);
    app.party_seek.host_v = PARTY_VERSION;
    // Its own copy of the host's song file plays: the party is still the host's.
    assert!(app.party_follows_host());
    assert!(app.refuse_host_controls_guest());
    app.next_track();
    assert!(events(&rx).is_empty());
  }

  #[test]
  fn quitting_inside_a_party_gives_a_guest_its_own_queue_and_shuffle_back() {
    let (mut app, rx) = guest_at(0, ControlMode::SharedControl);
    let mut context = track_context();
    context.shuffle_state = true;
    app.current_playback_context = Some(context);
    app.native_queue = vec![crate::core::test_helpers::queued_track(TRACK, "Own")];
    app.party_park();
    assert!(app.native_queue.is_empty());
    rx.try_iter().count();

    assert!(app.party_leave_on_quit());
    assert!(app.party_session().is_none());
    assert_eq!(app.native_queue.len(), 1);
    assert!(rx
      .try_iter()
      .any(|event| matches!(event, IoEvent::Shuffle(true))));
    assert!(!app.party_leave_on_quit(), "once");
  }

  #[test]
  fn hostile_places_do_not_overflow() {
    let (mut app, _rx) = app_in_party(PartyRole::Host, ControlMode::SharedControl);
    let info = crate::infra::network::sync::PartyInfo {
      v: PARTY_VERSION,
      list: vec!["spotify:local:A:B:C:1".to_string()],
      at: Some(usize::MAX),
      ..Default::default()
    };
    app.party_host_pick("spotify:local:A:B:C:1", &info, None);
    app.party_seek.begin = Some(PartyStart {
      uris: vec![TRACK.to_string()],
      position_ms: u64::MAX,
      playing: true,
      at: Instant::now(),
    });
    assert_eq!(
      app
        .party_start_for(&[TRACK.to_string()])
        .map(|at| at.position_ms),
      Some(0)
    );
  }

  // ---- following a track ----

  fn song(uri: &str) -> PartyNow {
    PartyNow {
      uri: Some(uri.to_string()),
      is_playing: true,
      ..PartyNow::default()
    }
  }

  fn named(uri: &str, title: &str, duration_ms: u64) -> PartyNow {
    PartyNow {
      title: Some(title.to_string()),
      duration_ms: Some(duration_ms),
      ..song(uri)
    }
  }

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
      &song("new"),
      &song("old")
    )));
    for t in [2.0, 4.0, 6.0, 8.0] {
      let f = follow_track(&mut state, at(t0, t), &song("new"), &song("old"));
      assert!(!f.start || t >= 6.0, "no repeat inside the window");
      if f.start {
        // The window ran out and the player still plays the old song: a real retry.
        assert_eq!(t, 6.0);
      }
    }
    // Once it reports the new song nothing starts again.
    for t in (10..60).step_by(2) {
      let f = follow_track(&mut state, at(t0, f64::from(t)), &song("new"), &song("new"));
      assert_eq!(f, TrackFollow::ON);
    }
  }

  #[test]
  fn a_relinked_uri_never_restarts_the_song() {
    let t0 = Instant::now();
    let mut state = PartyFollowState::default();
    assert!(started(follow_track(
      &mut state,
      t0,
      &song("host"),
      &song("old")
    )));
    // The player plays the song under another uri for a minute of states.
    for t in (2..62).step_by(2) {
      let f = follow_track(
        &mut state,
        at(t0, f64::from(t)),
        &song("host"),
        &song("relinked"),
      );
      assert_eq!(f, TrackFollow::ON, "t={t}");
    }
  }

  #[test]
  fn a_start_that_did_not_take_is_retried_after_the_window_and_then_given_up() {
    let t0 = Instant::now();
    let mut state = PartyFollowState::default();
    let mut starts = 0;
    for t in (0..40).step_by(2) {
      if follow_track(
        &mut state,
        at(t0, f64::from(t)),
        &song("host"),
        &song("old"),
      )
      .start
      {
        starts += 1;
      }
    }
    assert_eq!(starts, SYNC_START_ATTEMPTS as usize);
    // Nothing playing at all counts as not taken too; a new host song starts at once.
    assert!(started(follow_track(
      &mut state,
      at(t0, 41.0),
      &song("next"),
      &PartyNow::default()
    )));
  }

  #[test]
  fn a_player_that_runs_on_past_the_song_is_held_then_brought_back() {
    let t0 = Instant::now();
    let mut state = PartyFollowState::default();
    follow_track(&mut state, t0, &song("host"), &song("old"));
    // The start took under another uri; then the player went on to the next song.
    assert_eq!(
      follow_track(&mut state, at(t0, 2.0), &song("host"), &song("relinked")),
      TrackFollow::ON
    );
    assert_eq!(
      follow_track(&mut state, at(t0, 4.0), &song("host"), &song("other")),
      TrackFollow::HOLD
    );
    // The usual end: the host arrives there too.
    assert_eq!(
      follow_track(&mut state, at(t0, 5.0), &song("other"), &song("other")),
      TrackFollow::ON
    );
    // Not the usual end: the host stays.
    assert_eq!(
      follow_track(&mut state, at(t0, 7.0), &song("other"), &song("else")),
      TrackFollow::HOLD
    );
    assert_eq!(
      follow_track(&mut state, at(t0, 13.0), &song("other"), &song("else")),
      TrackFollow::START
    );
  }

  #[test]
  fn another_song_after_a_start_is_not_taken_for_the_hosts() {
    let t0 = Instant::now();
    let mut state = PartyFollowState::default();
    let host = named("host", "Song", 200_000);
    follow_track(&mut state, t0, &host, &named("old", "Old", 180_000));
    // The start was lost and the old song ended: the next one of the old list is no alias.
    let after = named("old2", "Old two", 190_000);
    assert_eq!(
      follow_track(&mut state, at(t0, 2.0), &host, &after),
      TrackFollow::WAIT
    );
    assert_eq!(
      follow_track(&mut state, at(t0, 6.0), &host, &after),
      TrackFollow::START
    );
    // The same title and length is the same song, whoever started it.
    assert_eq!(
      follow_track(&mut state, at(t0, 7.0), &host, &named("x", "Song", 201_500)),
      TrackFollow::ON
    );
  }

  #[test]
  fn a_host_that_goes_there_and_back_is_followed_past_the_start_still_on_its_way() {
    let t0 = Instant::now();
    let mut state = PartyFollowState::default();
    assert_eq!(
      follow_track(&mut state, t0, &song("a"), &song("a")),
      TrackFollow::ON
    );
    assert!(started(follow_track(
      &mut state,
      at(t0, 1.0),
      &song("b"),
      &song("a")
    )));
    // Back to "a" while this player still reports "a": the start of "b" would land after it.
    assert!(started(follow_track(
      &mut state,
      at(t0, 1.5),
      &song("a"),
      &song("a")
    )));
    assert_eq!(
      follow_track(&mut state, at(t0, 3.5), &song("a"), &song("a")),
      TrackFollow::ON
    );
  }

  #[test]
  fn a_repeated_pick_starts_once_and_the_hosts_queue_does_not_correct_it() {
    let (mut host, rx) = app_in_party(PartyRole::Host, ControlMode::SharedControl);
    host.enable_queue_delegation();
    host.native_queue = vec![crate::core::test_helpers::queued_track(
      "spotify:track:q",
      "Q",
    )];
    let pick = song(&format!("spotify:track:{:0>22}", 1)).uri.unwrap();
    let info = crate::infra::network::sync::PartyInfo::default();
    host.party_host_pick(&pick, &info, None);
    host.party_host_pick(&pick, &info, None);
    assert_eq!(starts(&rx), 1);
    // The poll goes to the new song, back to the old one and there again.
    for uri in ["spotify:track:a", "spotify:track:old", "spotify:track:a"] {
      host.queue_track_started(uri, true);
    }
    assert_eq!(starts(&rx), 0);
    assert_eq!(host.native_queue.len(), 1);
  }

  #[test]
  fn text_for_the_party_has_no_control_characters_and_an_end() {
    assert_eq!(clean_text(" a\u{7}b\n "), "ab");
    assert_eq!(clean_text(&"x".repeat(500)).len(), MAX_TEXT);
  }

  #[test]
  fn a_guests_own_queue_and_modes_come_back_when_the_party_ends() {
    let (mut app, rx) = app_in_party(PartyRole::Guest, ControlMode::HostOnly);
    let mut context = track_context();
    context.shuffle_state = true;
    context.repeat_state = RepeatState::Context;
    app.current_playback_context = Some(context);
    app.native_queue = vec![crate::core::test_helpers::queued_track(
      "spotify:track:q",
      "Q",
    )];

    app.party_park();
    app.party_park();
    assert!(app.native_queue.is_empty());
    let events: Vec<IoEvent> = rx.try_iter().collect();
    assert!(matches!(
      events.as_slice(),
      [IoEvent::Shuffle(false), IoEvent::Repeat(RepeatState::Off)]
    ));

    // What goes to disk meanwhile is the user's own.
    let saved = app.current_persisted_session().unwrap();
    assert_eq!(saved.queue.len(), 1);
    app.pending_state_save_patch = PersistedRuntimeState::default();
    app.schedule_state_save(PersistedRuntimeState::shuffle_enabled(false));
    assert!(app.pending_state_save_patch.is_empty());

    app.set_party_session(None);
    assert_eq!(app.native_queue.len(), 1);
    assert!(app.runtime_state.shuffle_enabled);
    let events: Vec<IoEvent> = rx.try_iter().collect();
    assert!(matches!(
      events.as_slice(),
      [
        IoEvent::Shuffle(true),
        IoEvent::Repeat(RepeatState::Context)
      ]
    ));
  }

  #[test]
  fn a_party_start_begins_at_the_hosts_place_and_no_other_start_does() {
    let (mut app, _rx) = app_in_party(PartyRole::Guest, ControlMode::HostOnly);
    let uris = vec!["spotify:track:a".to_string()];
    app.party_start(uris.clone(), 61_000, true);
    let start = app.party_start_for(&uris).unwrap();
    assert!(start.position_ms >= 61_000 && start.position_ms < 63_000);
    assert!(!start.paused);
    assert_eq!(app.party_start_for(&["spotify:track:b".to_string()]), None);
    app.party_start(uris.clone(), 5_000, false);
    assert_eq!(
      app.party_start_for(&uris),
      Some(PartyStartAt {
        position_ms: 5_000,
        paused: true
      })
    );
  }
}
