use super::*;

/// How many recently played tracks are kept for [`App::recent_played_track`].
const RECENT_PLAYED_KEEP: usize = 12;
/// A changed track is looked for among this many stored upcoming entries.
const QUEUE_MATCH_AHEAD: usize = 5;
/// Queue fetches in a row dropped as older than the playing track before one is taken anyway.
const QUEUE_STALE_RETRIES: u8 = 3;
/// How long a retry after a stale fetch waits.
const QUEUE_RETRY_DELAY: Duration = Duration::from_millis(400);
/// A queue fetch that never answered is forgotten after this long.
pub(super) const QUEUE_FETCH_PATIENCE: Duration = Duration::from_secs(10);

fn playable_uri(item: &PlayableInfo) -> Option<&str> {
  match item {
    PlayableInfo::Track(t) => t.uri.as_deref(),
    PlayableInfo::Episode(e) => e.uri.as_deref(),
  }
}

/// Pops `queue` through the first entry (among the first [`QUEUE_MATCH_AHEAD`]) with `uri`, and
/// takes the popped entries off the leading `manual` count (those were the hand-queued ones).
/// Returns whether anything was popped.
fn shift_queue_to(queue: &mut Vec<PlayableInfo>, manual: &mut usize, uri: &str) -> bool {
  let Some(at) = queue
    .iter()
    .take(QUEUE_MATCH_AHEAD)
    .position(|item| playable_uri(item) == Some(uri))
  else {
    return false;
  };
  queue.drain(..=at);
  *manual = manual.saturating_sub(at + 1);
  true
}

/// Whether a fetched queue is older than Soloist's report: it names a playing track and that is
/// not the one Soloist reports. No report or no named track: not stale.
fn queue_fetch_is_stale(fetched_current: Option<&str>, reported: Option<&str>) -> bool {
  matches!((fetched_current, reported), (Some(fetched), Some(reported)) if fetched != reported)
}

/// Domain-level representation of the playback queue.
/// Replaces `rspotify::model::CurrentUserQueue` in `App` state.
#[derive(Debug, Clone, PartialEq)]
pub struct QueueState {
  pub currently_playing: Option<PlayableInfo>,
  pub queue: Vec<PlayableInfo>,
}

impl App {
  /// Keeps the "Up next" fetch going on every playback change although no terminal panel is open
  /// (spotagui lists the upcoming tracks in its left column), and asks for one now.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn keep_up_next_fresh(&mut self) {
    self.up_next_always = true;
    self.request_up_next();
  }

  /// Asks for Spotify's queue once more (after a queue edit, when a list shows).
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn refresh_up_next(&mut self) {
    self.request_up_next();
  }

  /// How many of the first entries of [`Self::queue`] were queued by hand (Spotify marks them
  /// with the provider `queue`); the rest is the context's own upcoming tracks.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn queue_manual_count(&self) -> usize {
    self.queue_manual_count
  }

  pub(crate) fn set_queue_manual_count(&mut self, count: usize) {
    self.queue_manual_count = count;
  }

  /// Remembers a track seen playing (newest last, [`RECENT_PLAYED_KEEP`] kept, no duplicates).
  pub(crate) fn remember_played_track(&mut self, track: TrackInfo) {
    if track.uri.is_none() {
      return;
    }
    self.recent_played.retain(|t| t.uri != track.uri);
    self.recent_played.push(track);
    let excess = self.recent_played.len().saturating_sub(RECENT_PLAYED_KEEP);
    self.recent_played.drain(..excess);
  }

  /// A track seen playing in the last few minutes, by uri: its name, artists, album, duration and
  /// cover are known before the poll brings them (stepping back to the previous track).
  /// A frontend looks here after the queues and the history.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn recent_played_track(&self, uri: &str) -> Option<TrackInfo> {
    self
      .recent_played
      .iter()
      .rev()
      .find(|t| t.uri.as_deref() == Some(uri))
      .cloned()
  }

  /// A track by uri from the lists the app already holds in memory, for a frontend that shows a
  /// new playing track before the poll names it: the track table (the playlist, album or liked
  /// list last opened), the saved tracks, the opened album and artist, the last search and the
  /// playlist page cache. No request and no disk read; a linear scan, so call it once per
  /// changed uri, not per frame.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn loaded_track(&self, uri: &str) -> Option<TrackInfo> {
    let is = |track: &&TrackInfo| track.uri.as_deref() == Some(uri);
    #[cfg(feature = "gui")]
    if let Some(track) = self.track_table_view().tracks.iter().find(is) {
      return Some(track.clone());
    }
    #[cfg(not(feature = "gui"))]
    if let Some(track) = self.track_table.tracks.iter().find(is) {
      return Some(track.clone());
    }
    let saved = self
      .library
      .saved_tracks
      .pages
      .iter()
      .flat_map(|page| page.items.iter());
    let album = self
      .selected_album_simplified
      .iter()
      .flat_map(|album| album.tracks.items.iter());
    let artist = self
      .artist
      .iter()
      .flat_map(|artist| artist.top_tracks.iter());
    let search = self
      .search_results
      .tracks
      .iter()
      .flat_map(|page| page.items.iter());
    let pages = self
      .playlist_track_pages
      .pages
      .iter()
      .flat_map(|page| page.items.iter())
      .chain(
        self
          .playlist_tracks
          .iter()
          .flat_map(|page| page.items.iter()),
      )
      .filter_map(|(_, item)| match item {
        PlayableInfo::Track(track) => Some(track),
        PlayableInfo::Episode(_) => None,
      });
    saved
      .chain(album)
      .chain(artist)
      .chain(search)
      .chain(pages)
      .find(is)
      .cloned()
  }

  /// The track `uri` is playing now: drops the stored upcoming entries up to and including it,
  /// so the list is right before the next fetch answers. Only when it is among the first
  /// [`QUEUE_MATCH_AHEAD`] entries; any other change waits for the fetch. Returns whether it
  /// shifted. A frontend need not call it: the driver does when a track change is seen.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn queue_advance_to(&mut self, uri: &str) -> bool {
    let Some(state) = self.queue.as_mut() else {
      return false;
    };
    let shifted = shift_queue_to(&mut state.queue, &mut self.queue_manual_count, uri);
    if shifted {
      state.currently_playing = None;
      self
        .plugin_data_generations
        .bump(crate::core::app::PluginDataKind::Queue);
    }
    shifted
  }

  /// Whether the entries of [`Self::queue`] (Spotify's own queue, Soloist's included) can be
  /// started or removed one by one from here: a Spotify player is the owner and nothing of ours
  /// (a decoded source, the native queue, Apple Music) holds the sink. Under Soloist this is true:
  /// `soloist_queue_refused` only guards adding to the native queue.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn spotify_queue_is_editable(&self) -> bool {
    self.spotify_connected
      && !self.native_parked_owns_context()
      && matches!(
        self.playback_owner(),
        PlaybackOwner::Spotify | PlaybackOwner::NativeSpotify
      )
  }

  /// Starts the upcoming Spotify queue entry `uri`, shown at `index` of [`Self::queue`], now
  /// (Connect `skip_next` aimed at that track, on the active device). Addressed by uri; the index
  /// is a guard that falls back to the first entry with that uri. The stored list is shifted at
  /// once and refetched. UNVERIFIED against a real Soloist. Returns whether it was dispatched.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn play_spotify_queue_entry(&mut self, uri: String, index: usize) -> bool {
    if self.party_guest_jump(&uri) {
      return true;
    }
    if !self.spotify_queue_is_editable() {
      return false;
    }
    crate::core::skip_trace::note("app play_spotify_queue_entry", Some(&uri));
    self.queue_advance_to(&uri);
    self.dispatch(IoEvent::PlayQueueEntry(uri, index));
    true
  }

  /// Takes the upcoming Spotify queue entry `uri`, shown at `index` of [`Self::queue`], out of
  /// the queue (Connect `set_queue` without it). The stored list drops it at once and is
  /// refetched. UNVERIFIED against a real Soloist. Returns whether it was dispatched.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn remove_spotify_queue_entry(&mut self, uri: String, index: usize) -> bool {
    if self.party_guest_refuses("Taking songs out of the queue") {
      return false;
    }
    if !self.spotify_queue_is_editable() {
      return false;
    }
    if let Some(state) = self.queue.as_mut() {
      let at = if state.queue.get(index).and_then(playable_uri) == Some(uri.as_str()) {
        Some(index)
      } else {
        state
          .queue
          .iter()
          .position(|item| playable_uri(item) == Some(uri.as_str()))
      };
      if let Some(at) = at {
        state.queue.remove(at);
        if at < self.queue_manual_count {
          self.queue_manual_count -= 1;
        }
        self
          .plugin_data_generations
          .bump(crate::core::app::PluginDataKind::Queue);
      }
    }
    self.dispatch(IoEvent::RemoveQueueEntry(uri, index));
    true
  }

  /// A queue fetch ended (stored or failed): the next one may go out.
  pub(crate) fn queue_fetch_finished(&mut self) {
    self.queue_fetch_started = None;
  }

  /// Whether a fetched queue should be stored. Under Soloist a fetch that still names another
  /// track as playing than the one Soloist reported read the cluster too early: it is dropped
  /// and one more is asked for shortly (at most [`QUEUE_STALE_RETRIES`] in a row), and the
  /// shifted list stays.
  pub(crate) fn accept_fetched_queue(&mut self, fetched_current: Option<&str>) -> bool {
    let reported = self.soloist_reported_uri();
    if queue_fetch_is_stale(fetched_current, reported.as_deref())
      && self.queue_stale_retries < QUEUE_STALE_RETRIES
    {
      self.queue_stale_retries += 1;
      self.up_next_after = Some(Instant::now() + QUEUE_RETRY_DELAY);
      self.request_up_next();
      return false;
    }
    self.queue_stale_retries = 0;
    true
  }

  /// Add an item to the Spotify Web API queue of the active device.
  pub(crate) fn add_to_spotify_queue(&mut self, uri: String) {
    if self.party_guest_ask(GuestAsk::Queue {
      uris: vec![uri.clone()],
      front: false,
    }) {
      return;
    }
    if self.apple_music_owns_playback() || uri.starts_with("applemusic:") {
      self.set_status_message(self.strings().status.app.music_cannot_queue, 4);
      return;
    }
    // No device holds a Spotify queue while the native backend is parked.
    if self.native_parked_owns_context() {
      self.refuse_parked_gesture();
    } else {
      self.dispatch(IoEvent::AddItemToQueue(uri));
    }
  }

  /// Add a track to the native cross-source queue.
  ///
  /// Rejects tracks with no URI and radio streams (a live stream is not a finite
  /// track). Spotify tracks on an external Connect device keep today's Web-API
  /// queue behavior (there is no native sink to play them through); everything
  /// else is pushed onto [`Self::native_queue`]. Returns whether the track was
  /// queued locally or the external queue request was dispatched.
  pub fn add_track_to_native_queue(&mut self, track: TrackInfo) -> bool {
    self.queue_track(track, false)
  }

  /// [`Self::add_track_to_native_queue`] at the front: the track plays before
  /// everything already queued. Refused the same ways. A Spotify track on an
  /// external Connect device still goes to the end of Spotify's own queue,
  /// which has no front insert.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn queue_next(&mut self, track: TrackInfo) -> bool {
    self.queue_track(track, true)
  }

  fn queue_track(&mut self, track: TrackInfo, front: bool) -> bool {
    // A party guest's songs go to the host's queue, the room's.
    if self.party_guest_ask(GuestAsk::Queue {
      uris: track.uri.iter().cloned().collect(),
      front,
    }) {
      return false;
    }
    // Music keeps its own queue, which spotatui can't reach.
    if self.apple_music_owns_playback() {
      self.set_status_message(self.strings().status.app.music_cannot_queue, 4);
      return false;
    }
    let Some(uri) = track.uri.clone() else {
      self.set_status_message(self.strings().status.app.queue_no_uri, 3);
      return false;
    };
    if uri.starts_with("radio:") {
      self.set_status_message(self.strings().status.app.radio_cannot_queue, 3);
      return false;
    }
    if uri.starts_with("applemusic:") {
      self.set_status_message(self.strings().status.app.music_cannot_queue, 3);
      return false;
    }
    // A Spotify track controlled on an external device has no native sink to
    // play through, so fall back to the Spotify Web-API queue.
    if self.queue_add_goes_to_the_device(&uri) {
      return self.try_dispatch(IoEvent::AddItemToQueue(uri));
    }
    // Soloist reports no track end, so nothing would take over after its current track.
    // The own queue hands Spotify tracks to Soloist's queue as a mirror and checks every
    // boundary (`queue_own.rs`), so those are accepted; a foreign item still is not.
    let spotify_item = uri.starts_with("spotify:track:");
    // A mixed playlist session starts a queued file at the next boundary, so it can carry one.
    let carried_file = uri.starts_with("file:") && self.mixed_carries_queued_files();
    if self.soloist_is_target() && !(self.queue_delegation && spotify_item) && !carried_file {
      self.set_status_message(self.strings().status.infra.soloist_queue_refused, 4);
      return false;
    }
    let name = track.display_name(self.strings()).to_owned();
    let position = if front { 0 } else { self.native_queue.len() };
    self.native_queue.insert(position, track);
    #[cfg(feature = "ai-dj")]
    self.dj.reset_refill_backoff();
    info!("queued {uri} at position {position} of the native queue");
    self.note_user_queue_edit();
    self.set_status_message(self.strings().status.app.queued(&name), 3);
    // Keep the Spotify mirror queue ([`Self::queue`]) current while a native
    // Spotify context is playing: it is the snapshot source for the resume
    // target when this newly-queued item later suspends the context.
    #[cfg(feature = "streaming")]
    if self.is_native_streaming_active_for_playback() && !self.queue_owns_playback() {
      self.dispatch(IoEvent::GetQueue);
    }
    true
  }

  /// Whether an added `uri` goes to the active device's own queue and not into the own one: a
  /// Spotify item on another Connect device. Under the window's own queue a player that takes its
  /// hand-over (Soloist, too) is none: the song joins the own queue, which hands it over.
  ///
  /// Why: sent to Soloist's queue it came back with the next queue read as "a song a phone
  /// added". Until then it showed twice, a push in between wiped it, and Play next was last.
  ///
  /// A song file that plays (the user's own, or a party guest's at the host) counts the same: a
  /// Spotify track waits in the own queue and starts when the file ends. Why: handed to Soloist's
  /// queue it waited unseen under the paused player, showed in no Queue tab, and played only
  /// after something else was started (a live party, the host's log).
  pub(super) fn queue_add_goes_to_the_device(&self, uri: &str) -> bool {
    matches!(
      crate::core::queue::queue_item_source(uri),
      crate::core::queue::QueueItemSource::Spotify
    ) && self.spotify_external_device_active()
      && !(self.queue_delegation && self.active_decoded_source())
      && !self.queue_delegating()
  }

  /// The position while its URI still matches, else the first item with that
  /// URI (the queue can hold duplicates).
  fn queue_position_for(&self, uri: &str, position: usize) -> Option<usize> {
    if self
      .native_queue
      .get(position)
      .and_then(|t| t.uri.as_deref())
      == Some(uri)
    {
      return Some(position);
    }
    self
      .native_queue
      .iter()
      .position(|t| t.uri.as_deref() == Some(uri))
  }

  /// Jump to a queued item: drop everything before it and hand the sink to
  /// the queue, suspending a playing context mid-track first.
  pub(crate) fn play_queue_item(&mut self, uri: &str, position: usize) {
    if self.apple_music_owns_playback() || uri.starts_with("applemusic:") {
      self.set_status_message(self.strings().status.app.music_cannot_queue, 4);
      return;
    }
    let Some(skip) = self.queue_position_for(uri, position) else {
      return;
    };
    // Drop the items before the selected one so it becomes the queue head.
    self.native_queue.drain(..skip);
    #[cfg(feature = "ai-dj")]
    self.dj.reset_refill_backoff();
    // A Spotify head under a Spotify player is skipped to, so what runs goes on after the queue.
    if self.queue_head_is_delegated() {
      self.queue_play_head_now();
      return;
    }
    if !self.queue_owns_playback() {
      self.suspend_active_decoded_context_mid_track();
      // No decoded context recorded a suspension: a native-Spotify context may be
      // playing instead — suspend it so the queue hands back to it on drain.
      #[cfg(feature = "streaming")]
      if self.queue_suspended.is_none() {
        self.suspend_native_spotify_context_mid_track();
      }
    }
    self.dispatch(IoEvent::AdvanceNativeQueue);
  }

  /// Remove one native-queue item; a no-op when it is not in the queue.
  pub(crate) fn remove_queue_item(&mut self, uri: &str, position: usize) {
    if let Some(idx) = self.queue_position_for(uri, position) {
      self.native_queue.remove(idx);
      self.note_user_queue_edit();
      #[cfg(feature = "ai-dj")]
      self.dj.reset_refill_backoff();
    }
  }

  /// Move one native-queue item to index `to`; a no-op when out of range.
  pub(crate) fn move_queue_item(&mut self, uri: &str, from: usize, to: usize) {
    let Some(from) = self.queue_position_for(uri, from) else {
      return;
    };
    if from == to || to >= self.native_queue.len() {
      return;
    }
    let item = self.native_queue.remove(from);
    self.native_queue.insert(to, item);
    self.note_user_queue_edit();
    #[cfg(feature = "ai-dj")]
    self.dj.reset_refill_backoff();
  }

  /// Empty the native queue; the playing slot and a suspended context stay.
  pub(crate) fn clear_native_queue(&mut self) {
    self.native_queue.clear();
    self.queue_clears_the_group();
    self.note_user_queue_edit();
    #[cfg(feature = "ai-dj")]
    self.dj.reset_refill_backoff();
  }

  /// Whether the native queue's playback slot currently owns the output (either a
  /// decoded queued track or a native-streamed Spotify one). The single gated
  /// entry point for every queue-ownership check; reduces to `false` in a build
  /// where the slot cannot exist (slim, or one whose only decoded source is
  /// internet radio, which is never queueable).
  pub fn queue_owns_playback(&self) -> bool {
    #[cfg(feature = "queue")]
    {
      self.queue_now.is_some()
    }
    #[cfg(not(feature = "queue"))]
    {
      false
    }
  }

  /// Whether the queue slot is playing a Spotify track via native streaming.
  /// While true, librespot owns the sink and any still-`Some` decoded
  /// `*_playback` struct is a *suspended* context that must stay invisible to
  /// the decoded-ownership predicates (`active_decoded_source`,
  /// `active_decoded_player`, transport routing) — otherwise a space-bar toggle
  /// or media key would resume the suspended player on top of librespot.
  pub(crate) fn queue_now_is_spotify(&self) -> bool {
    #[cfg(feature = "streaming")]
    {
      matches!(
        self.queue_now.as_ref(),
        Some(QueueNowPlaying::Spotify { .. })
      )
    }
    #[cfg(not(feature = "streaming"))]
    {
      false
    }
  }

  /// What a Spotify Connect handoff (or local stop) does to the native queue
  /// today: the published Spotify slot goes, so it cannot ghost-own the
  /// playbar and transport (#437).
  #[cfg(feature = "streaming")]
  pub(crate) fn forget_queue_slot_after_handoff(&mut self) {
    if self.queue_now_is_spotify() {
      self.queue_now = None;
      self.spotify_queue_guard_reloads = 0;
      // The queue episode ends with the slot: a context left suspended under it
      // would read as "between two queue items" and re-pause whatever plays next.
      self.queue_suspended = None;
      self.queue_slot_desired_playing = true;
    }
  }

  /// Whether a librespot `Playing` event is stray and must be re-paused: a
  /// decoded owner holds the sink, or a context is suspended under the queue
  /// with no Spotify slot (meant for the window between two queue items).
  #[cfg(feature = "streaming")]
  pub(crate) fn librespot_playing_is_stray(&self) -> bool {
    !self.native_should_drive() || (!self.queue_now_is_spotify() && self.queue_suspended.is_some())
  }

  /// The queue slot's player when it is playing a *decoded* queued track (local /
  /// Subsonic / Qobuz / YouTube). `None` for a Spotify slot or an empty slot. Gated
  /// on exactly those four sources: they are the decoded ones a queue item can
  /// name, so a build whose only decoded source is internet radio has no
  /// decoded slot to look up.
  #[cfg(feature = "audio-decode-queue")]
  pub fn queue_now_decoded_player(&self) -> Option<&Arc<crate::infra::audio::LocalPlayer>> {
    match self.queue_now.as_ref()? {
      QueueNowPlaying::Decoded(d) => Some(&d.player),
      #[cfg(feature = "streaming")]
      QueueNowPlaying::Spotify { .. } => None,
    }
  }

  /// Take the queue slot, returning its player when it was a decoded track (so
  /// the caller can stop it). Clears [`Self::queue_now`] either way.
  #[cfg(feature = "audio-decode-queue")]
  pub fn take_queue_now_decoded_player(&mut self) -> Option<Arc<crate::infra::audio::LocalPlayer>> {
    match self.queue_now.take() {
      Some(QueueNowPlaying::Decoded(d)) => Some(d.player),
      _ => None,
    }
  }

  /// The track currently playing through the queue slot, if any. Used by
  /// persistence to prepend it back onto the saved queue so a mid-queue quit
  /// doesn't lose the in-flight track.
  pub(super) fn queue_now_track(&self) -> Option<&TrackInfo> {
    #[cfg(feature = "queue")]
    {
      match self.queue_now.as_ref()? {
        #[cfg(feature = "audio-decode-queue")]
        QueueNowPlaying::Decoded(d) => Some(&d.track),
        #[cfg(feature = "streaming")]
        QueueNowPlaying::Spotify { track } => Some(track),
      }
    }
    #[cfg(not(feature = "queue"))]
    {
      None
    }
  }

  /// A `"{name} - {artists}"` label for the track playing through the queue slot,
  /// for the Queue screen's "Now playing" row. `None` when the slot is empty.
  pub fn queue_now_display(&self) -> Option<String> {
    let track = self.queue_now_track()?;
    Some(format!(
      "{} - {}",
      track.display_name(self.strings()),
      track.artists.join(", ")
    ))
  }

  /// Handle a native-streaming `EndOfTrack` while the native queue is in play.
  ///
  /// Returns `true` when the queue took over (an `AdvanceNativeQueue` was
  /// dispatched, so the caller must **not** fall back to
  /// `EnsurePlaybackContinues`), `false` to let the normal continue-playback path
  /// run. Four cases:
  ///
  /// - **A queued Spotify track just ended** (`queue_now_is_spotify`): clear the
  ///   slot *now* — before the advance is processed — so the Spirc self-advance
  ///   guard can't see the stale slot on the next `TrackChanged` and reissue the
  ///   finished track over the next item's download window. Pause librespot
  ///   (Spirc may already be loading its own next track) and advance the queue.
  /// - **A stray librespot `EndOfTrack` while a decoded queued track owns the
  ///   sink** (`queue_owns_playback` without a Spotify slot): consume it without
  ///   touching the queue — advancing would skip the audible decoded track, and
  ///   `EnsurePlaybackContinues` would resume Spotify over it.
  /// - **A stray librespot `EndOfTrack` while a decoded source owns the sink**:
  ///   consume it the same way, with no queue slot in play.
  /// - **A context track ended with items waiting** (queue idle, non-empty):
  ///   snapshot the Spotify context for resume, `pause()` the streaming player to
  ///   preempt Spirc's own auto-advance, then advance the queue.
  #[cfg(feature = "streaming")]
  pub(crate) fn handle_native_spotify_track_end(&mut self) -> bool {
    if self.queue_now_is_spotify() {
      self.queue_now = None;
      self.spotify_queue_guard_reloads = 0;
      self.pause_native_playback();
      self.song_progress_ms = 0;
      self.dispatch(IoEvent::AdvanceNativeQueue);
      return true;
    }
    if self.queue_owns_playback() || !self.native_should_drive() {
      return true;
    }
    // A head Spotify's player plays by itself (the own queue's push) must not suspend the context.
    if !self.native_queue.is_empty() && !self.queue_head_is_delegated() {
      self.suspend_native_spotify_context_for_queue(crate::infra::queue::SuspendCause::AutoAdvance);
      // Preempt Spirc: after a direct `player.load`, Spirc may try to advance to
      // the next context track on its own. Pausing first stops that before the
      // queue slot takes the sink.
      self.pause_native_playback();
      self.song_progress_ms = 0;
      self.dispatch(IoEvent::AdvanceNativeQueue);
      return true;
    }
    false
  }

  /// Spirc self-advance guard for the native-Spotify queue slot.
  ///
  /// A queued Spotify track plays via a direct `player.load` (no Spirc context),
  /// so Spirc may try to advance to the next context track on its own when the
  /// queued track ends. Given the base62 id of the track librespot just switched
  /// to, this returns `Some(uri)` to reissue the queued track (Spirc fought
  /// back), or `None` to leave playback alone. Bounded by
  /// [`Self::spotify_queue_guard_reloads`] so a genuinely-gone track can't wedge
  /// a reload loop; the budget resets whenever the queued track is confirmed
  /// playing. See Risk #1 in the plan — the mitigation is pending a live
  /// experiment and cannot be verified without a real Spotify session.
  #[cfg(feature = "streaming")]
  pub(crate) fn spotify_queue_guard_reload_uri(
    &mut self,
    playing_base62_id: &str,
  ) -> Option<String> {
    let queued_uri = match self.queue_now.as_ref()? {
      #[cfg(feature = "audio-decode-queue")]
      QueueNowPlaying::Decoded(_) => return None,
      QueueNowPlaying::Spotify { track } => track.uri.clone(),
    }?;
    let queued_id = base62_id_of(&queued_uri);
    if queued_id == playing_base62_id {
      // The queued track is (re)confirmed playing: clear the retry budget.
      self.spotify_queue_guard_reloads = 0;
      return None;
    }
    const MAX_RELOADS: u8 = 2;
    if self.spotify_queue_guard_reloads >= MAX_RELOADS {
      return None;
    }
    self.spotify_queue_guard_reloads += 1;
    Some(queued_uri)
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::app::test_support::*;

  #[test]
  fn a_song_of_the_open_playlist_or_the_saved_tracks_is_found_by_uri_without_a_request() {
    let (tx, rx) = channel();
    let mut app = App::new(tx, UserConfig::new(), Some(SystemTime::now()));
    assert!(app.loaded_track("spotify:track:a").is_none());
    app.track_table.tracks = vec![queue_track(Some("spotify:track:a"), "In the table")];
    app.note_display_changes();
    assert_eq!(
      app.loaded_track("spotify:track:a").map(|t| t.name),
      Some("In the table".to_owned())
    );
    app
      .library
      .saved_tracks
      .pages
      .push(crate::core::pagination::Paged {
        items: vec![queue_track(Some("spotify:track:b"), "Liked")],
        ..Default::default()
      });
    assert_eq!(
      app.loaded_track("spotify:track:b").map(|t| t.name),
      Some("Liked".to_owned())
    );
    assert!(app.loaded_track("spotify:track:z").is_none());
    assert!(rx.try_recv().is_err(), "no request is made");
  }

  #[test]
  fn add_track_to_native_queue_pushes_normal_track() {
    let (tx, rx) = channel();
    let mut app = App::new(tx, UserConfig::new(), Some(SystemTime::now()));
    app.add_track_to_native_queue(queue_track(Some("subsonic:track:1"), "Song"));
    assert_eq!(app.native_queue.len(), 1);
    assert_eq!(app.native_queue[0].name, "Song");
    // No Web-API dispatch for a non-Spotify item.
    assert!(rx.try_recv().is_err());
  }

  #[test]
  fn add_track_to_native_queue_rejects_missing_uri() {
    let (tx, rx) = channel();
    let mut app = App::new(tx, UserConfig::new(), Some(SystemTime::now()));
    app.add_track_to_native_queue(queue_track(None, "No URI"));
    assert!(app.native_queue.is_empty());
    assert!(rx.try_recv().is_err());
  }

  #[test]
  fn add_track_to_native_queue_rejects_radio() {
    let (tx, rx) = channel();
    let mut app = App::new(tx, UserConfig::new(), Some(SystemTime::now()));
    app.add_track_to_native_queue(queue_track(Some("radio:https://example.com/live"), "Live"));
    assert!(app.native_queue.is_empty());
    assert!(rx.try_recv().is_err());
  }

  #[test]
  fn add_track_to_native_queue_rejects_an_apple_music_track() {
    let (tx, rx) = channel();
    let mut app = App::new(tx, UserConfig::new(), Some(SystemTime::now()));
    app.add_track_to_native_queue(queue_track(Some("applemusic:0123456789ABCDEF"), "Song"));
    assert!(app.native_queue.is_empty());
    assert_eq!(
      app.status_message(),
      Some(crate::core::queue::APPLE_MUSIC_QUEUE_UNSUPPORTED)
    );
    // Never handed to the Spotify Web-API queue either.
    assert!(rx.try_recv().is_err());
  }

  #[test]
  fn add_track_to_native_queue_spotify_no_context_pushes_natively() {
    let (tx, rx) = channel();
    let mut app = App::new(tx, UserConfig::new(), Some(SystemTime::now()));
    // No playback context => not external => queue natively (Spotify tracks play
    // via native streaming).
    app.add_track_to_native_queue(queue_track(Some("spotify:track:abc"), "Spotify Song"));
    assert_eq!(app.native_queue.len(), 1);
    assert!(rx.try_recv().is_err());
  }

  #[test]
  fn add_track_to_native_queue_spotify_external_device_dispatches_web_api() {
    let (tx, rx) = channel();
    let mut app = App::new(tx, UserConfig::new(), Some(SystemTime::now()));
    // A Spotify context with no native streaming device reads as external.
    app.current_playback_context = Some(make_external_context());
    app.add_track_to_native_queue(queue_track(Some("spotify:track:abc"), "Spotify Song"));
    // Routed to the Web-API queue; nothing pushed to the native queue.
    assert!(app.native_queue.is_empty());
    match rx.recv().unwrap() {
      IoEvent::AddItemToQueue(uri) => assert_eq!(uri, "spotify:track:abc"),
      _ => panic!("expected AddItemToQueue dispatch"),
    }
  }

  /// The Spirc self-advance guard compares bare ids: the queued track's own
  /// `TrackChanged` (normalized at the event boundary) reads as confirmation,
  /// not as Spirc fighting back. (Comparing against the full URI reissued every
  /// queued track up to the retry budget, restarting it from position 0.)
  #[cfg(feature = "streaming")]
  #[test]
  fn queue_guard_confirms_queued_track_from_normalized_event_id() {
    use crate::infra::queue::QueueNowPlaying;
    let (tx, _rx) = channel();
    let mut app = App::new(tx, UserConfig::new(), Some(SystemTime::now()));
    app.queue_now = Some(QueueNowPlaying::Spotify {
      track: queue_track(Some("spotify:track:queued"), "Queued"),
    });

    let playing_uri = "spotify:track:queued".to_string();
    assert_eq!(
      app.spotify_queue_guard_reload_uri(base62_id_of(&playing_uri)),
      None,
      "the queued track's own TrackChanged must not trigger a reload"
    );
  }

  /// When the queued Spotify track ends, the slot must be cleared *before* the
  /// advance is dispatched — a stale slot lets the Spirc self-advance guard
  /// reissue the finished track over the next item's download window (heard as
  /// "the Spotify song keeps playing while the YouTube track downloads").
  #[cfg(feature = "streaming")]
  #[test]
  fn spotify_slot_end_clears_slot_before_advancing() {
    use crate::infra::queue::QueueNowPlaying;
    let (tx, rx) = channel();
    let mut app = App::new(tx, UserConfig::new(), Some(SystemTime::now()));
    app.queue_now = Some(QueueNowPlaying::Spotify {
      track: queue_track(Some("spotify:track:queued"), "Queued"),
    });
    app.spotify_queue_guard_reloads = 1;

    assert!(app.handle_native_spotify_track_end());

    assert!(!app.queue_owns_playback(), "the ended slot is cleared");
    assert_eq!(app.spotify_queue_guard_reloads, 0);
    assert!(
      app
        .spotify_queue_guard_reload_uri("some-other-track-id")
        .is_none(),
      "an empty slot must never reissue the finished track"
    );
    assert!(matches!(rx.recv().unwrap(), IoEvent::AdvanceNativeQueue));
  }

  #[cfg(feature = "streaming")]
  #[test]
  fn a_decoded_owner_survives_a_stray_end_of_track() {
    let (tx, rx) = channel();
    let mut app = App::new(tx, UserConfig::new(), Some(SystemTime::now()));
    app
      .native_queue
      .push(queue_track(Some("spotify:track:next"), "Next"));
    app.claim_decoded_sink(Source::Qobuz);

    assert!(app.handle_native_spotify_track_end());

    assert!(app.queue_suspended.is_none());
    assert!(rx.try_recv().is_err());
  }

  /// #708: hand playback to a phone while a queued Spotify track plays over a
  /// suspended playlist, then pick spotatui again. The transfer's Playing
  /// event must not be re-paused.
  #[cfg(feature = "streaming")]
  #[test]
  fn playback_handed_back_after_a_handoff_mid_queue_is_not_re_paused() {
    use crate::core::queue::SuspendedContext;
    use crate::infra::queue::QueueNowPlaying;
    let (tx, _rx) = channel();
    let mut app = App::new(tx, UserConfig::new(), Some(SystemTime::now()));
    app.queue_suspended = Some(SuspendedContext::Spotify {
      context_uri: Some("spotify:playlist:ctx".to_string()),
      resume_track_uri: Some("spotify:track:ctx".to_string()),
    });
    app.queue_now = Some(QueueNowPlaying::Spotify {
      track: queue_track(Some("spotify:track:queued"), "Queued"),
    });
    assert!(
      !app.librespot_playing_is_stray(),
      "the queued track itself plays"
    );

    app.forget_queue_slot_after_handoff();

    assert!(
      !app.librespot_playing_is_stray(),
      "the transferred track would be re-paused on every Playing event"
    );
  }

  #[test]
  fn queue_next_goes_before_what_is_queued_and_the_add_goes_after() {
    let (tx, _rx) = channel();
    let mut app = App::new(tx, UserConfig::new(), None);
    let uri = |t: &TrackInfo| t.uri.clone().unwrap_or_default();
    assert!(app.add_track_to_native_queue(queue_track(Some("file:///a.mp3"), "A")));
    assert!(app.queue_next(queue_track(Some("file:///b.mp3"), "B")));
    assert!(app.add_track_to_native_queue(queue_track(Some("file:///c.mp3"), "C")));
    assert!(app.queue_next(queue_track(Some("file:///d.mp3"), "D")));
    let order: Vec<String> = app.native_queue.iter().map(uri).collect();
    assert_eq!(
      order,
      [
        "file:///d.mp3",
        "file:///b.mp3",
        "file:///a.mp3",
        "file:///c.mp3"
      ]
    );
  }

  #[test]
  fn queue_next_refuses_a_track_without_a_uri() {
    let (tx, _rx) = channel();
    let mut app = App::new(tx, UserConfig::new(), None);
    assert!(!app.queue_next(queue_track(None, "Nameless")));
    assert!(app.native_queue.is_empty());
  }

  fn track_entry(uri: &str) -> PlayableInfo {
    PlayableInfo::Track(crate::core::test_helpers::queued_track(uri, uri))
  }

  #[test]
  fn a_track_change_pops_the_queue_through_the_new_track_and_the_manual_count_with_it() {
    let mut queue = vec![
      track_entry("u:1"),
      track_entry("u:2"),
      track_entry("u:3"),
      track_entry("u:4"),
    ];
    let mut manual = 1;
    assert!(shift_queue_to(&mut queue, &mut manual, "u:2"));
    assert_eq!(queue.len(), 2);
    assert_eq!(playable_uri(&queue[0]), Some("u:3"));
    assert_eq!(manual, 0);
    let mut manual = 3;
    assert!(shift_queue_to(&mut queue, &mut manual, "u:3"));
    assert_eq!(manual, 2);
  }

  #[test]
  fn a_track_far_down_or_unknown_leaves_the_queue_for_the_fetch() {
    let mut queue: Vec<_> = (0..9).map(|i| track_entry(&format!("u:{i}"))).collect();
    let mut manual = 0;
    assert!(!shift_queue_to(&mut queue, &mut manual, "u:7"));
    assert!(!shift_queue_to(&mut queue, &mut manual, "u:x"));
    assert_eq!(queue.len(), 9);
  }

  #[test]
  fn a_fetch_naming_another_track_than_soloist_reports_is_stale() {
    assert!(queue_fetch_is_stale(Some("u:1"), Some("u:2")));
    assert!(!queue_fetch_is_stale(Some("u:2"), Some("u:2")));
    assert!(!queue_fetch_is_stale(None, Some("u:2")));
    assert!(!queue_fetch_is_stale(Some("u:1"), None));
  }

  #[test]
  fn the_recent_played_tracks_keep_the_last_few_without_duplicates() {
    let mut app = App::default();
    for i in 0..(RECENT_PLAYED_KEEP + 3) {
      app.remember_played_track(crate::core::test_helpers::queued_track(
        &format!("u:{i}"),
        "n",
      ));
    }
    assert!(app.recent_played_track("u:0").is_none());
    assert!(app.recent_played_track("u:3").is_some());
    let last = format!("u:{}", RECENT_PLAYED_KEEP + 2);
    app.remember_played_track(crate::core::test_helpers::queued_track(&last, "n2"));
    assert_eq!(app.recent_played.len(), RECENT_PLAYED_KEEP);
    assert_eq!(
      app.recent_played_track(&last).map(|t| t.name),
      Some("n2".to_string())
    );
  }

  #[cfg(feature = "streaming")]
  fn app_with_native_play_intent() -> App {
    let (tx, _rx) = channel();
    let mut app = App::new(tx, UserConfig::new(), Some(SystemTime::now()));
    app.record_native_playback_request(
      None,
      Some(vec!["spotify:track:ctx".to_string()]),
      Some(0),
      true,
      false,
      RepeatState::Off,
    );
    app
  }

  #[cfg(feature = "streaming")]
  #[test]
  fn a_finished_spotify_queue_slot_clears_the_native_play_intent() {
    use crate::infra::queue::QueueNowPlaying;
    let mut app = app_with_native_play_intent();
    app.queue_now = Some(QueueNowPlaying::Spotify {
      track: queue_track(Some("spotify:track:queued"), "Queued"),
    });

    assert!(app.handle_native_spotify_track_end());

    assert!(
      !app
        .native_playback_recovery
        .as_ref()
        .unwrap()
        .desired_playing
    );
  }

  #[cfg(feature = "streaming")]
  #[test]
  fn a_context_end_with_items_waiting_clears_the_native_play_intent() {
    let mut app = app_with_native_play_intent();
    app
      .native_queue
      .push(queue_track(Some("spotify:track:next"), "Next"));

    assert!(app.handle_native_spotify_track_end());

    assert!(app.queue_suspended.is_some());
    assert!(
      !app
        .native_playback_recovery
        .as_ref()
        .unwrap()
        .desired_playing
    );
  }

  /// The Spirc self-advance guard reissues the queued track only when Spirc has
  /// switched away from it, and only within its bounded retry budget.
  #[cfg(feature = "streaming")]
  #[test]
  fn spotify_queue_guard_reissues_only_on_mismatch_and_within_budget() {
    use crate::infra::queue::QueueNowPlaying;
    let (tx, _rx) = channel();
    let mut app = App::new(tx, UserConfig::new(), Some(SystemTime::now()));
    app.queue_now = Some(QueueNowPlaying::Spotify {
      track: queue_track(Some("spotify:track:queued"), "Queued"),
    });

    // Same track (base62 id): no reissue, budget stays clear.
    assert_eq!(app.spotify_queue_guard_reload_uri("queued"), None);
    assert_eq!(app.spotify_queue_guard_reloads, 0);

    // Spirc switched away: reissue our track, up to the cap, then stop.
    assert_eq!(
      app.spotify_queue_guard_reload_uri("other").as_deref(),
      Some("spotify:track:queued")
    );
    assert_eq!(
      app.spotify_queue_guard_reload_uri("other").as_deref(),
      Some("spotify:track:queued")
    );
    assert_eq!(app.spotify_queue_guard_reload_uri("other"), None);
    assert_eq!(app.spotify_queue_guard_reloads, 2);

    // The queued track being confirmed playing again resets the budget.
    assert_eq!(app.spotify_queue_guard_reload_uri("queued"), None);
    assert_eq!(app.spotify_queue_guard_reloads, 0);
  }
}
