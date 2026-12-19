use super::*;

/// A context (a playlist) the user asked to move to once the playing track and everything queued
/// are done. One at a time: a later request replaces it.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingSwitch {
  pub uri: String,
  pub name: String,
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
  /// Asks for the switch; replaces an earlier request. Refused (false) for a uri that is no
  /// playlist or album.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn request_context_switch(&mut self, uri: String, name: String) -> bool {
    if self.party_guest_refuses("Playing a list next") {
      return false;
    }
    if !is_switchable(&uri) {
      return false;
    }
    self.context_switch = Some(PendingSwitch { uri, name });
    self.note_context_switch_changed();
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

  /// Starts the pending context from its first track and clears the switch. The current shuffle
  /// setting applies, as for any context start.
  pub(super) fn start_pending_context_switch(&mut self) {
    let Some(switch) = self.context_switch.take() else {
      return;
    };
    self.note_context_switch_changed();
    self.start_playback_context(switch.uri, None);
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
    app.queue_start_muted_until = None;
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
}
