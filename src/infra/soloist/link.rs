//! The handle the App holds for the running Soloist child.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;

use super::protocol::{Command, Event, PositionAnchor, Repeat, Status};

/// What the WebSocket last said about Soloist.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
  pub logged_in: bool,
  pub is_active: bool,
  pub status: Status,
  pub item_is_episode: bool,
  pub item_uri: Option<String>,
  pub position: Option<PositionAnchor>,
  pub volume: Option<u8>,
  pub shuffle: bool,
  pub repeat: Repeat,
}

impl Snapshot {
  /// The playing position at wall-clock `now_ms`: moved on by the clock while it plays, frozen
  /// while it does not (the rule `overlay_soloist` also follows). `None` before any report.
  pub fn position_at(&self, now_ms: i64) -> Option<u64> {
    let anchor = self.position?;
    Some(if self.status.is_playing() {
      anchor.at(now_ms)
    } else {
      anchor.position_ms
    })
  }

  fn apply(&mut self, event: &Event) {
    self.apply_at(event, chrono::Utc::now().timestamp_millis());
  }

  /// [`Self::apply`] with the wall clock given. A bare status event moves no anchor by itself, so
  /// a pause freezes the position where the clock had it and a resume restarts the clock from
  /// there: an anchor stamped before a pause must not be run on across it.
  fn apply_at(&mut self, event: &Event, now_ms: i64) {
    if let Event::Playback(status) = event {
      let was = self.status.is_playing();
      if let Some(anchor) = self.position.as_mut() {
        if was && !status.is_playing() {
          anchor.position_ms = anchor.at(now_ms);
          anchor.timestamp_ms = now_ms;
        } else if !was && status.is_playing() {
          anchor.timestamp_ms = now_ms;
          anchor.speed = 1.0;
        }
      }
    }
    match event {
      Event::Auth {
        logged_in,
        is_active,
      } => {
        self.logged_in = *logged_in;
        self.is_active = *is_active;
      }
      Event::State(state) => {
        self.logged_in = true;
        self.is_active = state.is_active;
        self.status = state.status;
        self.item_is_episode = state.item_is_episode;
        if self.item_uri != state.item_uri {
          crate::core::skip_trace::note("soloist reports track", state.item_uri.as_deref());
        }
        self.item_uri = state.item_uri.clone();
        self.position = state.position;
        self.volume = state.volume.or(self.volume);
        self.shuffle = state.shuffle;
        self.repeat = state.repeat;
      }
      Event::Track { uri, is_episode } => {
        if self.item_uri != *uri {
          crate::core::skip_trace::note("soloist reports track", uri.as_deref());
          self.position = None;
        }
        self.item_uri = uri.clone();
        self.item_is_episode = *is_episode;
      }
      Event::Playback(status) => self.status = *status,
      Event::Volume(volume) => self.volume = Some(*volume),
      Event::Device { is_active } => self.is_active = *is_active,
      Event::Context(_) => {}
      Event::Options { shuffle, repeat } => {
        self.shuffle = shuffle.unwrap_or(self.shuffle);
        self.repeat = repeat.unwrap_or(self.repeat);
      }
      Event::Position(anchor) => self.position = Some(*anchor),
      Event::Error(_) => {}
    }
  }
}

/// The stream Soloist reports in its log for the current track.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamQuality {
  pub codec: String,
  pub sample_rate: Option<u32>,
  pub bitrate: Option<u32>,
}

impl StreamQuality {
  pub fn is_lossless(&self) -> bool {
    self.codec == "flac"
  }

  /// `FLAC 44.1` or `Vorbis 320`, worded like the Qobuz badge.
  pub fn label(&self) -> String {
    if self.is_lossless() {
      return match self.sample_rate {
        Some(rate) if rate % 1000 == 0 => format!("FLAC {}", rate / 1000),
        Some(rate) => format!("FLAC {:.1}", f64::from(rate) / 1000.0),
        None => "FLAC".to_string(),
      };
    }
    let codec = match self.codec.as_str() {
      "vorbis" => "Vorbis".to_string(),
      "mp3" | "aac" => self.codec.to_ascii_uppercase(),
      other => other.to_string(),
    };
    match self.bitrate {
      Some(bitrate) => format!("{codec} {}", bitrate / 1000),
      None => codec,
    }
  }
}

const VOLUME_WINDOW: Duration = Duration::from_millis(150);
/// How long a volume echo that differs from the last request is ignored, and how long the last
/// request is held as the current volume.
const VOLUME_ECHO: Duration = Duration::from_secs(1);

/// What a Soloist volume echo does to the volume the app shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EchoVerdict {
  /// Take it into the snapshot.
  Apply,
  /// A pending request outranks it.
  Ignore,
}

/// The volume spotagui asked of Soloist and has not seen settle: the value the app holds as the
/// current volume (so nothing waits for Soloist's confirmation), the values sent in the same
/// stretch, and a differing echo kept back until the request settles.
#[derive(Debug, Default)]
pub struct VolumeEcho {
  wanted: Option<(u8, Instant)>,
  sent: Vec<u8>,
  held: Option<u8>,
}

impl VolumeEcho {
  /// A volume was requested at `now`: it is the current volume from here on.
  pub fn request(&mut self, volume: u8, now: Instant) {
    self.wanted = Some((volume, now));
    self.held = None;
    if self.sent.len() >= 32 {
      self.sent.remove(0);
    }
    self.sent.push(volume);
  }

  /// The requested volume while it is pending: the one to show and to step volume keys from.
  pub fn hold(&self, now: Instant) -> Option<u8> {
    self
      .wanted
      .filter(|(_, at)| now.saturating_duration_since(*at) < VOLUME_ECHO)
      .map(|(volume, _)| volume)
  }

  /// Soloist reported `echo`. The last request's own value settles it; another value within the
  /// window is an older request of ours or someone else's: it is ignored, and kept back to win
  /// at [`settle`](Self::settle) unless it is one of ours.
  pub fn echo(&mut self, echo: u8, now: Instant) -> EchoVerdict {
    match self.wanted {
      Some((want, _)) if want == echo => {
        self.clear();
        EchoVerdict::Apply
      }
      Some((_, at)) if now.saturating_duration_since(at) < VOLUME_ECHO => {
        self.held = (!self.sent.contains(&echo)).then_some(echo);
        EchoVerdict::Ignore
      }
      _ => {
        self.clear();
        EchoVerdict::Apply
      }
    }
  }

  /// Once the window has passed: ends the hold and returns the echo kept back (a change made
  /// elsewhere), if any. `None` while the request is still pending or when nothing was pending.
  pub fn settle(&mut self, now: Instant) -> Option<Option<u8>> {
    let (_, at) = self.wanted?;
    if now.saturating_duration_since(at) < VOLUME_ECHO {
      return None;
    }
    let held = self.held.take();
    self.clear();
    Some(held)
  }

  fn clear(&mut self) {
    self.wanted = None;
    self.held = None;
    self.sent.clear();
  }
}

/// At most one volume send per window; the latest value wins.
#[derive(Debug, Default)]
pub struct VolumeGate {
  last_sent: Option<Instant>,
  pending: Option<u8>,
}

impl VolumeGate {
  /// The value to send now, or `None` when it waits for the window.
  pub fn offer(&mut self, volume: u8, now: Instant) -> Option<u8> {
    match self.last_sent {
      Some(sent) if now.saturating_duration_since(sent) < VOLUME_WINDOW => {
        self.pending = Some(volume);
        None
      }
      _ => {
        self.last_sent = Some(now);
        self.pending = None;
        Some(volume)
      }
    }
  }

  /// When the waiting value may go out.
  pub fn deadline(&self) -> Option<Instant> {
    self
      .pending
      .and(self.last_sent.map(|sent| sent + VOLUME_WINDOW))
  }

  pub fn due(&mut self, now: Instant) -> Option<u8> {
    let volume = self.pending?;
    (now >= self.deadline()?).then(|| {
      self.pending = None;
      self.last_sent = Some(now);
      volume
    })
  }
}

pub(crate) struct QueuedCommand {
  pub(crate) command: Command,
  pub(super) activity_generation: Option<u64>,
}

#[derive(Default)]
struct LinkState {
  snapshot: Snapshot,
  activity_generation: u64,
}

pub struct SoloistLink {
  device_id: String,
  commands: UnboundedSender<QueuedCommand>,
  state: Mutex<LinkState>,
  volume_echo: Mutex<VolumeEcho>,
  quality: Mutex<Option<StreamQuality>>,
}

impl SoloistLink {
  pub(super) fn new(device_id: String, commands: UnboundedSender<QueuedCommand>) -> Self {
    Self {
      device_id,
      commands,
      state: Mutex::new(LinkState::default()),
      volume_echo: Mutex::new(VolumeEcho::default()),
      quality: Mutex::new(None),
    }
  }

  pub fn device_id(&self) -> &str {
    &self.device_id
  }

  pub fn send(&self, command: Command) {
    match command {
      Command::SkipNext => crate::core::skip_trace::note("soloist sends skip_next", None),
      Command::SkipPrev => crate::core::skip_trace::note("soloist sends skip_prev", None),
      _ => {}
    }
    let activity_generation = match command {
      Command::Pause | Command::Deactivate => {
        let Ok(state) = self.state.lock() else {
          return;
        };
        if !state.snapshot.is_active
          || (command == Command::Pause && !state.snapshot.status.is_playing())
        {
          return;
        }
        Some(state.activity_generation)
      }
      _ => None,
    };
    let _ = self.commands.send(QueuedCommand {
      command,
      activity_generation,
    });
  }

  /// Submit a queued pause or deactivation under the same lock as activity updates.
  pub(super) fn submit_if_current<T>(
    &self,
    queued: QueuedCommand,
    submit: impl FnOnce(Command) -> T,
  ) -> Option<T> {
    match queued.activity_generation {
      None => Some(submit(queued.command)),
      Some(generation) => {
        let state = self.state.lock().ok()?;
        (state.snapshot.is_active && state.activity_generation == generation)
          .then(|| submit(queued.command))
      }
    }
  }

  /// Moves the position anchor to `position_ms` now, as a seek command asks. Soloist reports the
  /// new place only after it has processed the seek; until then the old anchor would put the
  /// position back (the poll's overlay, a host's state for its guests). Soloist's own report
  /// replaces this one.
  pub fn note_seek(&self, position_ms: u64) {
    self.apply(&Event::Position(PositionAnchor {
      position_ms,
      timestamp_ms: chrono::Utc::now().timestamp_millis(),
      speed: 1.0,
    }));
  }

  pub fn snapshot(&self) -> Snapshot {
    self
      .state
      .lock()
      .map(|state| state.snapshot.clone())
      .unwrap_or_default()
  }

  /// Pause only our active device while it is playing or buffering.
  pub fn pause(&self) {
    self.send(Command::Pause);
  }

  pub fn set_volume(&self, volume: u8) {
    if let Ok(mut echo) = self.volume_echo.lock() {
      echo.request(volume, Instant::now());
    }
    self.send(Command::SetVolume(volume));
  }

  /// The volume asked of Soloist and not yet settled: the app's current volume, ahead of what
  /// Soloist last reported.
  pub fn volume_hold(&self) -> Option<u8> {
    self.volume_echo.lock().ok()?.hold(Instant::now())
  }

  /// Ends a settled volume request and takes in the change made elsewhere that its window held
  /// back. True when the hold ended (the shown volume may have changed).
  pub fn settle_volume(&self) -> bool {
    let settled = self
      .volume_echo
      .lock()
      .ok()
      .and_then(|mut echo| echo.settle(Instant::now()));
    let Some(held) = settled else {
      return false;
    };
    if let Some(volume) = held {
      if let Ok(mut state) = self.state.lock() {
        state.snapshot.apply(&Event::Volume(volume));
      }
    }
    true
  }

  /// Fold an event into the snapshot; a stale volume echo during a held key is dropped.
  pub fn apply(&self, event: &Event) {
    if let Event::Volume(volume) = event {
      if let Ok(mut echo) = self.volume_echo.lock() {
        if echo.echo(*volume, Instant::now()) == EchoVerdict::Ignore {
          return;
        }
      }
    }
    if let Ok(mut state) = self.state.lock() {
      let was_active = state.snapshot.is_active;
      state.snapshot.apply(event);
      if state.snapshot.is_active != was_active {
        state.activity_generation = state.activity_generation.wrapping_add(1);
      }
    }
  }

  pub fn quality(&self) -> Option<StreamQuality> {
    self.quality.lock().ok().and_then(|q| q.clone())
  }

  pub fn set_quality(&self, quality: StreamQuality) {
    if let Ok(mut slot) = self.quality.lock() {
      *slot = Some(quality);
    }
  }

  #[cfg(test)]
  pub fn test_pair(
    device_id: &str,
  ) -> (
    std::sync::Arc<Self>,
    tokio::sync::mpsc::UnboundedReceiver<QueuedCommand>,
  ) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    (
      std::sync::Arc::new(Self::new(device_id.to_string(), tx)),
      rx,
    )
  }
}

#[cfg(test)]
mod tests {
  #[test]
  fn a_position_is_not_run_on_across_a_pause() {
    use super::*;
    let mut snapshot = Snapshot {
      status: Status::Playing,
      position: Some(PositionAnchor {
        position_ms: 10_000,
        timestamp_ms: 1_000_000,
        speed: 1.0,
      }),
      ..Snapshot::default()
    };
    // Playing: the clock moves it on.
    assert_eq!(snapshot.position_at(1_005_000), Some(15_000));
    // Paused five seconds in: frozen there, however long the pause lasts.
    snapshot.apply_at(&Event::Playback(Status::Paused), 1_005_000);
    assert_eq!(snapshot.position_at(1_005_000), Some(15_000));
    assert_eq!(snapshot.position_at(1_065_000), Some(15_000));
    // Resumed a minute later: it goes on from where it froze, not from a minute ahead.
    snapshot.apply_at(&Event::Playback(Status::Playing), 1_065_000);
    assert_eq!(snapshot.position_at(1_065_000), Some(15_000));
    assert_eq!(snapshot.position_at(1_066_000), Some(16_000));
  }

  #[test]
  fn a_new_position_report_after_a_resume_wins() {
    use super::*;
    let mut snapshot = Snapshot {
      status: Status::Paused,
      position: Some(PositionAnchor {
        position_ms: 15_000,
        timestamp_ms: 1_005_000,
        speed: 0.0,
      }),
      ..Snapshot::default()
    };
    snapshot.apply_at(&Event::Playback(Status::Playing), 1_065_000);
    snapshot.apply_at(
      &Event::Position(PositionAnchor {
        position_ms: 15_400,
        timestamp_ms: 1_065_100,
        speed: 1.0,
      }),
      1_065_100,
    );
    assert_eq!(snapshot.position_at(1_065_600), Some(15_900));
  }

  use super::*;

  #[test]
  fn volume_gate_sends_only_the_latest_value_per_window() {
    let start = Instant::now();
    let mut gate = VolumeGate::default();
    assert_eq!(gate.offer(10, start), Some(10));
    assert_eq!(gate.offer(11, start + Duration::from_millis(20)), None);
    assert_eq!(gate.offer(12, start + Duration::from_millis(40)), None);
    assert_eq!(gate.due(start + Duration::from_millis(100)), None);
    assert_eq!(gate.deadline(), Some(start + VOLUME_WINDOW));
    assert_eq!(gate.due(start + VOLUME_WINDOW), Some(12));
    assert_eq!(gate.deadline(), None);
  }

  #[test]
  fn volume_echo_during_a_held_key_does_not_move_the_snapshot() {
    let (link, _rx) = SoloistLink::test_pair("dev");
    link.set_volume(40);
    link.apply(&Event::Volume(35));
    assert_eq!(link.snapshot().volume, None);
    link.apply(&Event::Volume(40));
    assert_eq!(link.snapshot().volume, Some(40));
    link.apply(&Event::Volume(30));
    assert_eq!(link.snapshot().volume, Some(30));
  }

  fn at(base: Instant, ms: u64) -> Instant {
    base + Duration::from_millis(ms)
  }

  #[test]
  fn a_requested_volume_is_the_current_one_at_once_and_until_it_settles() {
    let t = Instant::now();
    let mut echo = VolumeEcho::default();
    assert_eq!(echo.hold(t), None);
    echo.request(40, t);
    assert_eq!(echo.hold(at(t, 0)), Some(40));
    assert_eq!(echo.hold(at(t, 900)), Some(40));
    assert_eq!(echo.hold(at(t, 1000)), None);
  }

  #[test]
  fn an_echo_of_an_older_value_is_ignored_while_a_change_is_pending() {
    let t = Instant::now();
    let mut echo = VolumeEcho::default();
    echo.request(30, t);
    echo.request(50, at(t, 100));
    assert_eq!(echo.echo(30, at(t, 200)), EchoVerdict::Ignore);
    assert_eq!(echo.hold(at(t, 200)), Some(50));
    assert_eq!(echo.echo(50, at(t, 300)), EchoVerdict::Apply);
    assert_eq!(echo.hold(at(t, 300)), None);
  }

  #[test]
  fn a_change_made_elsewhere_wins_once_the_request_settles() {
    let t = Instant::now();
    let mut echo = VolumeEcho::default();
    echo.request(50, t);
    assert_eq!(echo.echo(65, at(t, 200)), EchoVerdict::Ignore);
    assert_eq!(echo.settle(at(t, 500)), None);
    assert_eq!(echo.settle(at(t, 1000)), Some(Some(65)));
    assert_eq!(echo.hold(at(t, 1000)), None);
    assert_eq!(echo.settle(at(t, 2000)), None);
  }

  #[test]
  fn an_older_value_of_ours_is_never_taken_as_a_change_made_elsewhere() {
    let t = Instant::now();
    let mut echo = VolumeEcho::default();
    echo.request(30, t);
    echo.request(50, at(t, 100));
    assert_eq!(echo.echo(30, at(t, 200)), EchoVerdict::Ignore);
    assert_eq!(echo.settle(at(t, 1100)), Some(None));
  }

  #[test]
  fn a_new_request_drops_an_echo_kept_back_from_before_it() {
    let t = Instant::now();
    let mut echo = VolumeEcho::default();
    echo.request(50, t);
    echo.echo(65, at(t, 100));
    echo.request(55, at(t, 200));
    assert_eq!(echo.settle(at(t, 1300)), Some(None));
  }

  #[test]
  fn an_echo_after_the_window_is_taken() {
    let t = Instant::now();
    let mut echo = VolumeEcho::default();
    echo.request(50, t);
    assert_eq!(echo.echo(20, at(t, 1500)), EchoVerdict::Apply);
  }

  #[test]
  fn the_link_holds_the_requested_volume_and_keeps_an_older_echo_out_of_the_snapshot() {
    let (link, _rx) = SoloistLink::test_pair("dev");
    link.apply(&Event::Volume(20));
    link.set_volume(50);
    assert_eq!(link.volume_hold(), Some(50));
    link.apply(&Event::Volume(20));
    link.apply(&Event::Volume(65));
    assert_eq!(link.snapshot().volume, Some(20));
    assert!(!link.settle_volume());
  }

  #[test]
  fn pause_reaches_only_an_active_playing_soloist() {
    let (link, mut rx) = SoloistLink::test_pair("dev");
    for is_active in [false, true] {
      link.apply(&Event::Device { is_active });
      for status in [
        Status::Idle,
        Status::Paused,
        Status::Playing,
        Status::Buffering,
      ] {
        link.apply(&Event::Playback(status));
        link.pause();
        let expected = (is_active && status.is_playing()).then_some(Command::Pause);
        assert_eq!(rx.try_recv().ok().map(|queued| queued.command), expected);
      }
    }
  }

  #[test]
  fn quality_labels_follow_the_qobuz_wording() {
    let flac = StreamQuality {
      codec: "flac".to_string(),
      sample_rate: Some(44100),
      bitrate: Some(812_000),
    };
    assert_eq!(flac.label(), "FLAC 44.1");
    assert!(flac.is_lossless());
    let vorbis = StreamQuality {
      codec: "vorbis".to_string(),
      sample_rate: Some(44100),
      bitrate: Some(160_000),
    };
    assert_eq!(vorbis.label(), "Vorbis 160");
    assert!(!vorbis.is_lossless());
  }
}
