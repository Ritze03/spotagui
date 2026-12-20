use super::context_switch;
use super::*;
use crate::core::queue_plan::{self, Fix, Started};

/// A push is not compared against the cluster for this long: it has not echoed yet.
const PUSH_SETTLE: Duration = Duration::from_secs(3);
/// A start spotagui asked for makes the next track change no divergence for this long.
const START_MUTE: Duration = Duration::from_secs(12);
/// Pushes in a row the cluster may refuse to take over before the reconcile step gives up
/// (an edit or a track change starts it again).
const PUSH_RETRIES: u8 = 2;

/// The app-owned queue: `App::native_queue` is the master copy and lives only in spotagui.
/// Spotify's Connect queue (librespot's or Soloist's) is handed at most ONE entry, the head when
/// it is a Spotify track, so the playing context stays and the change is gapless. Decisions are
/// the pure functions of `core/queue_plan.rs`.
///
/// Why: "I can see that it tries to move the queue around, but it doesn't manage to actually
/// reorder it ... the best thing we can do is just have our own fake queue, but still watch for
/// the queue on like if a phone, for example, adds a song, we can still pick that up, remove it
/// from the Spotify queue, and add it to the queue in Spota GUI. But that means that queue edits
/// aren't possible, but that's fine" (user, 2026-12-06).
impl App {
  /// The window hands the leading Spotify run of the own queue to Spotify's queue from now on.
  /// Not called by the terminal frontend, whose queue keeps its suspend/resume behaviour.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn enable_queue_delegation(&mut self) {
    self.queue_delegation = true;
  }

  /// Whether the own queue's Spotify run goes through Spotify's queue now: asked for, and a
  /// Spotify player (librespot or Soloist) is the owner and can take it.
  pub(crate) fn queue_delegating(&self) -> bool {
    self.queue_delegation && self.spotify_queue_is_editable()
  }

  /// The uris handed to Spotify's queue: the own queue's head when it is a Spotify track (at most
  /// one). Empty unless delegation is asked for.
  pub fn delegated_queue_uris(&self) -> Vec<String> {
    if !self.queue_delegation {
      return Vec::new();
    }
    // A list spotagui controls hands its one next song when the own queue holds nothing.
    if self.native_queue.is_empty() {
      return self.sorted_handed_next().into_iter().collect();
    }
    let prefix = queue_plan::handed_count(&self.native_queue);
    self.native_queue[..prefix]
      .iter()
      .filter_map(|track| track.uri.clone())
      .collect()
  }

  /// Whether the next entry of the own queue is one Spotify's player plays by itself, so the
  /// end of a context track must not suspend the context.
  pub(crate) fn queue_head_is_delegated(&self) -> bool {
    self.queue_delegating() && queue_plan::handed_count(&self.native_queue) > 0
  }

  /// The own queue changed by hand: the push goes out with the next tick.
  pub(super) fn note_user_queue_edit(&mut self) {
    self.queue_push_pending = true;
    self.queue_push_retries = 0;
  }

  /// Sends the wanted push, once per tick however many edits came. Called by the driver.
  pub fn flush_user_queue(&mut self) {
    if !std::mem::take(&mut self.queue_push_pending) {
      return;
    }
    if !self.queue_delegating() {
      return;
    }
    let uris = self.delegated_queue_uris();
    if uris.is_empty() && self.queue_pushed.is_empty() {
      return;
    }
    // An edit that leaves the head alone (an add at the end) changes nothing for Spotify; a
    // reconcile retry (`queue_push_retries > 0`) sends again.
    if uris == self.queue_pushed && self.queue_push_retries == 0 {
      return;
    }
    self.queue_pushed = uris.clone();
    self.queue_push_settle_until = Some(Instant::now() + PUSH_SETTLE);
    self.dispatch(IoEvent::SetUserQueue(uris));
  }

  /// Play next: puts `tracks` in front of the own queue, keeping their order (a later press
  /// plays before an earlier one). Returns how many were queued.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn queue_next_many(&mut self, tracks: Vec<TrackInfo>) -> usize {
    // A party guest sends the whole selection as one request.
    if self.party_guest_ask(GuestAsk::Queue {
      uris: tracks
        .iter()
        .filter_map(|track| track.uri.clone())
        .collect(),
      front: true,
    }) {
      return 0;
    }
    let mut queued = 0;
    // Last to first at the front: the selection ends up in row order.
    for track in tracks.into_iter().rev() {
      if self.queue_next(track) {
        queued += 1;
      }
    }
    queued
  }

  /// A track change was seen (`uri` plays now; `was_playing` when another track played before).
  /// Pops what was played off the own queue; when something else than the expected entry started
  /// at a boundary (the engine dropped the queue, skipped wrong, or went its own way), starts the
  /// right track ourselves, accepting a short cut. Never trusts Spotify's queue as truth.
  pub fn queue_track_started(&mut self, uri: &str, was_playing: bool) {
    if !self.queue_delegation || self.queue_owns_playback() {
      return;
    }
    let muted = self
      .queue_start_muted_until
      .take()
      .is_some_and(|until| until > Instant::now())
      || self.party_pick_settles();
    self.queue_push_retries = 0;
    let queued = self.delegated_queue_uris();
    let queue_was_empty = self.native_queue.is_empty();
    // The handed song is a controlled list's next, not an own queue entry: the list's session
    // judges it (and hands the one after); nothing is popped or corrected here.
    let queued = if queue_was_empty { Vec::new() } else { queued };
    if queue_was_empty && !self.queue_pushed.is_empty() {
      self.queue_pushed.retain(|pushed| pushed != uri);
      self.queue_push_pending = true;
    }
    match queue_plan::check_started(&queued, uri, muted) {
      Started::Nothing => {}
      Started::Pop(at) => {
        // Only the played entry leaves: an out-of-order start must not drop the ones before it.
        self.native_queue.remove(at);
        if let Some(pos) = self.queue_pushed.iter().position(|u| u == uri) {
          self.queue_pushed.remove(pos);
        }
        // The next head goes to Spotify now (nothing when the queue is empty).
        self.queue_push_pending = true;
        // A mixed playlist keeps its place while the queued song plays.
        self.mixed_note_queued_start(uri);
        #[cfg(feature = "ai-dj")]
        self.dj.reset_refill_backoff();
        self
          .plugin_data_generations
          .bump(crate::core::app::PluginDataKind::Queue);
      }
      Started::Correct => {
        if was_playing && self.queue_delegating() {
          crate::core::skip_trace::note("own queue: corrective start", Some(uri));
          self.start_queue_head(uri);
        }
      }
    }
    if context_switch::fires(
      self.context_switch.is_some(),
      queue_was_empty,
      muted,
      was_playing,
    ) {
      self.start_pending_context_switch();
    }
  }

  /// Starts the first entry of the own queue now (a jump to a queue row, or the correction of a
  /// wrong start): that track plus the context's continuation as one `PlayUris` list, because
  /// Spotify's player holds no way to start a single track and keep its context. The rest of the
  /// own queue reaches Spotify's queue by the push that follows. `avoid` is the uri that must not
  /// come again in the continuation (the wrong track that started).
  pub(super) fn start_queue_head(&mut self, avoid: &str) {
    let queued = self.delegated_queue_uris();
    let Some(head) = queued.first() else {
      return;
    };
    let continuation: Vec<String> = self
      .queue
      .as_ref()
      .map(|state| {
        state
          .queue
          .iter()
          .skip(self.queue_manual_count)
          .filter_map(|item| match item {
            PlayableInfo::Track(t) => t.uri.clone(),
            PlayableInfo::Episode(_) => None,
          })
          .filter(|uri| uri != avoid && uri != head)
          .collect()
      })
      .unwrap_or_default();
    let uris = queue_plan::correction_uris(&queued[..1], &continuation);
    self.queue_start_muted_until = Some(Instant::now() + START_MUTE);
    // Our own start is no hand-made one: it must not cancel a pending context switch.
    let pending = self.context_switch.take();
    let own = self.mixed_enter_own();
    self.dispatch(IoEvent::StartPlayback(None, Some(uris), Some(0)));
    self.mixed_leave_own(own);
    self.context_switch = pending;
    // The new context dropped the cluster's queue group: hand the next head once it settles.
    self.queue_pushed.clear();
    self.queue_push_pending = true;
  }

  /// The own queue's Spotify song `uri` is due (it was taken off the queue) while no librespot
  /// player exists to play it in the queue slot: the window under Soloist, after a song file
  /// ended. It starts as an ordinary start of that one song; the own queue's next is handed to
  /// the player after it. `false` (nothing done) outside the window's own queue or without
  /// Soloist, where the queue slot's old path answers.
  ///
  /// Why: the queue slot needs librespot, so under Soloist a song queued while a file played was
  /// skipped with "Native streaming isn't connected" at the file's end.
  #[cfg_attr(not(feature = "streaming"), allow(dead_code))]
  pub(crate) fn queue_start_on_soloist(&mut self, uri: &str, soloist: bool) -> bool {
    if !self.queue_delegation || !soloist {
      return false;
    }
    log::info!("queued {uri} starts on Soloist (no queue slot without librespot)");
    self.queue_start_muted_until = Some(Instant::now() + START_MUTE);
    let pending = self.context_switch.take();
    let own = self.mixed_enter_own();
    self.dispatch(IoEvent::StartPlayback(
      None,
      Some(vec![uri.to_owned()]),
      None,
    ));
    self.mixed_leave_own(own);
    self.context_switch = pending;
    self.queue_pushed.clear();
    self.queue_push_pending = true;
    true
  }

  /// A fetched Spotify queue is stored: compares its queue group with the handed head. An entry
  /// that is not ours (a phone added it) goes to the end of the own queue and the push that
  /// follows takes it out of Spotify's queue; a vanished head is handed again. Bounded, and
  /// silent while a hand-over has not echoed yet.
  pub(crate) fn reconcile_user_queue(&mut self) {
    if !self.queue_delegating() || self.queue_push_pending {
      return;
    }
    // While a guest follows its host, Spotify's queue holds the host's next song, not an own one.
    if self.party_parked_queue().is_some() {
      return;
    }
    if self
      .queue_push_settle_until
      .is_some_and(|until| until > Instant::now())
    {
      return;
    }
    let Some(state) = self.queue.as_ref() else {
      return;
    };
    // Nothing plays: there is no cluster queue to compare, a push would find no device.
    if state.currently_playing.is_none() {
      return;
    }
    let group: Vec<PlayableInfo> = state
      .queue
      .iter()
      .take(self.queue_manual_count.min(queue_plan::QUEUE_WINDOW))
      .cloned()
      .collect();
    let cluster: Vec<String> = group
      .iter()
      .map(|item| match item {
        PlayableInfo::Track(t) => t.uri.clone().unwrap_or_default(),
        PlayableInfo::Episode(e) => e.uri.clone().unwrap_or_default(),
      })
      .collect();
    let mut own: Vec<String> = self
      .native_queue
      .iter()
      .filter_map(|t| t.uri.clone())
      .collect();
    // A controlled list's earlier hand-over is a leftover too, never a phone's entry to import.
    own.extend(self.sorted_controlled_uris());
    let handed = self.delegated_queue_uris();
    match queue_plan::reconcile(&handed, &cluster, &own) {
      Fix::Nothing => self.queue_push_retries = 0,
      Fix::Push => {
        if self.queue_push_retries < PUSH_RETRIES {
          self.queue_push_retries += 1;
          self.queue_push_pending = true;
        }
      }
      Fix::Import(at) => {
        if self.queue_push_retries >= PUSH_RETRIES {
          return;
        }
        self.queue_push_retries += 1;
        for index in at {
          // An episode cannot join the own queue: it is only taken out of Spotify's.
          if let Some(PlayableInfo::Track(track)) = group.get(index) {
            self.native_queue.push(track.clone());
          }
        }
        self.queue_push_pending = true;
        self
          .plugin_data_generations
          .bump(crate::core::app::PluginDataKind::Queue);
      }
    }
  }

  /// Marks the next track change as one spotagui asked for (called from `dispatch`).
  pub(super) fn mute_queue_check_for(&mut self, event: &IoEvent) {
    self.party_log_start(event);
    self.party_note_start(event);
    // A start that is not spotagui's own ends a mixed playlist session.
    self.mixed_note_dispatch(event);
    // And one that is not a sorted list's own ends that list's session.
    self.sorted_note_dispatch(event);
    let starts = match event {
      IoEvent::StartPlayback(context, uris, _) => context.is_some() || uris.is_some(),
      IoEvent::PreviousTrack
      | IoEvent::ForcePreviousTrack
      | IoEvent::PlayQueueEntry(..)
      | IoEvent::ResumeSpotifyContext(..) => true,
      _ => false,
    };
    // Playing something else by hand drops the switch (`PlayQueueEntry` and previous stay in the
    // context, so they keep it).
    if matches!(event, IoEvent::StartPlayback(context, uris, _) if context.is_some() || uris.is_some())
      || matches!(event, IoEvent::ResumeSpotifyContext(..))
    {
      self.cancel_context_switch();
    }
    if starts && self.queue_delegation {
      self.queue_start_muted_until = Some(Instant::now() + START_MUTE);
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::app::test_support::session_free_app;
  use crate::core::test_helpers::queued_track;

  fn app_with_queue() -> (App, std::sync::mpsc::Receiver<IoEvent>) {
    let (mut app, rx) = session_free_app();
    app.spotify_connected = true;
    app.enable_queue_delegation();
    (app, rx)
  }

  fn spotify(uri: &str) -> TrackInfo {
    queued_track(uri, uri)
  }

  #[test]
  fn a_queued_song_after_a_file_starts_as_a_plain_start_under_soloist_only() {
    let (mut app, rx) = app_with_queue();
    assert!(!app.queue_start_on_soloist("spotify:track:a", false));
    assert!(
      rx.try_recv().is_err(),
      "librespot keeps its queue slot path"
    );
    assert!(app.queue_start_on_soloist("spotify:track:a", true));
    assert!(matches!(
      rx.try_recv(),
      Ok(IoEvent::StartPlayback(None, Some(uris), None)) if uris == ["spotify:track:a"]
    ));
    let (mut app, rx) = session_free_app();
    assert!(
      !app.queue_start_on_soloist("spotify:track:a", true),
      "without the own queue nothing changes"
    );
    assert!(rx.try_recv().is_err());
  }

  #[test]
  fn delegation_off_hands_nothing_over() {
    let mut app = App::default();
    app.native_queue.push(spotify("spotify:track:a"));
    assert!(app.delegated_queue_uris().is_empty());
  }

  #[test]
  fn only_the_head_is_handed_over() {
    let mut app = App::default();
    app.enable_queue_delegation();
    app.native_queue = vec![spotify("spotify:track:a"), spotify("spotify:track:b")];
    assert_eq!(app.delegated_queue_uris(), ["spotify:track:a"]);
    app.native_queue = vec![spotify("file:///x"), spotify("spotify:track:b")];
    assert!(app.delegated_queue_uris().is_empty());
  }

  #[test]
  fn the_expected_track_starting_leaves_the_own_queue_and_hands_the_next() {
    let (mut app, rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a"), spotify("spotify:track:b")];
    app.queue_pushed = vec!["spotify:track:a".into()];
    app.queue_track_started("spotify:track:a", true);
    assert_eq!(app.delegated_queue_uris(), ["spotify:track:b"]);
    assert!(app.queue_pushed.is_empty());
    app.flush_user_queue();
    assert!(matches!(
      rx.try_recv(),
      Ok(IoEvent::SetUserQueue(uris)) if uris == ["spotify:track:b"]
    ));
  }

  #[test]
  fn a_started_context_is_not_corrected_and_keeps_the_queue() {
    let mut app = App::default();
    app.enable_queue_delegation();
    app.native_queue = vec![spotify("spotify:track:a")];
    app.queue_start_muted_until = Some(Instant::now() + Duration::from_secs(5));
    app.queue_track_started("spotify:track:ctx", true);
    assert_eq!(app.native_queue.len(), 1);
  }

  #[test]
  fn play_next_of_a_selection_keeps_row_order() {
    let mut app = App::default();
    app.enable_queue_delegation();
    app.native_queue = vec![spotify("spotify:track:old")];
    // Without a Spotify owner the tracks still land in the own queue.
    app.queue_next_many(vec![spotify("spotify:track:a"), spotify("spotify:track:b")]);
    let order: Vec<_> = app
      .native_queue
      .iter()
      .filter_map(|t| t.uri.as_deref())
      .collect();
    assert_eq!(
      order,
      ["spotify:track:a", "spotify:track:b", "spotify:track:old"]
    );
  }

  #[test]
  fn no_push_goes_out_while_not_delegating() {
    let (mut app, rx) = session_free_app();
    app.enable_queue_delegation();
    app.native_queue = vec![spotify("spotify:track:a")];
    app.note_user_queue_edit();
    app.flush_user_queue();
    assert!(rx.try_recv().is_err());
  }

  fn cluster_with(app: &mut App, group: &[&str]) {
    app.queue = Some(QueueState {
      currently_playing: Some(PlayableInfo::Track(spotify("spotify:track:now"))),
      queue: group
        .iter()
        .map(|u| PlayableInfo::Track(spotify(u)))
        .chain([PlayableInfo::Track(spotify("spotify:track:ctx"))])
        .collect(),
    });
    app.set_queue_manual_count(group.len());
    app.queue_push_settle_until = None;
  }

  fn pushes(rx: &std::sync::mpsc::Receiver<IoEvent>) -> Vec<Vec<String>> {
    std::iter::from_fn(|| rx.try_recv().ok())
      .filter_map(|e| match e {
        IoEvent::SetUserQueue(uris) => Some(uris),
        _ => None,
      })
      .collect()
  }

  fn uri_list(app: &App) -> Vec<&str> {
    app
      .native_queue
      .iter()
      .filter_map(|t| t.uri.as_deref())
      .collect()
  }

  #[test]
  fn an_edit_hands_only_the_head_once_per_flush() {
    let (mut app, rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a"), spotify("spotify:track:b")];
    app.note_user_queue_edit();
    app.note_user_queue_edit();
    app.flush_user_queue();
    app.flush_user_queue();
    assert_eq!(pushes(&rx), [["spotify:track:a"]]);
  }

  #[test]
  fn an_edit_that_leaves_the_head_alone_sends_nothing() {
    let (mut app, rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a")];
    app.note_user_queue_edit();
    app.flush_user_queue();
    app.native_queue.push(spotify("spotify:track:y"));
    app.note_user_queue_edit();
    app.flush_user_queue();
    assert_eq!(pushes(&rx).len(), 1);
  }

  #[test]
  fn play_next_while_a_head_is_handed_swaps_the_handed_entry() {
    let (mut app, rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a")];
    app.note_user_queue_edit();
    app.flush_user_queue();
    app.queue_next(spotify("spotify:track:b"));
    app.flush_user_queue();
    assert_eq!(uri_list(&app), ["spotify:track:b", "spotify:track:a"]);
    // Replacing the group by [b] takes a out of Spotify's queue and hands b in one command.
    assert_eq!(pushes(&rx), [["spotify:track:a"], ["spotify:track:b"]]);
  }

  #[test]
  fn clearing_the_head_takes_it_out_of_spotifys_queue() {
    let (mut app, rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a")];
    app.note_user_queue_edit();
    app.flush_user_queue();
    app.native_queue.clear();
    app.note_user_queue_edit();
    app.flush_user_queue();
    let sent = pushes(&rx);
    assert_eq!(sent.len(), 2);
    assert!(sent[1].is_empty());
  }

  #[test]
  fn a_phones_track_goes_to_the_end_and_leaves_spotifys_queue() {
    let (mut app, rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a"), spotify("spotify:track:b")];
    app.queue_pushed = vec!["spotify:track:a".into()];
    cluster_with(&mut app, &["spotify:track:a", "spotify:track:phone"]);
    app.reconcile_user_queue();
    assert_eq!(
      uri_list(&app),
      ["spotify:track:a", "spotify:track:b", "spotify:track:phone"]
    );
    app.flush_user_queue();
    assert_eq!(pushes(&rx), [["spotify:track:a"]]);
  }

  #[test]
  fn our_own_handed_head_is_not_imported() {
    let (mut app, rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a")];
    app.queue_pushed = vec!["spotify:track:a".into()];
    cluster_with(&mut app, &["spotify:track:a"]);
    app.reconcile_user_queue();
    assert_eq!(app.native_queue.len(), 1);
    assert!(!app.queue_push_pending);
    assert!(pushes(&rx).is_empty());
  }

  #[test]
  fn imports_are_bounded_when_spotify_keeps_the_entry() {
    let (mut app, _rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a")];
    app.queue_pushed = vec!["spotify:track:a".into()];
    for _ in 0..6 {
      cluster_with(&mut app, &["spotify:track:a", "spotify:track:phone"]);
      app.reconcile_user_queue();
      app.flush_user_queue();
    }
    assert!(app.native_queue.len() <= 1 + PUSH_RETRIES as usize);
  }

  #[test]
  fn a_vanished_head_is_handed_again_a_bounded_number_of_times() {
    let (mut app, rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a")];
    app.queue_pushed = vec!["spotify:track:a".into()];
    for _ in 0..5 {
      cluster_with(&mut app, &[]);
      app.reconcile_user_queue();
      app.flush_user_queue();
    }
    assert_eq!(pushes(&rx).len(), PUSH_RETRIES as usize);
  }

  #[test]
  fn a_stale_fetch_right_after_a_hand_over_is_ignored() {
    let (mut app, _rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a")];
    app.note_user_queue_edit();
    app.flush_user_queue();
    cluster_with(&mut app, &["spotify:track:z"]);
    app.queue_push_settle_until = Some(Instant::now() + Duration::from_secs(2));
    app.reconcile_user_queue();
    assert_eq!(app.native_queue.len(), 1);
  }

  #[test]
  fn the_old_head_echoed_after_play_next_is_not_imported() {
    let (mut app, _rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a")];
    app.note_user_queue_edit();
    app.flush_user_queue();
    app.queue_next(spotify("spotify:track:b"));
    app.flush_user_queue();
    cluster_with(&mut app, &["spotify:track:a"]);
    app.reconcile_user_queue();
    assert_eq!(app.native_queue.len(), 2);
  }

  #[test]
  fn a_wrong_start_at_a_boundary_is_corrected_with_the_head() {
    let (mut app, rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a"), spotify("spotify:track:b")];
    app.queue_pushed = vec!["spotify:track:a".into()];
    app.queue_track_started("spotify:track:ctx", true);
    assert!(matches!(
      rx.try_recv(),
      Ok(IoEvent::StartPlayback(None, Some(uris), Some(0))) if uris[0] == "spotify:track:a"
    ));
    assert!(app.queue_pushed.is_empty());
    assert_eq!(app.native_queue.len(), 2);
  }

  #[test]
  fn the_corrective_start_plays_the_head_then_the_continuation() {
    let (mut app, rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a"), spotify("spotify:track:b")];
    app.queue = Some(QueueState {
      currently_playing: None,
      queue: vec![
        PlayableInfo::Track(spotify("spotify:track:wrong")),
        PlayableInfo::Track(spotify("spotify:track:c")),
      ],
    });
    app.start_queue_head("spotify:track:wrong");
    match rx.try_recv() {
      Ok(IoEvent::StartPlayback(None, Some(uris), Some(0))) => {
        assert_eq!(uris, ["spotify:track:a", "spotify:track:c"]);
      }
      _ => panic!("expected a PlayUris start"),
    }
    assert!(app.queue_push_pending);
  }
}
