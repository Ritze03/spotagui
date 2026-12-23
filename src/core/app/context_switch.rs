use super::*;

/// The Liked Songs and Local files targets of a switch (no context of their own).
#[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
pub const LIKED_TARGET: &str = "spotify:collection:tracks";
#[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
pub const LOCAL_TARGET: &str = "local:files";

/// How a pending switch starts its target: what the target's own Play button sends.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
pub enum SwitchStart {
  /// A playlist or album in its own order. A playlist goes through the mixed start, so its
  /// local songs play too.
  Context,
  /// A playlist with local songs, in the order its page shows.
  Mixed(MixedPlay),
  /// A sorted or filtered list, or the Liked Songs, with the rows still loading.
  Sorted(Box<SortedStart>, Option<ListRest>),
  /// The Local files list.
  Uris(Vec<String>, Option<usize>),
}

/// A list the user asked to move to once the playing track and everything queued are done. One
/// at a time: a later request replaces it.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingSwitch {
  pub uri: String,
  pub name: String,
  pub start: SwitchStart,
  /// The first songs the target will play, for the Queue tab; empty until they are known.
  pub preview: Vec<TrackInfo>,
}

/// Whether a track change starts the pending switch: one waits, the own queue held nothing when
/// the track began (so the track is the old context's continuation, not a queued entry), the
/// start is not one spotagui asked for itself, and a track played before (not a first start).
pub fn fires(pending: bool, queue_was_empty: bool, muted: bool, was_playing: bool) -> bool {
  pending && queue_was_empty && !muted && was_playing
}

/// Spotify contexts a switch can go to: a playlist or an album.
pub fn is_switchable(uri: &str) -> bool {
  uri.starts_with("spotify:playlist:") || uri.starts_with("spotify:album:")
}

/// "Switch context to playlist": lets the playing track and the own queue finish, then starts the
/// other context from its first track.
///
/// Why: "When im in a playlist, i should be able to right click another playlist and then 'Switch
/// context to playlist', which switches to the other playlist, while letting the current song and
/// queue finish before." (user, 2026-12-05). The start is a normal context start at the first
/// boundary where the old context's continuation would play (a short cut of its first moment, the
/// trade-off the corrective start already makes); Spotify's player has no way to swap only the
/// continuation without it.
impl App {
  /// Asks for a switch to a playlist or album in its own order; replaces an earlier request.
  /// Refused (false) for a uri that is neither.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn request_context_switch(&mut self, uri: String, name: String) -> bool {
    self.request_switch(uri, name, SwitchStart::Context, Vec::new())
  }

  /// [`App::request_context_switch`] with the target's own way to start, and the songs the window
  /// holds of it (`preview`).
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn request_switch(
    &mut self,
    uri: String,
    name: String,
    start: SwitchStart,
    preview: Vec<TrackInfo>,
  ) -> bool {
    if self.party_guest_refuses("Playing a list next") {
      // The window showed it at the click: publish the queue without it.
      self.display_revisions.bump(DisplayDomain::Queue);
      return false;
    }
    if start == SwitchStart::Context {
      if !is_switchable(&uri) {
        return false;
      }
      // The order of a playlist that may hold local songs is read now, not at the boundary.
      self.mixed_prefetch_order(&uri);
    }
    self.context_switch = Some(PendingSwitch {
      uri,
      name,
      start,
      preview,
    });
    self.note_context_switch_changed();
    true
  }

  /// Reads the first songs of a pending playlist or album the window brought none of.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn request_switch_preview(&mut self) {
    let wanted = self
      .context_switch
      .as_ref()
      .filter(|switch| switch.preview.is_empty() && is_switchable(&switch.uri))
      .map(|switch| switch.uri.clone());
    if let Some(uri) = wanted.filter(|_| self.spotify_connected) {
      self.dispatch_without_spinner(IoEvent::GetSwitchPreview(uri));
    }
  }

  /// The songs of the pending target, read in the background. Dropped when another switch (or
  /// none) waits by now, or the window had brought songs itself.
  pub(crate) fn set_switch_preview(&mut self, uri: &str, mut tracks: Vec<TrackInfo>) {
    let Some(switch) = self.context_switch.as_mut() else {
      return;
    };
    if switch.uri != uri || !switch.preview.is_empty() {
      return;
    }
    tracks.truncate(SORTED_PREVIEW_MAX);
    switch.preview = tracks;
    self.note_context_switch_changed();
  }

  /// Whether the pending target will be shuffled, so no order of it can be shown yet.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn context_switch_shuffled(&self) -> bool {
    match self.context_switch.as_ref().map(|switch| &switch.start) {
      Some(SwitchStart::Uris(..)) => self.decoded_shuffle,
      Some(_) => self.mixed_shuffle_now(),
      None => false,
    }
  }

  /// Next, with nothing queued before the pending target: it starts now. Returns whether it did.
  pub(super) fn switch_on_next(&mut self) -> bool {
    if self.context_switch.is_none() || !self.native_queue.is_empty() || self.queue_owns_playback()
    {
      return false;
    }
    self.start_pending_context_switch();
    true
  }

  /// Drops the pending switch. Returns whether there was one.
  pub fn cancel_context_switch(&mut self) -> bool {
    let had = self.context_switch.take().is_some();
    if had {
      self.note_context_switch_changed();
    }
    had
  }

  /// The pending switch, for the window's Queue tab.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn pending_context_switch(&self) -> Option<&PendingSwitch> {
    self.context_switch.as_ref()
  }

  fn note_context_switch_changed(&mut self) {
    self
      .plugin_data_generations
      .bump(crate::core::app::PluginDataKind::Queue);
    self.display_revisions.bump(DisplayDomain::Queue);
  }

  /// Starts the pending target and clears the switch, as its Play button starts it (the current
  /// shuffle setting applies).
  pub(crate) fn start_pending_context_switch(&mut self) {
    let Some(switch) = self.context_switch.take() else {
      return;
    };
    self.note_context_switch_changed();
    match switch.start {
      // Only a playlist known to hold local songs: any other order would have to be read first,
      // and the old list would play on meanwhile.
      SwitchStart::Context if self.mixed_knows_local(&switch.uri) => self.mixed_play(MixedPlay {
        playlist: switch.uri,
        order: None,
        shown: None,
        shuffle: None,
        target: MixedTarget::First,
      }),
      SwitchStart::Context => self.start_playback_context(switch.uri, None),
      SwitchStart::Mixed(play) => self.mixed_play(play),
      SwitchStart::Sorted(start, rest) => {
        self.sorted_play(*start);
        if let Some(rest) = rest {
          self.sorted_expect_rest(rest);
        }
      }
      SwitchStart::Uris(uris, offset) => self.start_playback_uris(uris, offset),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::app::test_support::session_free_app;
  use crate::core::test_helpers::queued_track;

  const OLD: &str = "spotify:track:old";

  fn app_with_switch() -> (App, std::sync::mpsc::Receiver<IoEvent>) {
    let (mut app, rx) = session_free_app();
    app.spotify_connected = true;
    app.enable_queue_delegation();
    assert!(app.request_context_switch("spotify:playlist:next".into(), "Next".into()));
    (app, rx)
  }

  fn started(rx: &std::sync::mpsc::Receiver<IoEvent>) -> bool {
    std::iter::from_fn(|| rx.try_recv().ok()).any(|event| {
      matches!(event, IoEvent::StartPlayback(Some(c), None, None) if c == "spotify:playlist:next")
    })
  }

  #[test]
  fn fires_only_with_everything_met() {
    assert!(fires(true, true, false, true));
    assert!(!fires(false, true, false, true));
    assert!(!fires(true, false, false, true));
    assert!(!fires(true, true, true, true));
    assert!(!fires(true, true, false, false));
  }

  #[test]
  fn only_playlists_and_albums_are_switchable() {
    assert!(is_switchable("spotify:playlist:x"));
    assert!(is_switchable("spotify:album:x"));
    assert!(!is_switchable("spotify:artist:x"));
    assert!(!is_switchable("file:///x"));
  }

  #[test]
  fn the_switch_starts_at_the_boundary_once_the_queue_is_empty() {
    let (mut app, rx) = app_with_switch();
    app.queue_track_started(OLD, true);
    assert!(started(&rx));
    assert!(app.pending_context_switch().is_none());
  }

  #[test]
  fn nothing_starts_before_a_boundary() {
    let (app, rx) = app_with_switch();
    assert!(!started(&rx));
    assert!(app.pending_context_switch().is_some());
  }

  #[test]
  fn a_queued_entry_plays_before_the_switch() {
    let (mut app, rx) = app_with_switch();
    app
      .native_queue
      .push(queued_track("spotify:track:q", "spotify:track:q"));
    // The queued entry starts: it is popped, the switch waits.
    app.queue_track_started("spotify:track:q", true);
    assert!(!started(&rx));
    assert!(app.native_queue.is_empty());
    assert!(app.pending_context_switch().is_some());
    // The next boundary is the old continuation: now it fires.
    app.queue_time_passes();
    app.queue_track_started(OLD, true);
    assert!(started(&rx));
    assert!(app.pending_context_switch().is_none());
  }

  #[test]
  fn a_second_request_replaces_the_first() {
    let (mut app, _rx) = app_with_switch();
    app.request_context_switch("spotify:playlist:other".into(), "Other".into());
    assert_eq!(
      app.pending_context_switch().map(|s| s.uri.as_str()),
      Some("spotify:playlist:other")
    );
  }

  #[test]
  fn playing_something_by_hand_cancels_it() {
    let (mut app, _rx) = app_with_switch();
    app.dispatch(IoEvent::StartPlayback(
      Some("spotify:playlist:manual".into()),
      None,
      None,
    ));
    assert!(app.pending_context_switch().is_none());
  }

  #[test]
  fn the_corrective_start_keeps_the_switch() {
    let (mut app, _rx) = app_with_switch();
    app
      .native_queue
      .push(queued_track("spotify:track:q", "spotify:track:q"));
    app.queue_track_started(OLD, true);
    assert!(app.pending_context_switch().is_some());
  }

  #[test]
  fn a_second_boundary_does_not_start_twice() {
    let (mut app, rx) = app_with_switch();
    app.queue_track_started(OLD, true);
    app.queue_track_started("spotify:track:later", true);
    let count = std::iter::from_fn(|| rx.try_recv().ok())
      .filter(|e| matches!(e, IoEvent::StartPlayback(Some(_), None, None)))
      .count();
    assert_eq!(count, 1);
  }

  fn track(name: &str) -> TrackInfo {
    queued_track(&format!("spotify:track:{name}"), name)
  }

  fn requested(start: SwitchStart, uri: &str) -> (App, std::sync::mpsc::Receiver<IoEvent>) {
    let (mut app, rx) = session_free_app();
    app.spotify_connected = true;
    app.enable_queue_delegation();
    assert!(app.request_switch(uri.into(), "T".into(), start, Vec::new()));
    (app, rx)
  }

  #[test]
  fn a_sorted_target_starts_as_its_page_plays_it() {
    let list = SortedStart {
      context: None,
      tracks: vec![track("b"), track("a")],
      offset: 0,
      sort: None,
      controlled: false,
    };
    let (mut app, rx) = requested(SwitchStart::Sorted(Box::new(list), None), LIKED_TARGET);
    app.queue_track_started(OLD, true);
    let first = std::iter::from_fn(|| rx.try_recv().ok()).find_map(|event| match event {
      IoEvent::StartPlayback(None, Some(uris), _) => uris.first().cloned(),
      _ => None,
    });
    assert_eq!(first.as_deref(), Some("spotify:track:b"));
    assert!(app.sorted_runs() && app.pending_context_switch().is_none());
  }

  #[test]
  fn a_local_files_target_starts_its_songs() {
    let start = SwitchStart::Uris(vec!["file:///m/a.mp3".into()], Some(0));
    let (mut app, rx) = requested(start, LOCAL_TARGET);
    app.next_track();
    assert!(
      std::iter::from_fn(|| rx.try_recv().ok()).any(|event| matches!(
        event,
        IoEvent::StartPlayback(None, Some(uris), Some(0)) if uris == ["file:///m/a.mp3"]
      ))
    );
  }

  #[test]
  fn next_while_a_song_file_plays_starts_the_switch_and_the_queue_still_goes_first() {
    let (mut app, rx) = requested(SwitchStart::Context, "spotify:album:n");
    app.claim_decoded_sink(crate::core::source::Source::Local);
    app.native_queue.push(track("q"));
    app.next_track();
    assert!(app.pending_context_switch().is_some(), "the queue first");
    app.native_queue.clear();
    while rx.try_recv().is_ok() {}
    app.next_track();
    assert!(matches!(
      rx.try_recv(),
      Ok(IoEvent::StartPlayback(Some(context), None, None)) if context == "spotify:album:n"
    ));
  }

  #[test]
  fn the_window_is_sent_a_read_only_for_a_target_it_brought_no_songs_of() {
    let (mut app, rx) = requested(SwitchStart::Context, "spotify:playlist:p");
    app.request_switch_preview();
    assert!(matches!(
      rx.try_recv(),
      Ok(IoEvent::GetSwitchPreview(uri)) if uri == "spotify:playlist:p"
    ));
    app.set_switch_preview("spotify:playlist:other", vec![track("x")]);
    assert!(app.pending_context_switch().unwrap().preview.is_empty());
    app.set_switch_preview("spotify:playlist:p", vec![track("y")]);
    app.request_switch_preview();
    assert!(rx.try_recv().is_err());
    assert_eq!(app.pending_context_switch().unwrap().preview.len(), 1);
  }
}
