//! Pause, play, next, previous and seek under Soloist: sent to its socket at the press, past the
//! serial pump, and shown at once. Also the clock its reported position runs on.

use super::*;
use crate::infra::soloist::protocol::Command;
use crate::infra::soloist::SoloistLink;

/// How long after a pause a song that was still on its way is paused again when it starts.
const PAUSE_CATCHES_START: Duration = Duration::from_secs(4);
/// How long after its dispatch a start can still be on its way to Soloist.
const START_ON_ITS_WAY: Duration = Duration::from_secs(10);
/// Between the restart and the step back of a forced previous.
const SKIP_BACK_GAP: Duration = Duration::from_millis(500);
/// A wall clock this far off the running time means the machine slept.
const CLOCK_JUMP_MS: i64 = 3_000;
/// Soloist's previous restarts a song played past this long instead of going back.
const SOLOIST_RESTART_MS: u64 = 3_000;

/// Whether a forced previous on Soloist needs the second skip: the first only restarts a song
/// played for 3 s or more, the second then goes back. Below that the first already goes back.
/// An unknown position keeps both (a restart that is not followed by the skip back would defeat
/// the force).
fn force_previous_needs_restart_skip(position_ms: Option<u64>) -> bool {
  position_ms.is_none_or(|position| position >= SOLOIST_RESTART_MS)
}

/// What an event in the pump makes a later press wait for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PumpWait {
  /// A start, a transport or a device change: every later press goes behind it.
  Transport,
  /// An edit of Spotify's queue, or a mode that decides the next song: a Next goes behind it.
  Queue,
}

impl PumpWait {
  pub(crate) fn of(event: &IoEvent) -> Option<Self> {
    match event {
      IoEvent::StartPlayback(..)
      | IoEvent::ResumeSpotifyContext(..)
      | IoEvent::PlayQueueEntry(..)
      | IoEvent::PausePlayback
      | IoEvent::NextTrack
      | IoEvent::PreviousTrack
      | IoEvent::ForcePreviousTrack
      | IoEvent::Seek(_)
      | IoEvent::AdvanceNativeQueue
      | IoEvent::TransferPlaybackToDevice(..) => Some(Self::Transport),
      IoEvent::SetUserQueue(_)
      | IoEvent::AddItemToQueue(_)
      | IoEvent::Shuffle(_)
      | IoEvent::Repeat(_) => Some(Self::Queue),
      _ => None,
    }
  }
}

/// The app's side of the pressed transports.
#[derive(Debug, Default)]
pub(crate) struct SoloistPress {
  /// Events of each [`PumpWait`] sent to the pump and not done yet. Counted too high only means
  /// a press takes the pump, as every press once did.
  transports: u32,
  queue_edits: u32,
  /// A pause Soloist could not follow yet (a start was on its way), and the song at that time.
  pause_again: Option<(Instant, Option<String>)>,
  /// When a song was last asked for.
  started_at: Option<Instant>,
  /// The second half of a forced previous.
  skip_back_at: Option<Instant>,
  /// The running time and the wall clock at the last tick.
  clock: Option<(Instant, i64)>,
}

impl SoloistPress {
  /// A transport or queue edit was dispatched and the pump is not done with it.
  pub(super) fn waits_in_pump(&self) -> bool {
    self.transports > 0 || self.queue_edits > 0
  }
}

impl App {
  /// The pump got `event`: presses that must not overtake it go behind it.
  pub(crate) fn pump_took(&mut self, event: &IoEvent) {
    match PumpWait::of(event) {
      Some(PumpWait::Transport) => self.soloist_press.transports += 1,
      Some(PumpWait::Queue) => self.soloist_press.queue_edits += 1,
      None => {}
    }
  }

  /// The pump is done with an event of this kind.
  pub(crate) fn pump_finished(&mut self, wait: PumpWait) {
    let count = match wait {
      PumpWait::Transport => &mut self.soloist_press.transports,
      PumpWait::Queue => &mut self.soloist_press.queue_edits,
    };
    *count = count.saturating_sub(1);
  }

  /// A dispatched event on its way to the pump. Returns whether it was a transport of Soloist's
  /// and is done: only while Soloist is the target, and only when nothing earlier that the press
  /// must not overtake still waits in the pump. What waits is shown at once all the same.
  pub(super) fn soloist_takes(&mut self, event: &IoEvent) -> bool {
    let next = matches!(event, IoEvent::NextTrack);
    if matches!(
      event,
      IoEvent::StartPlayback(..)
        | IoEvent::ResumeSpotifyContext(..)
        | IoEvent::PlayQueueEntry(..)
        | IoEvent::PreviousTrack
        | IoEvent::ForcePreviousTrack
    ) || next
    {
      self.soloist_press.pause_again = None;
      self.soloist_press.skip_back_at = None;
      self.soloist_press.started_at = Some(Instant::now());
    }
    if !is_press(event) {
      if PumpWait::of(event) == Some(PumpWait::Transport) {
        if let Some(link) = &self.soloist_link {
          link.forget_press();
        }
      }
      return false;
    }
    if !self.soloist_is_target() {
      return false;
    }
    let Some(link) = self.soloist_link.clone() else {
      return false;
    };
    if self.soloist_press.transports > 0 || (next && self.soloist_press.queue_edits > 0) {
      match event {
        IoEvent::PausePlayback => self.soloist_show_press(&link, false),
        IoEvent::StartPlayback(..) => self.soloist_show_press(&link, true),
        _ => {}
      }
      return false;
    }
    if matches!(event, IoEvent::PausePlayback) && link.pressed() == Some(false) {
      // Pressed twice before Soloist answered: sent once.
      return true;
    }
    self.soloist_transport(event)
  }

  /// Sends one transport to Soloist now. False when it is none of them or Soloist is not the
  /// target. The bookkeeping of the press (`mute_queue_check_for`) is the dispatch's, not ours:
  /// the pump calls this for a press that waited, and must not count it twice.
  pub(crate) fn soloist_transport(&mut self, event: &IoEvent) -> bool {
    if !is_press(event) || !self.soloist_is_target() {
      return false;
    }
    let Some(link) = self.soloist_link.clone() else {
      return false;
    };
    match event {
      IoEvent::PausePlayback => {
        self.pending_start_playback = None;
        link.pause();
        // Never without a start of ours: a play pressed on a phone just after must hold.
        self.soloist_press.pause_again = self
          .soloist_press
          .started_at
          .filter(|at| at.elapsed() < START_ON_ITS_WAY)
          .map(|_| (Instant::now(), link.snapshot().item_uri));
        self.soloist_show_press(&link, false);
      }
      IoEvent::StartPlayback(..) => {
        // A restored Soloist is paused and inactive: activate it, then play.
        if !link.snapshot().is_active {
          link.send(Command::Activate);
        }
        link.send(Command::Play);
        self.soloist_show_press(&link, true);
      }
      IoEvent::NextTrack => {
        self.pending_start_playback = None;
        link.send(Command::SkipNext);
      }
      IoEvent::PreviousTrack => {
        self.pending_start_playback = None;
        link.send(Command::SkipPrev);
      }
      IoEvent::ForcePreviousTrack => {
        // Soloist's own report of the position decides: below the restart threshold the first
        // skip already goes back, and a second would go back once more (two songs back).
        let position = self.soloist_position_ms();
        link.send(Command::SkipPrev);
        self.soloist_press.skip_back_at =
          force_previous_needs_restart_skip(position).then(|| Instant::now() + SKIP_BACK_GAP);
      }
      IoEvent::Seek(position_ms) => {
        link.send(Command::Seek((*position_ms).into()));
        link.note_seek((*position_ms).into());
      }
      _ => return false,
    }
    true
  }

  /// The play state a press asked for, on every surface now.
  fn soloist_show_press(&mut self, link: &Arc<SoloistLink>, playing: bool) {
    link.press(playing);
    self.overlay_soloist_snapshot(false);
    self.note_display_changes();
    self.soloist_wake.notify_one();
  }

  /// Soloist reported something: a song that was on its way when the user pressed pause is
  /// paused as it starts.
  pub(super) fn soloist_pause_catches(&mut self, link: &Arc<SoloistLink>) {
    let Some((at, song)) = self.soloist_press.pause_again.clone() else {
      return;
    };
    if at.elapsed() >= PAUSE_CATCHES_START {
      self.soloist_press.pause_again = None;
    } else if !link.reports_playing() {
      // Quiet now: the next song that plays is the late one.
      self.soloist_press.pause_again = Some((at, None));
    } else if song != link.snapshot().item_uri {
      self.soloist_press.pause_again = Some((at, link.snapshot().item_uri));
      link.pause();
      link.press(false);
    }
  }

  /// Once per tick, before anything judges a position: the clock, a press Soloist did not follow,
  /// and the second half of a forced previous.
  pub(super) fn settle_soloist_press(&mut self) {
    self.soloist_clock_tick(Instant::now(), chrono::Utc::now().timestamp_millis());
    let Some(link) = self.soloist_link.clone() else {
      return;
    };
    if self
      .soloist_press
      .skip_back_at
      .is_some_and(|at| Instant::now() >= at)
    {
      self.soloist_press.skip_back_at = None;
      if self.soloist_is_target() {
        link.send(Command::SkipPrev);
      }
    }
    // While the press itself still waits in the pump, Soloist cannot have followed it.
    if self.soloist_press.transports == 0 && link.settle_press(Instant::now()) {
      self.overlay_soloist_snapshot(false);
      self.note_display_changes();
    }
  }

  /// Compares the wall clock, which the anchors are stamped with, with the running time, which
  /// stands still while the machine sleeps.
  pub(super) fn soloist_clock_tick(&mut self, now: Instant, wall_ms: i64) {
    let before = self.soloist_press.clock.replace((now, wall_ms));
    let Some((at, wall)) = before else {
      return;
    };
    let ran = i64::try_from(now.saturating_duration_since(at).as_millis()).unwrap_or(i64::MAX);
    let gap = (wall_ms - wall).saturating_sub(ran);
    if gap.abs() >= CLOCK_JUMP_MS {
      if let Some(link) = &self.soloist_link {
        log::info!("the clock jumped by {gap} ms: Soloist's position waits for its next report");
        link.clock_jumped(gap);
      }
    }
  }

  /// Soloist loads: no sound, so the song does not move.
  pub(super) fn soloist_buffers(&self) -> bool {
    use crate::infra::soloist::protocol::Status;
    self.soloist_is_target()
      && self
        .soloist_link
        .as_ref()
        .is_some_and(|link| link.snapshot().status == Status::Buffering)
  }
}

/// The events Soloist serves over its socket as a transport.
fn is_press(event: &IoEvent) -> bool {
  matches!(
    event,
    IoEvent::PausePlayback
      | IoEvent::StartPlayback(None, None, None)
      | IoEvent::NextTrack
      | IoEvent::PreviousTrack
      | IoEvent::ForcePreviousTrack
      | IoEvent::Seek(_)
  )
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_forced_previous_on_soloist_skips_twice_only_from_three_seconds_on() {
    use super::force_previous_needs_restart_skip as two;
    assert!(!two(Some(0)));
    assert!(!two(Some(2_999)));
    assert!(two(Some(3_000)));
    assert!(two(None));
  }

  use crate::core::app::test_support::{full_track, playing_track_context};
  use crate::infra::soloist::link::QueuedCommand;
  use crate::infra::soloist::protocol::{Event, PositionAnchor, Status};

  type Socket = tokio::sync::mpsc::UnboundedReceiver<QueuedCommand>;

  /// Song `a` plays on Soloist, 20 s in.
  fn playing() -> (
    App,
    std::sync::mpsc::Receiver<IoEvent>,
    Arc<SoloistLink>,
    Socket,
  ) {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut app = App::new(
      tx,
      crate::core::user_config::UserConfig::new(),
      Some(std::time::SystemTime::now()),
    );
    app.spotify_connected = true;
    let (link, socket) = SoloistLink::test_pair("soloist");
    app.install_soloist_link(link.clone());
    let mut context = playing_track_context(full_track("a", "a"));
    context.device.id = Some("soloist".into());
    app.current_playback_context = Some(context);
    let auth = Event::Auth {
      logged_in: true,
      is_active: true,
    };
    app.apply_soloist_event(&link, &auth);
    song(&mut app, &link, "a");
    app.apply_soloist_event(&link, &Event::Playback(Status::Playing));
    while rx.try_recv().is_ok() {}
    (app, rx, link, socket)
  }

  fn song(app: &mut App, link: &Arc<SoloistLink>, id: &str) {
    let track = Event::Track {
      uri: Some(format!("spotify:track:{id}")),
      is_episode: false,
    };
    app.apply_soloist_event(link, &track);
    let place = PositionAnchor {
      position_ms: 20_000,
      timestamp_ms: chrono::Utc::now().timestamp_millis(),
      speed: 1.0,
    };
    app.apply_soloist_event(link, &Event::Position(place));
  }

  fn sent(socket: &mut Socket) -> Vec<Command> {
    std::iter::from_fn(|| socket.try_recv().ok())
      .map(|queued| queued.command)
      .collect()
  }

  fn shown_playing(app: &App) -> bool {
    crate::infra::media_metadata::raw_playback_snapshot(app).is_some_and(|s| s.is_playing)
  }

  fn start(app: &mut App) {
    app.dispatch(IoEvent::StartPlayback(
      None,
      Some(vec!["spotify:track:b".into()]),
      Some(0),
    ));
  }

  /// The pump takes its next event as `start_tokio` does.
  fn pump_one(app: &mut App, rx: &std::sync::mpsc::Receiver<IoEvent>) -> IoEvent {
    let event = rx.try_recv().expect("an event waits in the pump");
    app.soloist_transport(&event);
    if let Some(wait) = PumpWait::of(&event) {
      app.pump_finished(wait);
    }
    event
  }

  #[test]
  fn a_press_reaches_soloists_socket_past_the_pump_and_shows_at_once() {
    let (mut app, rx, _link, mut socket) = playing();
    app.toggle_playback();
    assert_eq!(sent(&mut socket), [Command::Pause]);
    assert!(!shown_playing(&app));
    app.dispatch(IoEvent::PausePlayback);
    assert_eq!(sent(&mut socket), [], "the second pause is the same one");
    app.toggle_playback();
    assert_eq!(sent(&mut socket), [Command::Play]);
    assert!(shown_playing(&app));
    app.dispatch(IoEvent::NextTrack);
    app.dispatch(IoEvent::PreviousTrack);
    app.dispatch(IoEvent::Seek(90_000));
    assert_eq!(
      sent(&mut socket),
      [Command::SkipNext, Command::SkipPrev, Command::Seek(90_000)]
    );
    assert!(app.soloist_position_ms().unwrap() >= 90_000);
    assert!(rx.try_recv().is_err(), "nothing went to the pump");
    assert!(!app.is_loading, "nothing in the pump ends a spinner");
  }

  #[test]
  fn a_press_waits_behind_a_start_that_is_still_in_the_pump() {
    let (mut app, rx, _link, mut socket) = playing();
    start(&mut app);
    app.toggle_playback();
    app.dispatch(IoEvent::NextTrack);
    assert_eq!(sent(&mut socket), []);
    assert!(!shown_playing(&app), "shown at once all the same");

    assert!(matches!(
      pump_one(&mut app, &rx),
      IoEvent::StartPlayback(..)
    ));
    assert_eq!(sent(&mut socket), []);
    assert!(matches!(pump_one(&mut app, &rx), IoEvent::PausePlayback));
    assert!(matches!(pump_one(&mut app, &rx), IoEvent::NextTrack));
    assert_eq!(sent(&mut socket), [Command::Pause, Command::SkipNext]);

    app.dispatch(IoEvent::NextTrack);
    assert_eq!(
      sent(&mut socket),
      [Command::SkipNext],
      "the pump is empty again"
    );
  }

  #[test]
  fn a_next_does_not_overtake_the_hand_over_but_a_pause_does() {
    let (mut app, rx, _link, mut socket) = playing();
    app.dispatch(IoEvent::SetUserQueue(vec!["spotify:track:x".into()]));
    app.dispatch(IoEvent::PausePlayback);
    assert_eq!(sent(&mut socket), [Command::Pause]);
    app.dispatch(IoEvent::NextTrack);
    assert_eq!(sent(&mut socket), []);
    pump_one(&mut app, &rx);
    pump_one(&mut app, &rx);
    assert_eq!(sent(&mut socket), [Command::SkipNext]);
  }

  #[test]
  fn another_device_keeps_the_pump_path() {
    let (mut app, rx, _link, mut socket) = playing();
    let mut context = playing_track_context(full_track("a", "a"));
    context.device.id = Some("phone".into());
    app.current_playback_context = Some(context);
    app.dispatch(IoEvent::PausePlayback);
    app.dispatch(IoEvent::NextTrack);
    assert_eq!(sent(&mut socket), []);
    assert_eq!(rx.try_iter().count(), 2);
  }

  #[test]
  fn a_song_still_on_its_way_at_a_pause_is_paused_when_it_starts() {
    let (mut app, rx, link, mut socket) = playing();
    start(&mut app);
    pump_one(&mut app, &rx);
    app.dispatch(IoEvent::PausePlayback);
    assert_eq!(sent(&mut socket), [Command::Pause]);
    app.apply_soloist_event(&link, &Event::Playback(Status::Paused));
    song(&mut app, &link, "b");
    app.apply_soloist_event(&link, &Event::Playback(Status::Playing));
    assert_eq!(sent(&mut socket), [Command::Pause]);
    assert!(!shown_playing(&app));
  }

  #[test]
  fn a_play_from_a_phone_after_a_pause_holds() {
    let (mut app, _rx, link, mut socket) = playing();
    app.dispatch(IoEvent::PausePlayback);
    app.apply_soloist_event(&link, &Event::Playback(Status::Paused));
    app.apply_soloist_event(&link, &Event::Playback(Status::Playing));
    assert_eq!(sent(&mut socket), [Command::Pause]);
    assert!(shown_playing(&app));
  }

  #[test]
  fn after_a_sleep_the_position_goes_on_where_it_was_and_waits_for_a_report() {
    let (mut app, _rx, link, _socket) = playing();
    let (now, wall) = (Instant::now(), chrono::Utc::now().timestamp_millis());
    app.soloist_clock_tick(now, wall);
    app.soloist_clock_tick(now + Duration::from_secs(20), wall + 20_000);
    assert!(app.soloist_position_is_sound(), "a late tick is no sleep");

    app.soloist_clock_tick(
      now + Duration::from_millis(20_250),
      wall + 20_250 + 3_600_000,
    );
    assert!(!app.soloist_position_is_sound());
    let anchor = link.snapshot();
    assert!(anchor.position_at(wall + 3_600_000).unwrap() < 25_000);

    song(&mut app, &link, "a");
    assert!(app.soloist_position_is_sound());
  }
}
