//! Soloist went away (a crash, a start with no network): what played goes on once it is back, and
//! a play press starts it again.

use super::*;
use crate::infra::soloist::protocol::{Command, Event};
use crate::infra::soloist::SoloistLink;

/// How long what played may go on by itself after Soloist was lost. The supervisor's longest wait
/// is 15 s, a start and a login take some more.
const GOES_ON_BY_ITSELF: Duration = Duration::from_secs(120);
/// How long a start may take to pick up its place in the song.
const PLACE_VALID: Duration = Duration::from_secs(60);
/// A song that started this much before its place did not take it.
const PLACE_MISSED_MS: u64 = 5_000;

/// What played when Soloist went away.
#[derive(Debug, Clone, PartialEq)]
struct Lost {
  song: String,
  context: Option<String>,
  position_ms: u64,
  /// It played (or play was pressed since): it goes on as soon as Soloist is back.
  playing: bool,
  at: Instant,
}

#[derive(Debug, Default)]
pub(crate) struct SoloistRestart {
  lost: Option<Lost>,
  /// A start goes out that this module makes for one pressed before: it asks for no new start of
  /// Soloist, or a start that cannot succeed would ask for ever.
  replaying: bool,
  /// The place the next start of this song begins at.
  place: Option<(String, u64, Instant)>,
  /// The place a start was sent with, until Soloist reports the song.
  place_sent: Option<(String, u64, Instant)>,
}

/// A context a song can be started inside.
fn startable(context: &str) -> bool {
  ["playlist", "album", "artist", "show"]
    .iter()
    .any(|kind| context.starts_with(&format!("spotify:{kind}:")))
}

impl App {
  /// Soloist's link is about to go: notes what played on it and stops the clock.
  pub(super) fn soloist_note_lost(&mut self, link: &Arc<SoloistLink>) {
    if !self.soloist_is_target() {
      return;
    }
    let snapshot = link.snapshot();
    let position_ms = self.soloist_position_ms().unwrap_or(0);
    if let Some(song) = snapshot.item_uri {
      let context = crate::infra::media_metadata::raw_playback_snapshot(self)
        .and_then(|snapshot| snapshot.context_uri)
        .filter(|context| startable(context));
      self.soloist_restart.lost = Some(Lost {
        song,
        context,
        position_ms,
        playing: snapshot.status.is_playing(),
        at: Instant::now(),
      });
    }
    self.stop_soloists_context(link.device_id());
    self.note_display_changes();
    self.soloist_wake.notify_one();
  }

  /// Soloist is logged in (again): a start that waited goes out, else what played goes on.
  pub(crate) fn soloist_is_back(&mut self) {
    if self.pending_start_playback.is_some() {
      self.soloist_restart.lost = None;
      self.soloist_replay_start();
      return;
    }
    let due = self
      .soloist_restart
      .lost
      .as_ref()
      .is_some_and(|lost| lost.playing && lost.at.elapsed() < GOES_ON_BY_ITSELF);
    if due && self.soloist_has_the_floor() {
      self.soloist_plays_on();
    }
  }

  /// [`Self::replay_pending_start_playback`] for a start whose bookkeeping was done at the press:
  /// it ends no list of spotagui's and cancels no pending switch a second time.
  pub(super) fn soloist_replay_start(&mut self) {
    self.soloist_own_start(|app| app.replay_pending_start_playback());
    self.pending_start_playback = None;
  }

  fn soloist_own_start(&mut self, start: impl FnOnce(&mut Self)) {
    let switch = self.context_switch.take();
    let mixed = self.mixed_enter_own();
    let queue = self.queue_enter_own();
    let replaying = std::mem::replace(&mut self.soloist_restart.replaying, true);
    start(self);
    self.soloist_restart.replaying = replaying;
    self.queue_leave_own(queue);
    self.mixed_leave_own(mixed);
    self.context_switch = switch;
  }

  /// Nothing else took over: no other player owns the sound, and no other device is the active
  /// one.
  fn soloist_has_the_floor(&self) -> bool {
    self.playback_owner() == PlaybackOwner::Spotify
      && self
        .cached_playback_device_id()
        .is_none_or(|id| Some(id) == self.native_device_id.as_deref())
  }

  /// Starts what played when Soloist went away, at its place.
  fn soloist_plays_on(&mut self) {
    let Some(lost) = self.soloist_restart.lost.take() else {
      return;
    };
    log::info!("soloist is back: {} goes on", lost.song);
    self.soloist_restart.place = Some((lost.song.clone(), lost.position_ms, Instant::now()));
    // A song of the own queue is not in the playlist: it plays alone, the playlist follows.
    let context = lost
      .context
      .filter(|context| !self.queue_song_goes_on_alone(&lost.song, context));
    let start = IoEvent::StartPlayback(context, Some(vec![lost.song]), Some(0));
    self.soloist_own_start(|app| app.dispatch(start));
    self.queue_group_is_unknown();
  }

  /// A dispatched event while Soloist is the engine but cannot play it now: not running, or
  /// running again with nothing loaded. Returns whether the event is done with here.
  pub(super) fn soloist_absent_takes(&mut self, event: &IoEvent) -> bool {
    if self.soloist_restart.replaying
      || !self.soloist_engine_selected()
      || !self.user_config.behavior.enable_streaming
    {
      return false;
    }
    match event {
      IoEvent::PausePlayback => {
        if let Some(lost) = self.soloist_restart.lost.as_mut() {
          lost.playing = false;
        }
        false
      }
      IoEvent::StartPlayback(None, None, None) => {
        if !self.soloist_has_the_floor() {
          return false;
        }
        match &self.soloist_link {
          Some(link) => {
            let empty = link.snapshot().item_uri.is_none();
            let Some(lost) = self.soloist_restart.lost.as_mut().filter(|_| empty) else {
              return false;
            };
            lost.playing = true;
            lost.at = Instant::now();
            if link.snapshot().logged_in {
              self.soloist_plays_on();
            }
          }
          None => {
            match self.soloist_restart.lost.as_mut() {
              Some(lost) => {
                lost.playing = true;
                lost.at = Instant::now();
              }
              None => self.park_start_playback(None, None, None),
            }
            self.soloist_start_again();
          }
        }
        true
      }
      IoEvent::StartPlayback(context, uris, offset) => {
        let uri = context.as_ref().or(uris.as_ref().and_then(|u| u.first()));
        if !uri.is_some_and(|uri| uri.starts_with("spotify:")) {
          return false;
        }
        self.soloist_restart.lost = None;
        if self.soloist_link.is_some() {
          return false;
        }
        // Another device that plays takes the start; Soloist does not come in between.
        let floor = self.soloist_has_the_floor();
        if floor {
          self.park_start_playback(context.clone(), uris.clone(), *offset);
        }
        if floor || self.playback_owner() == PlaybackOwner::Decoded {
          self.soloist_start_again();
        }
        floor
      }
      IoEvent::ResumeSpotifyContext(..) | IoEvent::PlayQueueEntry(..) => {
        self.soloist_restart.lost = None;
        false
      }
      _ => false,
    }
  }

  /// Asks for a start of Soloist unless one runs or waits already. One try: the crashes before it
  /// still count (`supervisor`).
  fn soloist_start_again(&mut self) {
    if self.native_backend_pending || crate::infra::soloist::supervisor::running() {
      let message = self.strings().status.infra.native_reconnect_resume;
      self.set_status_message(message, 6);
      return;
    }
    let message = self.strings().status.infra.soloist_restarting;
    self.set_status_message(message, 4);
    self.soloist_starting();
    self.dispatch_without_spinner(IoEvent::StartSoloist);
  }

  /// The start [`Self::soloist_start_again`] asked for, when it is still wanted.
  pub(crate) fn soloist_asked_start(
    &mut self,
  ) -> Option<crate::infra::soloist::startup::SoloistStart> {
    if self.soloist_link.is_some() || crate::infra::soloist::supervisor::running() {
      return None;
    }
    self.native_backend_pending = false;
    self.soloist_start_now()
  }

  /// Soloist gave up: nothing goes on by itself any more, a play press still knows the place.
  pub(super) fn soloist_gave_up(&mut self) {
    if let Some(lost) = self.soloist_restart.lost.as_mut() {
      lost.playing = false;
    }
  }

  /// The place in the song a start of `uris` begins at, for what goes on after a restart.
  pub(crate) fn soloist_start_place(&mut self, uris: &[String]) -> Option<u64> {
    let (song, position_ms, at) = self.soloist_restart.place.take()?;
    if uris.first() != Some(&song) || at.elapsed() >= PLACE_VALID {
      return None;
    }
    self.soloist_restart.place_sent = Some((song, position_ms, Instant::now()));
    Some(position_ms)
  }

  /// Soloist reports a place: a start that did not take the one it was sent with is corrected
  /// once, by a seek.
  pub(super) fn soloist_check_place(&mut self, link: &Arc<SoloistLink>, event: &Event) {
    if !matches!(event, Event::Position(_) | Event::State(_)) {
      return;
    }
    let snapshot = link.snapshot();
    let Some((song, wanted, at)) = self.soloist_restart.place_sent.clone() else {
      return;
    };
    if !link.reports_playing() && at.elapsed() < PLACE_VALID {
      return;
    }
    self.soloist_restart.place_sent = None;
    let position = self.soloist_position_ms().unwrap_or(wanted);
    if snapshot.item_uri.as_ref() == Some(&song) && position + PLACE_MISSED_MS < wanted {
      link.send(Command::Seek(wanted));
      link.note_seek(wanted);
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::app::test_support::{full_track, playing_track_context};
  use crate::infra::media_metadata::raw_playback_snapshot;
  use crate::infra::soloist::link::QueuedCommand;
  use crate::infra::soloist::protocol::{PositionAnchor, Status};
  use std::sync::mpsc::Receiver;

  const PLAYLIST: &str = "spotify:playlist:p";
  type Socket = tokio::sync::mpsc::UnboundedReceiver<QueuedCommand>;

  /// Song `a` of a playlist plays on Soloist, 90 s in.
  fn playing() -> (App, Receiver<IoEvent>, Arc<SoloistLink>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut config = crate::core::user_config::UserConfig::new();
    config.behavior.playback_engine = crate::core::user_config::PlaybackEngine::Soloist;
    config.behavior.enable_streaming = true;
    let mut app = App::new(tx, config, Some(std::time::SystemTime::now()));
    app.spotify_connected = true;
    app.enable_queue_delegation();
    device(&mut app, "soloist");
    let (link, _socket) = back(&mut app);
    song(&mut app, &link, "a", 90_000);
    while rx.try_recv().is_ok() {}
    (app, rx, link)
  }

  fn device(app: &mut App, id: &str) {
    let mut context = playing_track_context(full_track("a", "a"));
    context.device.id = Some(id.into());
    context.context = Some(rspotify::model::context::Context {
      uri: PLAYLIST.into(),
      href: String::new(),
      external_urls: Default::default(),
      _type: rspotify::model::Type::Playlist,
    });
    app.current_playback_context = Some(context);
  }

  /// A Soloist starts and logs in.
  fn back(app: &mut App) -> (Arc<SoloistLink>, Socket) {
    let (link, socket) = SoloistLink::test_pair("soloist");
    app.install_soloist_link(link.clone());
    let auth = Event::Auth {
      logged_in: true,
      is_active: true,
    };
    app.apply_soloist_event(&link, &auth);
    app.soloist_logged_in(None, false);
    (link, socket)
  }

  fn song(app: &mut App, link: &Arc<SoloistLink>, id: &str, position_ms: u64) {
    app.apply_soloist_event(link, &Event::Playback(Status::Playing));
    let track = Event::Track {
      uri: Some(format!("spotify:track:{id}")),
      is_episode: false,
    };
    app.apply_soloist_event(link, &track);
    let place = PositionAnchor {
      position_ms,
      timestamp_ms: chrono::Utc::now().timestamp_millis(),
      speed: 1.0,
    };
    app.apply_soloist_event(link, &Event::Position(place));
  }

  fn starts(rx: &Receiver<IoEvent>) -> Vec<(Option<String>, Option<Vec<String>>)> {
    rx.try_iter()
      .filter_map(|event| match event {
        IoEvent::StartPlayback(context, uris, _) => Some((context, uris)),
        _ => None,
      })
      .collect()
  }

  fn song_a() -> (Option<String>, Option<Vec<String>>) {
    (Some(PLAYLIST.into()), Some(vec!["spotify:track:a".into()]))
  }

  #[test]
  fn a_crash_stops_the_clock_and_the_song_goes_on_at_its_place_when_soloist_is_back() {
    let (mut app, rx, link) = playing();
    app.uninstall_soloist_link(&link);
    let shown = raw_playback_snapshot(&app).unwrap();
    assert!(!shown.is_playing);
    assert!((90_000..95_000).contains(&shown.progress_ms));
    assert_eq!(starts(&rx), []);

    let (link, mut socket) = back(&mut app);
    assert_eq!(starts(&rx), [song_a()]);
    let list = ["spotify:track:a".to_string()];
    let place = app.soloist_start_place(&list).unwrap();
    assert!((90_000..95_000).contains(&place));
    assert_eq!(app.soloist_start_place(&list), None, "once");

    // It started at 0 after all: one seek puts it right.
    while socket.try_recv().is_ok() {}
    song(&mut app, &link, "a", 0);
    song(&mut app, &link, "a", 0);
    let sent: Vec<_> = std::iter::from_fn(|| socket.try_recv().ok())
      .map(|queued| queued.command)
      .collect();
    assert_eq!(sent, [Command::Seek(place)]);
  }

  #[test]
  fn after_a_crash_nothing_starts_that_the_user_or_another_player_ended() {
    // Paused before the crash.
    let (mut app, rx, link) = playing();
    app.dispatch(IoEvent::PausePlayback);
    app.uninstall_soloist_link(&link);
    back(&mut app);
    assert_eq!(starts(&rx), []);

    // Paused while Soloist was away.
    let (mut app, rx, link) = playing();
    app.uninstall_soloist_link(&link);
    app.dispatch(IoEvent::PausePlayback);
    back(&mut app);
    assert_eq!(starts(&rx), []);

    // A phone plays by now.
    let (mut app, rx, link) = playing();
    app.uninstall_soloist_link(&link);
    device(&mut app, "phone");
    back(&mut app);
    assert_eq!(starts(&rx), []);
  }

  #[test]
  fn a_play_press_starts_a_soloist_that_gave_up_and_the_song_goes_on() {
    let (mut app, rx, link) = playing();
    app.uninstall_soloist_link(&link);
    app.soloist_failed(None);
    assert_eq!(starts(&rx), []);
    app.toggle_playback();
    assert!(matches!(rx.try_recv(), Ok(IoEvent::StartSoloist)));
    assert!(rx.try_recv().is_err());
    app.toggle_playback();
    assert!(rx.try_recv().is_err(), "it is starting already");
    assert!(app.soloist_asked_start().is_some());

    back(&mut app);
    assert_eq!(starts(&rx), [song_a()]);
  }

  #[test]
  fn a_song_picked_while_soloist_is_not_running_starts_it_and_plays_once() {
    let (mut app, rx, link) = playing();
    app.uninstall_soloist_link(&link);
    app.soloist_failed(None);
    let list = vec!["spotify:track:b".to_string()];
    app.dispatch(IoEvent::StartPlayback(None, Some(list.clone()), Some(0)));
    let events: Vec<_> = rx.try_iter().collect();
    assert!(matches!(events[..], [IoEvent::StartSoloist]));
    let (link, _socket) = back(&mut app);
    assert_eq!(starts(&rx), [(None, Some(list))]);
    app.uninstall_soloist_link(&link);
    back(&mut app);
    assert_eq!(starts(&rx), [], "the picked song does not start again");
  }

  #[test]
  fn a_start_that_soloist_cannot_serve_does_not_ask_for_it_for_ever() {
    let (mut app, rx, link) = playing();
    app.uninstall_soloist_link(&link);
    app.soloist_failed(None);
    let list = vec!["spotify:track:b".to_string()];
    app.dispatch(IoEvent::StartPlayback(None, Some(list), Some(0)));
    while rx.try_recv().is_ok() {}
    app.soloist_failed(None);
    let events: Vec<_> = rx.try_iter().collect();
    assert!(
      matches!(events[..], [IoEvent::StartPlayback(..)]),
      "to Spotify, which says what is wrong"
    );
  }

  #[test]
  fn a_queued_song_goes_on_alone_and_the_playlist_follows_it() {
    let (mut app, rx, link) = playing();
    app.native_queue = vec![crate::core::test_helpers::queued_track(
      "spotify:track:x",
      "x",
    )];
    song(&mut app, &link, "x", 30_000);
    assert!(app.native_queue.is_empty());
    app.queue = Some(QueueState {
      currently_playing: None,
      queue: vec![PlayableInfo::Track(
        crate::core::test_helpers::queued_track("spotify:track:b", "b"),
      )],
    });
    app.uninstall_soloist_link(&link);
    while rx.try_recv().is_ok() {}
    back(&mut app);
    assert_eq!(
      starts(&rx),
      [(None, Some(vec!["spotify:track:x".to_string()]))]
    );
    assert!(app.queue_goes_back_to(PLAYLIST, "spotify:track:b"));
  }
}
