//! Starts, watches and stops the Soloist child, and bridges its WebSocket to the App.

use std::collections::BTreeSet;
use std::future::poll_fn;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use futures::{Sink, SinkExt, StreamExt};
use log::{debug, info, warn};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command as ProcessCommand};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::sync::{oneshot, Mutex, Notify};
use tokio_tungstenite::tungstenite::Message;

use super::auth::ApiKey;
use super::link::{QueuedCommand, SoloistLink, StreamQuality, VolumeGate};
use super::logline::{self, LogEvent};
use super::process::{self, Exit, SpawnFailure, SpawnPlan};
use super::protocol::{self, Command, Event, Status};
use super::{prefs, Notice};
use crate::core::app::App;
use crate::core::user_config::StartupBehavior;

pub struct Config {
  pub path: PathBuf,
  pub device_name: String,
  pub key: ApiKey,
  pub data_dir: PathBuf,
  pub cache_dir: PathBuf,
  pub quality: u8,
  pub normalize: bool,
  pub initial_volume: u8,
  pub startup_behavior: Option<StartupBehavior>,
  pub startup_shuffle: bool,
}

#[derive(Default)]
struct Shared {
  shutting_down: AtomicBool,
  running: AtomicBool,
  stop: Notify,
  /// A setting Soloist reads at its start changed ([`restart_when_idle`]).
  restart: Notify,
  link: StdMutex<Option<Arc<SoloistLink>>>,
  /// The crashes so far. Kept over a new start, so a play press gives a Soloist that keeps
  /// crashing one more try and not three.
  exits: StdMutex<Vec<Instant>>,
  done: StdMutex<Option<oneshot::Receiver<()>>>,
}

fn shared() -> &'static Arc<Shared> {
  static SHARED: OnceLock<Arc<Shared>> = OnceLock::new();
  SHARED.get_or_init(Arc::default)
}

/// Soloist's pid as spotatui spawned it, to tell an orphan from a Soloist the user runs.
static CHILD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// The pid of the Soloist child spotatui started, while one runs (the window finds its audio
/// stream by it: `stream_gain`).
pub fn child_pid() -> Option<u32> {
  match CHILD.load(Ordering::Relaxed) {
    0 => None,
    pid => Some(pid),
  }
}

const CHILD_PID: &str = ".spotatui-child.pid";
const STALE_FILES: [&str; 3] = ["ws.addr", "ws.port", "soloist.pid"];
const START_BUDGET: Duration = Duration::from_secs(20);
const OFFLINE_AFTER: Duration = Duration::from_secs(15);
#[cfg(windows)]
pub(super) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn start(app: Arc<Mutex<App>>, config: Config) {
  let shared = shared().clone();
  if shared.shutting_down.load(Ordering::SeqCst) {
    return;
  }
  clear_stale_stop(&shared);
  shared.running.store(true, Ordering::SeqCst);
  let (done_tx, done_rx) = oneshot::channel();
  if let Ok(mut done) = shared.done.lock() {
    *done = Some(done_rx);
  }
  tokio::spawn(async move {
    supervise(&app, config, &shared).await;
    shared.running.store(false, Ordering::SeqCst);
    let _ = done_tx.send(());
  });
}

/// Drop the permit a `stop` left when no supervisor waited, so it cannot stop the next one.
fn clear_stale_stop(shared: &Shared) {
  let _ = futures::FutureExt::now_or_never(shared.stop.notified());
}

/// Starts Soloist again with the settings of now, unless it plays by then.
pub(crate) fn restart_when_idle() {
  shared().restart.notify_one();
}

/// A supervisor runs: it starts, watches or restarts Soloist.
pub fn running() -> bool {
  shared().running.load(Ordering::SeqCst)
}

/// spotagui stops Soloist for good (or for a restart that is under way).
pub(super) fn stopping() -> bool {
  shared().shutting_down.load(Ordering::SeqCst)
}

fn shutdown_commands(is_active: bool, status: Status) -> Vec<Command> {
  // Soloist's transports can control another device after a handoff.
  if !is_active {
    return Vec::new();
  }
  if status.is_playing() {
    vec![Command::Pause, Command::Deactivate]
  } else {
    vec![Command::Deactivate]
  }
}

/// Release playback if Soloist owns it, and stop the child, waiting at most `timeout`.
pub async fn stop(timeout: Duration) {
  let shared = shared();
  shared.shutting_down.store(true, Ordering::SeqCst);
  let link = shared.link.lock().ok().and_then(|link| link.clone());
  if let Some(link) = link {
    let snapshot = link.snapshot();
    for command in shutdown_commands(snapshot.is_active, snapshot.status) {
      link.send(command);
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
  }
  shared.stop.notify_one();
  let done = shared.done.lock().ok().and_then(|mut done| done.take());
  if let Some(done) = done {
    let _ = tokio::time::timeout(timeout, done).await;
  }
}

/// `stop`, after which `start` works again; true when no supervisor runs any more.
pub async fn stop_for_restart(timeout: Duration) -> bool {
  stop(timeout).await;
  // The user changed something: the crashes before it say nothing about the new setup.
  if let Ok(mut exits) = shared().exits.lock() {
    exits.clear();
  }
  shared().shutting_down.store(false, Ordering::SeqCst);
  !running()
}

/// Counts a crash at `now`; the wait before the next try, or `None` when it crashed too often.
fn note_crash(shared: &Shared, now: Instant) -> Option<Duration> {
  let mut exits = shared.exits.lock().ok()?;
  exits.push(now);
  process::restart_delay(&exits, now)
}

impl Config {
  /// What a new run takes from the app as it is now: the volume and the settings may have changed
  /// since the last one.
  fn refresh(&mut self, app: &App) {
    let now = super::startup::SoloistStart::from_behavior(
      &app.user_config.behavior,
      app.runtime_state.volume_percent,
      None,
      false,
    );
    if let Some(path) = now.soloist_path {
      self.path = path.into();
    }
    self.device_name = now.device_name;
    self.quality = now.quality;
    self.normalize = now.normalize;
    self.initial_volume = now.initial_volume;
  }
}

enum Outcome {
  Exited(Exit),
  /// It runs but cannot be reached: tried again like a crash.
  NoWebSocket,
  Fatal(Notice),
  Restart {
    reactivate: bool,
  },
}

async fn notify(app: &Arc<Mutex<App>>, notice: Notice) {
  app.lock().await.soloist_notice(notice);
}

async fn supervise(app: &Arc<Mutex<App>>, mut config: Config, shared: &Shared) {
  let mut retried_dir = false;
  let mut reactivate = false;
  let mut first_login = true;
  loop {
    if shared.shutting_down.load(Ordering::SeqCst) {
      break;
    }
    // This run reads every setting, so what was asked before it is done.
    let _ = futures::FutureExt::now_or_never(shared.restart.notified());
    config.refresh(&*app.lock().await);
    let outcome = run_once(app, &config, shared, reactivate, &mut first_login).await;
    CHILD.store(0, Ordering::Relaxed);
    match outcome {
      Outcome::Restart { reactivate: again } => reactivate = again,
      Outcome::Fatal(notice) => {
        app.lock().await.soloist_failed(Some(notice));
        break;
      }
      Outcome::NoWebSocket => {
        reactivate = false;
        warn!("soloist: its WebSocket could not be reached");
        if !wait_after_crash(app, shared, Notice::NoWebSocket).await {
          break;
        }
      }
      Outcome::Exited(exit) => {
        reactivate = false;
        match exit {
          Exit::Stopped => break,
          Exit::Expired => {
            app.lock().await.soloist_failed(Some(Notice::Expired));
            break;
          }
          Exit::DataDirInUse if !retried_dir => {
            retried_dir = true;
            clear_orphan(&config).await;
          }
          Exit::DataDirInUse => {
            app.lock().await.soloist_failed(Some(Notice::DirInUse));
            break;
          }
          Exit::Crashed(code) => {
            warn!("soloist: exited with {code:?}");
            if !wait_after_crash(app, shared, Notice::KeepsExiting).await {
              break;
            }
          }
        }
      }
    }
  }
}

/// Waits for the next try after a crash. False when there is none: it crashed too often (said with
/// `last`), or spotagui stops it.
async fn wait_after_crash(app: &Arc<Mutex<App>>, shared: &Shared, last: Notice) -> bool {
  let Some(delay) = note_crash(shared, Instant::now()) else {
    app.lock().await.soloist_failed(Some(last));
    super::startup::start_when_spotify_returns(Arc::clone(app));
    return false;
  };
  {
    let mut app = app.lock().await;
    app.soloist_starting();
    app.soloist_notice(Notice::Restarting);
  }
  tokio::select! {
    _ = tokio::time::sleep(delay) => true,
    _ = shared.stop.notified() => false,
  }
}

/// Gives Soloist the API key through its `setup-api-key` command (the key goes to its stdin), so
/// the run needs no `-k` and the key never shows in the process list. False when that fails (an
/// older build without the command, a timeout): the run then passes `-k` as before.
async fn store_key(config: &Config) -> bool {
  use tokio::io::AsyncWriteExt;
  let mut command = quiet_command(&config.path);
  command
    .args(process::setup_args(&config.data_dir))
    .stdin(Stdio::piped())
    .stdout(Stdio::null());
  let Ok(mut child) = command.spawn() else {
    return false;
  };
  if let Some(mut stdin) = child.stdin.take() {
    let line = format!("{}\n", config.key.expose());
    if stdin.write_all(line.as_bytes()).await.is_err() {
      return false;
    }
  }
  match tokio::time::timeout(Duration::from_secs(15), child.wait()).await {
    Ok(Ok(status)) => status.success(),
    _ => false,
  }
}

fn spawn(config: &Config, key_stored: bool) -> std::io::Result<Child> {
  let mut command = quiet_command(&config.path);
  command
    .args(process::args(&SpawnPlan {
      device_name: &config.device_name,
      key: (!key_stored).then_some(&config.key),
      data_dir: &config.data_dir,
      cache_dir: &config.cache_dir,
      initial_volume: super::stream_gain::start_volume(config.initial_volume),
    }))
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
  #[cfg(target_os = "linux")]
  // SAFETY: prctl is async-signal-safe; the signal fires when the spawning thread exits.
  unsafe {
    command.pre_exec(|| {
      libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
      Ok(())
    });
  }
  command.spawn()
}

fn spawn_notice(config: &Config, error: &std::io::Error) -> Notice {
  match process::classify_spawn_error(error.kind(), error.raw_os_error()) {
    SpawnFailure::Missing => Notice::Missing(config.path.clone()),
    SpawnFailure::NotExecutable => Notice::NotExecutable(config.path.clone()),
    SpawnFailure::WrongCpu => Notice::WrongCpu,
    SpawnFailure::Other => Notice::StartFailed(error.to_string()),
  }
}

async fn drain(reader: impl AsyncRead + Unpin, events: UnboundedSender<LogEvent>, key: String) {
  let mut reader = BufReader::new(reader);
  let mut buf = Vec::new();
  loop {
    buf.clear();
    match reader.read_until(b'\n', &mut buf).await {
      Ok(0) | Err(_) => break,
      Ok(_) => {}
    }
    let line = logline::strip_ansi(String::from_utf8_lossy(&buf).trim_end());
    debug!("soloist: {}", logline::redact(&line, &key));
    if let Some(event) = logline::parse_line(&line) {
      let _ = events.send(event);
    }
  }
}

async fn write_commands<S>(
  mut sink: S,
  mut commands: UnboundedReceiver<QueuedCommand>,
  link: Weak<SoloistLink>,
) where
  S: Sink<Message> + Unpin,
{
  let mut gate = VolumeGate::default();
  loop {
    let deadline = gate.deadline();
    let queued = tokio::select! {
      command = commands.recv() => match command {
        Some(queued @ QueuedCommand { command: Command::SetVolume(volume), .. }) => {
          match gate.offer(volume, Instant::now()) {
            Some(volume) => QueuedCommand { command: Command::SetVolume(volume), ..queued },
            None => continue,
          }
        },
        Some(command) => command,
        None => break,
      },
      _ = sleep_until(deadline) => match gate.due(Instant::now()) {
        Some(volume) => QueuedCommand {
          command: Command::SetVolume(volume),
          activity_generation: None,
        },
        None => continue,
      },
    };
    // Check the activity generation after the sink is ready.
    if poll_fn(|cx| sink.poll_ready_unpin(cx)).await.is_err() {
      break;
    }
    let Some(link) = link.upgrade() else {
      break;
    };
    let submitted = link.submit_if_current(queued, |command| {
      sink.start_send_unpin(Message::Text(command.to_json().into()))
    });
    drop(link);
    let Some(submitted) = submitted else {
      continue;
    };
    if submitted.is_err() || sink.flush().await.is_err() {
      break;
    }
  }
}

async fn sleep_until(deadline: Option<Instant>) {
  match deadline {
    Some(deadline) => tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await,
    None => std::future::pending().await,
  }
}

fn read_pid(path: &Path) -> Option<u32> {
  std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn remove_stale(data_dir: &Path) {
  for file in STALE_FILES {
    let _ = std::fs::remove_file(data_dir.join(file));
  }
}

fn quiet_command(program: impl AsRef<std::ffi::OsStr>) -> ProcessCommand {
  let mut command = ProcessCommand::new(program);
  command
    .stdin(Stdio::null())
    .stderr(Stdio::null())
    .kill_on_drop(true);
  #[cfg(windows)]
  command.creation_flags(CREATE_NO_WINDOW);
  command
}

/// Stop a Soloist that spotatui spawned and lost (a hard kill), when it still runs.
async fn clear_orphan(config: &Config) {
  let (Some(ours), Some(theirs)) = (
    read_pid(&config.data_dir.join(CHILD_PID)),
    read_pid(&config.data_dir.join("soloist.pid")),
  ) else {
    return;
  };
  if ours != theirs {
    return;
  }
  let mut status = quiet_command(&config.path);
  status
    .args(["ctl", "status", "-D"])
    .arg(&config.data_dir)
    .stdout(Stdio::piped());
  let running = tokio::time::timeout(Duration::from_secs(3), status.output())
    .await
    .ok()
    .and_then(Result::ok)
    .and_then(|output| process::parse_ctl_status(&String::from_utf8_lossy(&output.stdout)));
  if running != Some(ours) {
    return;
  }
  warn!("soloist: stopping an orphaned child (pid {ours})");
  let pid = ours.to_string();
  #[cfg(windows)]
  let mut kill = {
    let mut kill = quiet_command("taskkill");
    kill.args(["/PID", &pid, "/F"]);
    kill
  };
  #[cfg(not(windows))]
  let mut kill = {
    let mut kill = quiet_command("kill");
    kill.args(["-TERM", &pid]);
    kill
  };
  let _ = kill.stdout(Stdio::null()).status().await;
  tokio::time::sleep(Duration::from_secs(2)).await;
}

/// SIGTERM first where spotatui can send it, then a hard kill.
async fn terminate(child: &mut Child) {
  #[cfg(target_os = "linux")]
  if let Some(pid) = child.id() {
    // SAFETY: a plain signal to our own child.
    unsafe {
      libc::kill(pid as libc::pid_t, libc::SIGTERM);
    }
    if tokio::time::timeout(Duration::from_secs(1), child.wait())
      .await
      .is_ok()
    {
      return;
    }
  }
  let _ = child.kill().await;
}

#[derive(Default)]
struct Seen {
  another_session: bool,
  expired: bool,
  logged_in: bool,
  pairing_shown: bool,
  expiry_warned: bool,
}

impl Seen {
  fn note(&mut self, event: &LogEvent) {
    match event {
      LogEvent::AnotherSession => self.another_session = true,
      LogEvent::Expired => self.expired = true,
      _ => {}
    }
  }

  fn exit(&self, status: std::io::Result<std::process::ExitStatus>, shared: &Shared) -> Exit {
    process::classify_exit(
      status.ok().and_then(|status| status.code()),
      shared.shutting_down.load(Ordering::SeqCst),
      self.another_session,
      self.expired,
    )
  }
}

/// The codec lines arrive one per line; the sample rate closes the set.
#[derive(Default)]
struct PendingQuality {
  codec: Option<String>,
  bitrate: Option<u32>,
}

fn expires_soon(count: u32, unit: &str) -> bool {
  unit.starts_with("hour") || unit.starts_with("minute") || (unit.starts_with("day") && count < 7)
}

/// The id and port from stdout, else from the files of this very child.
fn id_and_port_from_files(data_dir: &Path, pid: Option<u32>) -> (Option<String>, Option<u16>) {
  if pid.is_none() || read_pid(&data_dir.join("soloist.pid")) != pid {
    return (None, None);
  }
  let id = std::fs::read_to_string(data_dir.join(".device_id"))
    .ok()
    .map(|id| id.trim().to_string())
    .filter(|id| !id.is_empty());
  let port = std::fs::read_to_string(data_dir.join("ws.port"))
    .ok()
    .and_then(|port| port.trim().parse().ok());
  (id, port)
}

async fn connect(
  port: u16,
) -> Option<
  tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
> {
  let url = format!("ws://127.0.0.1:{port}");
  for _ in 0..10 {
    if let Ok((socket, _)) = tokio_tungstenite::connect_async(url.as_str()).await {
      return Some(socket);
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
  }
  None
}

/// Seed the quality keys for accounts that appeared since the spawn: `None` while Soloist
/// has written no account prefs yet, else whether Soloist must restart to read them.
fn seed_new_accounts(
  data_dir: &Path,
  quality: u8,
  normalize: bool,
  before: &BTreeSet<String>,
) -> Option<bool> {
  let present = prefs::user_dirs(data_dir);
  if present.is_empty() {
    return None;
  }
  let fresh = prefs::unseeded(&present, &prefs::seeded(data_dir));
  if fresh.is_empty() {
    return Some(false);
  }
  if let Err(error) = prefs::write_quality(data_dir, quality, normalize) {
    warn!("soloist: could not write the quality prefs: {error}");
    return Some(false);
  }
  let _ = prefs::mark_seeded(data_dir, &present);
  Some(fresh.iter().any(|user| !before.contains(user)))
}

async fn run_once(
  app: &Arc<Mutex<App>>,
  config: &Config,
  shared: &Shared,
  reactivate: bool,
  first_login: &mut bool,
) -> Outcome {
  if let Err(error) = std::fs::create_dir_all(&config.data_dir)
    .and_then(|_| std::fs::create_dir_all(&config.cache_dir))
  {
    return Outcome::Fatal(Notice::StartFailed(error.to_string()));
  }
  clear_orphan(config).await;
  remove_stale(&config.data_dir);
  match prefs::write_quality(&config.data_dir, config.quality, config.normalize) {
    Ok(0) => {}
    Ok(written) => {
      info!("soloist: set the quality and normalization keys in {written} prefs file(s)")
    }
    Err(error) => warn!("soloist: could not write the prefs keys: {error}"),
  }
  let users_before = prefs::user_dirs(&config.data_dir);
  let _ = prefs::mark_seeded(&config.data_dir, &users_before);

  let key_stored = store_key(config).await;
  if !key_stored {
    warn!(
      "soloist: could not store the API key with setup-api-key; passing it on the command line"
    );
  }
  let mut child = match spawn(config, key_stored) {
    Ok(child) => child,
    Err(error) => return Outcome::Fatal(spawn_notice(config, &error)),
  };
  #[cfg(windows)]
  let _job = job::Job::contain(&child);
  let pid = child.id();
  CHILD.store(pid.unwrap_or(0), Ordering::Relaxed);
  if let Some(pid) = pid {
    let _ = std::fs::write(config.data_dir.join(CHILD_PID), pid.to_string());
  }
  let (log_tx, mut log_rx) = mpsc::unbounded_channel();
  if let Some(stdout) = child.stdout.take() {
    tokio::spawn(drain(
      stdout,
      log_tx.clone(),
      config.key.expose().to_string(),
    ));
  }
  if let Some(stderr) = child.stderr.take() {
    tokio::spawn(drain(stderr, log_tx, config.key.expose().to_string()));
  }

  let mut seen = Seen::default();
  let mut device_id = None;
  let mut port = None;
  let deadline = tokio::time::Instant::now() + START_BUDGET;
  while device_id.is_none() || port.is_none() {
    tokio::select! {
      event = log_rx.recv() => match event {
        Some(event) => {
          seen.note(&event);
          match event {
            LogEvent::Ready { device_id: id } => device_id = Some(id),
            LogEvent::WsListening { port: listening } => port = Some(listening),
            _ => {}
          }
        }
        None => break,
      },
      status = child.wait() => return Outcome::Exited(seen.exit(status, shared)),
      _ = tokio::time::sleep_until(deadline) => break,
      _ = shared.stop.notified() => {
        terminate(&mut child).await;
        return Outcome::Exited(Exit::Stopped);
      }
    }
  }
  let (file_id, file_port) = id_and_port_from_files(&config.data_dir, pid);
  if device_id.is_some() && file_id.is_some() && device_id != file_id {
    warn!("soloist: the device id in the log and in .device_id disagree");
  }
  let (Some(device_id), Some(port)) = (device_id.or(file_id), port.or(file_port)) else {
    terminate(&mut child).await;
    return Outcome::NoWebSocket;
  };
  let Some(socket) = connect(port).await else {
    terminate(&mut child).await;
    return Outcome::NoWebSocket;
  };
  info!("soloist: running, WebSocket on port {port}");
  let (sink, mut stream) = socket.split();
  let (command_tx, command_rx) = mpsc::unbounded_channel();
  let link = Arc::new(SoloistLink::new(device_id, command_tx));
  let writer = tokio::spawn(write_commands(sink, command_rx, Arc::downgrade(&link)));
  if let Ok(mut slot) = shared.link.lock() {
    *slot = Some(link.clone());
  }
  app.lock().await.install_soloist_link(link.clone());
  if reactivate {
    link.send(Command::Activate);
  }

  let mut quality = PendingQuality::default();
  let mut log_open = true;
  let mut seed_restart = false;
  // Soloist writes a new account's prefs just after it reports the login.
  let mut seed_watch = false;
  let offline_at = tokio::time::Instant::now() + OFFLINE_AFTER;
  let mut offline_pending = !users_before.is_empty();
  let outcome = loop {
    tokio::select! {
      event = log_rx.recv(), if log_open => {
        let Some(event) = event else {
          log_open = false;
          continue;
        };
        seen.note(&event);
        match event {
          LogEvent::WaitingForLogin if !seen.pairing_shown => {
            seen.pairing_shown = true;
            notify(app, Notice::NotPaired).await;
          }
          LogEvent::LoginFailed => notify(app, Notice::BadKey).await,
          LogEvent::ExpiresIn { count, unit } if !seen.expiry_warned && expires_soon(count, &unit) => {
            seen.expiry_warned = true;
            notify(app, Notice::ExpiresSoon { count, unit }).await;
          }
          LogEvent::AverageBitrate(bitrate) => quality.bitrate = Some(bitrate),
          LogEvent::Codec(codec) => quality.codec = Some(codec),
          LogEvent::SampleRate(rate) => {
            if let Some(codec) = quality.codec.take() {
              let measured = StreamQuality {
                codec,
                sample_rate: Some(rate),
                bitrate: quality.bitrate.take(),
              };
              info!("soloist: streaming {}", measured.label());
              let previous = link.quality();
              link.set_quality(measured.clone());
              app.lock().await.note_soloist_quality(&link, previous, &measured);
            }
          }
          _ => {}
        }
      }
      message = stream.next() => match message {
        Some(Ok(Message::Text(text))) => {
          let Some(event) = protocol::parse_event(&text) else {
            continue;
          };
          if let Event::Error(message) = &event {
            debug!("soloist: command refused: {message}");
          }
          let logged_in = matches!(event, Event::Auth { logged_in: true, .. } | Event::State(_));
          app.lock().await.apply_soloist_event(&link, &event);
          if logged_in && !seen.logged_in {
            seen.logged_in = true;
            offline_pending = false;
            seed_watch = true;
            let startup = config.startup_behavior.filter(|_| *first_login);
            *first_login = false;
            app
              .lock()
              .await
              .soloist_logged_in(startup, config.startup_shuffle);
          }
          if seed_watch {
            if let Some(restart) = seed_new_accounts(
              &config.data_dir,
              config.quality,
              config.normalize,
              &users_before,
            ) {
              seed_watch = false;
              seed_restart = restart;
            }
          }
          let snapshot = link.snapshot();
          if seed_restart && !snapshot.status.is_playing() {
            notify(app, Notice::RestartingForQuality).await;
            terminate(&mut child).await;
            break Outcome::Restart { reactivate: snapshot.is_active };
          }
        }
        Some(Ok(_)) => {}
        Some(Err(_)) | None => {
          warn!("soloist: the WebSocket closed");
          terminate(&mut child).await;
          break Outcome::Exited(Exit::Crashed(None));
        }
      },
      status = child.wait() => break Outcome::Exited(seen.exit(status, shared)),
      _ = tokio::time::sleep_until(offline_at), if offline_pending => {
        offline_pending = false;
        notify(app, Notice::Offline).await;
      }
      _ = shared.stop.notified() => {
        terminate(&mut child).await;
        break Outcome::Exited(Exit::Stopped);
      }
      _ = shared.restart.notified() => {
        let snapshot = link.snapshot();
        if !snapshot.status.is_playing() && link.pressed() != Some(true) {
          terminate(&mut child).await;
          break Outcome::Restart { reactivate: snapshot.is_active };
        }
      }
    }
  };
  writer.abort();
  if let Ok(mut slot) = shared.link.lock() {
    *slot = None;
  }
  app.lock().await.uninstall_soloist_link(&link);
  let _ = std::fs::remove_file(config.data_dir.join(CHILD_PID));
  remove_stale(&config.data_dir);
  outcome
}

#[cfg(windows)]
mod job {
  use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
  use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
  };

  /// A job that kills Soloist when spotatui's handle closes, also on a hard kill of spotatui.
  pub struct Job(HANDLE);

  // SAFETY: a job handle is a kernel object handle, valid on any thread.
  unsafe impl Send for Job {}
  unsafe impl Sync for Job {}

  impl Job {
    pub fn contain(child: &tokio::process::Child) -> Option<Job> {
      let process = child.raw_handle()?;
      // SAFETY: plain Win32 calls on a fresh job handle and our own child's handle.
      unsafe {
        let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if handle.is_null() {
          return None;
        }
        let job = Job(handle);
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let limited = SetInformationJobObject(
          handle,
          JobObjectExtendedLimitInformation,
          std::ptr::from_ref(&info).cast(),
          std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        ) != 0;
        (limited && AssignProcessToJobObject(handle, process as HANDLE) != 0).then_some(job)
      }
    }
  }

  impl Drop for Job {
    fn drop(&mut self) {
      // SAFETY: the handle came from CreateJobObjectW and is closed once.
      unsafe {
        CloseHandle(self.0);
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[tokio::test]
  async fn queued_pauses_and_deactivation_do_not_survive_a_handoff() {
    for reactivated in [false, true] {
      let (link, mut commands) = SoloistLink::test_pair("dev");
      link.apply(&Event::Device { is_active: true });
      link.apply(&Event::Playback(Status::Playing));
      link.pause();
      link.send(Command::Deactivate);
      link.apply(&Event::Device { is_active: false });
      if reactivated {
        link.apply(&Event::Device { is_active: true });
        link.pause();
        link.send(Command::Deactivate);
      }
      commands.close();

      let (sink, mut written) = futures::channel::mpsc::unbounded::<Message>();
      write_commands(sink, commands, Arc::downgrade(&link)).await;

      if reactivated {
        for command in [Command::Pause, Command::Deactivate] {
          assert_eq!(
            written.next().await,
            Some(Message::Text(command.to_json().into()))
          );
        }
      }
      assert!(written.next().await.is_none());
    }
  }

  #[test]
  fn shutdown_leaves_playback_on_another_device_untouched() {
    for status in [
      Status::Playing,
      Status::Buffering,
      Status::Paused,
      Status::Idle,
    ] {
      assert!(shutdown_commands(false, status).is_empty(), "{status:?}");
    }
  }

  #[test]
  fn shutdown_pauses_active_soloist_before_deactivating_it() {
    for status in [Status::Playing, Status::Buffering] {
      assert_eq!(
        shutdown_commands(true, status),
        vec![Command::Pause, Command::Deactivate]
      );
    }
  }

  #[test]
  fn shutdown_deactivates_paused_or_idle_soloist_without_pausing_it() {
    for status in [Status::Idle, Status::Paused] {
      assert_eq!(shutdown_commands(true, status), vec![Command::Deactivate]);
    }
  }

  #[test]
  fn a_new_run_takes_the_volume_and_the_sound_settings_of_now() {
    let mut config = Config {
      path: "/old/soloist".into(),
      device_name: "old".into(),
      key: super::super::auth::key_with(Some("secret".to_string()), None).unwrap(),
      data_dir: "/data".into(),
      cache_dir: "/cache".into(),
      quality: 1,
      normalize: false,
      initial_volume: 80,
      startup_behavior: None,
      startup_shuffle: false,
    };
    let mut app = App::default();
    app.runtime_state.volume_percent = 20;
    app.user_config.behavior.normalize_volume = true;
    app.user_config.behavior.soloist_path = None;
    config.refresh(&app);
    assert_eq!(config.initial_volume, 20);
    assert!(config.normalize);
    assert_eq!(
      config.quality,
      app.user_config.behavior.soloist_audio_quality.enumeration()
    );
    assert_eq!(config.path, PathBuf::from("/old/soloist"), "none is set");
  }

  #[test]
  fn a_start_after_too_many_crashes_gets_one_try() {
    let shared = Shared::default();
    let now = Instant::now();
    for _ in 0..3 {
      assert!(note_crash(&shared, now).is_some());
    }
    assert_eq!(note_crash(&shared, now), None, "gives up");
    // A play press started it again and it crashed at once.
    assert_eq!(note_crash(&shared, now), None);
    assert!(note_crash(&shared, now + Duration::from_secs(700)).is_some());
  }

  #[test]
  fn a_stop_with_no_supervisor_does_not_stop_the_next_one() {
    let shared = Shared::default();
    shared.stop.notify_one();
    clear_stale_stop(&shared);
    assert!(futures::FutureExt::now_or_never(shared.stop.notified()).is_none());
  }

  #[test]
  fn the_seed_waits_for_the_account_prefs_then_restarts_once() {
    let dir = tempfile::tempdir().unwrap();
    let before = BTreeSet::new();
    assert_eq!(seed_new_accounts(dir.path(), 5, false, &before), None);

    let user = dir.path().join("settings").join("Users").join("someone");
    std::fs::create_dir_all(&user).unwrap();
    std::fs::write(user.join("prefs"), "app.first=1\n").unwrap();

    assert_eq!(seed_new_accounts(dir.path(), 5, false, &before), Some(true));
    let prefs = std::fs::read_to_string(user.join("prefs")).unwrap();
    assert!(
      prefs.contains("audio.play_bitrate_enumeration=5\n"),
      "{prefs}"
    );
    assert_eq!(
      seed_new_accounts(dir.path(), 5, false, &before),
      Some(false)
    );
  }
}
