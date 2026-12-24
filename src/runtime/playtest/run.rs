//! The live backend: the same scenarios against the real engine and Soloist with the user's own
//! login, in the `spotagui-playtest` binary (feature `playtest`). **The user starts it**
//! (`tools/playtest.sh --live`), or an agent with their yes for that run; CI never does.
//!
//! It opens no window and starts no login. It holds spotagui's single-instance lock for the whole
//! run. The engine reads and writes copies of `config.yml` and `state.yml` in a private folder
//! (`core/paths.rs:use_sandbox`), so the queue file, the play history, the settings and the volume
//! of the user are not touched; the login, the cache and Soloist's own folders are the real ones.
//! What it changes at Spotify (volume, shuffle, repeat, queue) is put back.

use super::live::{self, Args, Kind, Modes, Shelf, Undo, ENGINE_APP, LIVE};
use super::*;
use crate::egui_ui::link::Inbound;
use std::io::Write;
use std::path::Path;
use std::thread::JoinHandle;

/// `println!` that outlives a closed terminal: a panic there would skip the restore.
macro_rules! say {
  ($($arg:tt)*) => {
    let _ = writeln!(std::io::stdout(), $($arg)*);
  };
}

/// Runs `spotagui-playtest`; the exit code is 0 only when every step that ran passed.
pub fn run_playtest() -> i32 {
  let arguments: Vec<String> = std::env::args().skip(1).collect();
  let args = match live::parse_args(&arguments) {
    Ok(args) => args,
    Err(why) => {
      eprintln!("{why}\n\n{}", live::USAGE);
      return 2;
    }
  };
  match run(&args) {
    Ok(true) => 0,
    Ok(false) => 1,
    Err(why) => {
      eprintln!("not started: {why}");
      1
    }
  }
}

fn run(args: &Args) -> Result<bool, String> {
  // Before anything else: a running spotagui and this run would fight over one player. Held to
  // the end, so none can start meanwhile.
  let _lock =
    live::lock_refusal(crate::runtime::instance::acquire().map_err(|e| format!("{e:#}")))?;

  let config_dir = crate::core::paths::user_config_dir().ok_or("no home folder")?;
  let state_path = crate::core::state::default_state_path().map_err(|e| e.to_string())?;
  let facts = live::Facts {
    login: crate::core::auth::SpotifyLogin::cached().is_some(),
    config: std::fs::read_to_string(config_dir.join("config.yml")).ok(),
    state: state_path.is_file(),
    key: crate::infra::soloist::auth::current_key().is_some(),
    soloist_found: |path| Path::new(path).is_file(),
  };
  live::preflight(&facts)?;
  let volume = crate::core::state::load(&state_path)
    .map_err(|e| e.to_string())?
    .volume_percent;

  let scenarios = live::live_order(scenarios::all());
  say!(
    "The live playtest uses your real Spotify login, about {} minutes, no window.\n\
     It plays and queues songs of {} and your music folder, turns shuffle and repeat on and off \
     and sets the app's volume to {}; those are put back.\n\
     Spotify counts the songs as played, and it ends paused on a test song: what played before is \
     not resumed. It changes no playlist, like or library entry. Your queue file, play history \
     and settings are not touched.\n\
     Ctrl+C stops after the restore.\n\
     Type yes to start:",
    live::estimate_minutes(&scenarios),
    if args.mixed.is_some() {
      "the two playlists"
    } else {
      "the playlist"
    },
    args.volume
  );
  let _ = std::io::stdout().flush();
  let mut answer = String::new();
  if std::io::stdin().read_line(&mut answer).is_err() || answer.trim() != "yes" {
    say!("not started");
    return Ok(false);
  }

  std::fs::create_dir_all(&args.out).map_err(|e| e.to_string())?;
  let sandbox = args.out.join("private");
  let _ = std::fs::remove_dir_all(&sandbox);
  let prepared = prepare(&sandbox, &facts, &state_path, args.volume);
  let mut rows: Vec<Line> = Vec::new();
  let mut notes = Vec::new();
  let outcome = prepared.and_then(|()| {
    crate::core::paths::use_sandbox(sandbox.clone());
    let stop = Arc::new(AtomicBool::new(false));
    let mut engine = start_engine(&sandbox, Arc::clone(&stop))?;
    let outcome = play(
      args,
      &mut engine,
      scenarios,
      volume,
      &stop,
      &mut rows,
      &mut notes,
    );
    engine.quit();
    if stop.load(Ordering::Relaxed) {
      notes.push("interrupted by you".to_owned());
    }
    outcome
  });
  // The copies hold what config.yml holds.
  for copy in ["config/config.yml", "state/state.yml"] {
    let _ = std::fs::remove_file(sandbox.join(copy));
  }

  let passed = match outcome {
    Ok(passed) => passed,
    Err(why) => {
      say!("not finished: {why}");
      // The reason may name a path: it stays on the screen.
      notes.push("the run did not finish (the reason is in the terminal)".to_owned());
      false
    }
  };
  let report = live::report(&rows, &notes);
  say!("\n{report}");
  let path = args.out.join(format!(
    "report-{}.txt",
    chrono::Local::now().format("%Y%m%d-%H%M%S")
  ));
  match std::fs::write(&path, report) {
    Ok(()) => {
      say!("report: {}", path.display());
    }
    Err(e) => {
      say!("could not write the report: {e}");
    }
  }
  Ok(passed)
}

/// The private copies the engine works on. The volume is in the state from the start, so nothing
/// sounds before the run sets it.
fn prepare(
  sandbox: &Path,
  facts: &live::Facts,
  state_path: &Path,
  volume: u8,
) -> Result<(), String> {
  let fail = |e: anyhow::Error| format!("{e:#}");
  let (config_dir, state_dir) = (sandbox.join("config"), sandbox.join("state"));
  for dir in [sandbox, &config_dir, &state_dir] {
    crate::core::paths::ensure_private_dir(dir).map_err(fail)?;
  }
  let config = live::sandbox_config(facts.config.as_deref().unwrap_or_default())?;
  crate::core::auth::write_private_file_atomic(&config_dir.join("config.yml"), config.as_bytes())
    .map_err(fail)?;
  let state = std::fs::read(state_path).map_err(|e| e.to_string())?;
  let copy = state_dir.join("state.yml");
  crate::core::auth::write_private_file_atomic(&copy, &state).map_err(fail)?;
  crate::core::state::save(
    &copy,
    &crate::core::state::PersistedRuntimeState::volume_percent(volume),
  )
  .map_err(fail)
}

struct Engine {
  shared: Arc<crate::egui_ui::link::Shared>,
  settings: Arc<crate::egui_ui::settings::SettingsHandle>,
  pages: Arc<crate::egui_ui::cache::Pages>,
  inbox: tokio::sync::mpsc::UnboundedSender<Inbound>,
  /// Taken by the rig.
  link: Option<crate::egui_ui::link::UiLink>,
  thread: Option<JoinHandle<()>>,
}

impl Engine {
  /// The window closing: the engine saves (into the private folder), stops Soloist and ends.
  fn quit(&mut self) {
    let _ = self.inbox.send(Inbound::Quit);
    let Some(thread) = self.thread.take() else {
      return;
    };
    let done = wait("the engine to stop", 20, || {
      thread.is_finished().then_some(())
    });
    match done {
      Ok(()) => {
        let _ = thread.join();
      }
      Err(why) => {
        say!("{why}");
      }
    }
  }
}

/// The real engine on its own thread, as `spawn_engine` starts it, with the window's dispatch.
fn start_engine(sandbox: &Path, stop: Arc<AtomicBool>) -> Result<Engine, String> {
  let pages = Arc::new(crate::egui_ui::cache::Pages::open(
    sandbox.join("pages"),
    1 << 26,
    Duration::from_secs(1),
  ));
  let settings =
    crate::egui_ui::settings::SettingsHandle::new(sandbox.join("spotagui"), window_settings());
  let (ui_link, engine_link) = crate::egui_ui::link::pair(
    eframe::egui::Context::default(),
    crate::core::i18n::Language::En,
    Arc::clone(&pages),
    Arc::clone(&settings),
  );
  LIVE.store(true, Ordering::Relaxed);
  let thread = std::thread::Builder::new()
    .name("playtest-engine".into())
    .stack_size(16 * 1024 * 1024)
    .spawn(move || {
      let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("runtime");
      runtime.block_on(async move {
        stop_on_signals(stop);
        if let Err(e) = super::super::engine(engine_link).await {
          say!("the engine stopped: {e:#}");
        }
      });
      runtime.shutdown_timeout(Duration::from_secs(2));
    })
    .map_err(|e| e.to_string())?;
  Ok(Engine {
    shared: Arc::clone(&ui_link.shared),
    settings,
    pages,
    inbox: ui_link.inbox.clone(),
    link: Some(ui_link),
    thread: Some(thread),
  })
}

/// Ctrl+C, a closed terminal and `kill` all end the run through the restore.
fn stop_on_signals(stop: Arc<AtomicBool>) {
  use tokio::signal::unix::{signal, SignalKind};
  for kind in [
    SignalKind::interrupt(),
    SignalKind::terminate(),
    SignalKind::hangup(),
  ] {
    let stop = Arc::clone(&stop);
    match signal(kind) {
      Ok(mut asked) => {
        tokio::spawn(async move {
          while asked.recv().await.is_some() {
            say!("\ninterrupted: stopping after the restore");
            stop.store(true, Ordering::Relaxed);
          }
        });
      }
      Err(e) => {
        say!("no signal handler: {e}");
      }
    }
  }
}

/// Opens a playlist and waits for its page: all rows if they come within the time, the local ones
/// matched. Also says whether the page is the whole playlist.
fn open_live(
  shared: &crate::egui_ui::link::Shared,
  clicker: &Clicker,
  id: &str,
) -> Result<(Arc<CollectionView>, bool), String> {
  clicker.click(vec![Command::act(Action::Open(OpenTarget::Playlist {
    id: id.to_owned(),
    from_search: false,
  }))]);
  let key = format!("spotify:playlist:{id}");
  let page = || {
    shared
      .snapshot()
      .collections
      .playlist
      .clone()
      .filter(|view| view.key == key && !view.tracks.is_empty())
  };
  wait("the playlist page", 30, page)?;
  let whole = wait("the whole playlist", 30, || page().filter(|v| !v.has_more)).is_ok();
  // Local rows are matched to their files just after they load; some may have no file.
  let _ = wait("the local files", 5, || {
    let view = page()?;
    (0..view.len())
      .all(|row| view.local(row).is_none_or(|local| local.file.is_some()))
      .then_some(())
  });
  let view = page().ok_or("the playlist page went away")?;
  Ok((view, whole))
}

fn rows_of(view: &CollectionView, keys: &Keys) -> live::Rows {
  (0..view.len())
    .map(|row| {
      let Some(track) = view.tracks.get(row) else {
        return (Kind::Unusable, String::new());
      };
      let local = view.local(row);
      let file = local.and_then(|local| local.file.as_deref());
      let found = view.playable_track(row).is_some();
      (
        live::kind_of(local.is_some(), found, track.duration_ms),
        keys.key(file.or(track.uri.as_deref()), &track.name),
      )
    })
    .collect()
}

/// Waits for the engine and the lists, then runs what can run and restores.
fn play(
  args: &Args,
  engine: &mut Engine,
  scenarios: Vec<scenarios::Scenario>,
  volume: Option<u8>,
  stop: &Arc<AtomicBool>,
  report: &mut Vec<Line>,
  notes: &mut Vec<String>,
) -> Result<bool, String> {
  let shared = Arc::clone(&engine.shared);
  let ui_link = engine.link.take().ok_or("no window link")?;
  let clicker = Clicker::new(
    ui_link,
    Arc::clone(&engine.settings),
    Arc::clone(&engine.pages),
  );
  let waiting = |what: &str, seconds: u64, found: &mut dyn FnMut() -> bool| {
    wait(what, seconds, || {
      match &*shared.snapshot().phase {
        crate::egui_ui::Phase::Refused(why) | crate::egui_ui::Phase::Failed(why) => {
          return Some(Err(why.clone()));
        }
        crate::egui_ui::Phase::Crashed(why) => return Some(Err(why.clone())),
        _ => {}
      }
      if stop.load(Ordering::Relaxed) {
        return Some(Err("interrupted".to_owned()));
      }
      found().then_some(Ok(()))
    })?
  };
  say!("starting the engine...");
  waiting(
    "the engine (does spotagui have a question open? start it once)",
    60,
    &mut || {
      *shared.snapshot().phase == crate::egui_ui::Phase::Running && ENGINE_APP.get().is_some()
    },
  )?;
  let app = Arc::clone(ENGINE_APP.get().ok_or("no engine")?);
  waiting("Soloist to connect", 90, &mut || {
    app
      .blocking_lock()
      .soloist_link()
      .is_some_and(|link| link.snapshot().logged_in)
  })?;
  let local_view = || shared.snapshot().collections.local.clone();
  if waiting("the music folder's scan", 60, &mut || {
    local_view().is_some_and(|view| view.len() > 0)
  })
  .is_err()
  {
    notes.push("no local files found in the music folder".to_owned());
  }
  let local = local_view().unwrap_or_default();
  let (other, other_whole) = open_live(&shared, &clicker, &args.spotify)?;
  let (main, complete) = match &args.mixed {
    Some(mixed) => open_live(&shared, &clicker, mixed)?,
    None => (Arc::clone(&other), other_whole),
  };
  let keys = Keys::of(&[&main, &other, &local]);
  let mut shelf = Shelf {
    main: rows_of(&main, &keys),
    other: rows_of(&other, &keys),
    two: args.mixed.is_some(),
    complete,
    spare: false,
  };
  if !shelf.other.iter().any(|(kind, _)| *kind == Kind::Spotify) {
    return Err("the --spotify playlist holds no usable song".to_owned());
  }
  let in_main: HashSet<&str> = shelf.main.iter().map(|(_, key)| key.as_str()).collect();
  let spare_local = (0..local.len()).find(|&row| {
    local.tracks.get(row).is_some_and(|track| {
      track.duration_ms >= 15_000
        && track
          .uri
          .as_deref()
          .is_some_and(|uri| !in_main.contains(uri))
    })
  });
  shelf.spare = spare_local.is_some();

  // Before the first change: what to put back.
  let started = app
    .blocking_lock()
    .soloist_link()
    .map(|link| link.snapshot())
    .ok_or("Soloist went away")?;
  let before = Modes {
    shuffle: started.shuffle,
    repeat: match started.repeat {
      crate::infra::soloist::protocol::Repeat::Off => 0,
      crate::infra::soloist::protocol::Repeat::Context => 1,
      crate::infra::soloist::protocol::Repeat::Track => 2,
    },
  };
  let volume = volume.unwrap_or_else(|| shared.snapshot().playback.volume_percent);
  let mut rig = Rig {
    shared: Arc::clone(&shared),
    clicker,
    app,
    player: Player::Live,
    main,
    other,
    local,
    offset: 0,
    spare_local: spare_local.unwrap_or(0),
    extra: Vec::new(),
    keys,
    stop: Arc::clone(stop),
  };

  // A panic in a step must not skip the restore.
  let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
    rig.act(Action::SetVolume(args.volume));
    run_all(&mut rig, &shelf, scenarios, report)
  }));
  restore(&rig, before, volume, notes);
  match run {
    Ok(passed) => Ok(passed && !stop.load(Ordering::Relaxed)),
    Err(_) => Err("a step broke (the panic is above)".to_owned()),
  }
}

fn run_all(
  rig: &mut Rig,
  shelf: &Shelf,
  scenarios: Vec<scenarios::Scenario>,
  report: &mut Vec<Line>,
) -> bool {
  let mut passed = true;
  for mut scenario in scenarios {
    if rig.stop.load(Ordering::Relaxed) {
      break;
    }
    let (offset, steps, why) = live::pick(&scenario, shelf);
    let total = scenario.steps.len();
    scenario.steps.truncate(steps);
    if steps > 0 {
      rig.offset = offset;
      rig.extra = live::extra_rows(&shelf.other, &live::window(shelf, offset));
      reset(rig);
      // A real answer takes about half a second.
      passed &= run_scenario(rig, &scenario, "live", 500, 0, &mut |line| {
        say!(
          "{} / {}: {} (window {} ms, sound {} ms) {}",
          line[0],
          line[2],
          line[7],
          line[5],
          line[6],
          line[4]
        );
        report.push(line);
      });
    }
    if let Some(why) = why {
      let skipped = format!("{} of {total} steps", total - steps);
      say!("{}: {skipped} skipped: {why}", scenario.name);
      report
        .push([scenario.name, "live", &skipped, "-", &why, "-", "-", "SKIP"].map(str::to_owned));
    }
  }
  passed
}

/// A local file sounds: the window's session then holds shuffle and repeat. A click on a Spotify
/// song gives them back to Spotify's player.
fn leave_local_file(rig: &Rig) {
  let spotify = (0..rig.other.len()).find(|&row| rig.other.local(row).is_none());
  if let Some(row) = spotify {
    let all: Vec<usize> = (0..rig.other.len()).collect();
    for command in table::play(&rig.other, &all, row, false, Default::default()) {
      rig.click(command);
    }
    let _ = wait("a Spotify song", 15, || {
      let heard = rig.heard();
      (heard.playing && !heard.local).then_some(())
    });
  }
}

fn set_repeat(rig: &Rig, mode: u8) {
  for _ in 0..3 {
    let now = rig.look().repeat;
    if now == mode {
      break;
    }
    rig.act(Action::CycleRepeat);
    let _ = wait("repeat", 10, || (rig.look().repeat != now).then_some(()));
  }
}

/// Each scenario starts from the same state.
fn reset(rig: &Rig) {
  if rig.heard().local {
    leave_local_file(rig);
  }
  rig.act(Action::ClearQueue);
  rig.click(Command::Call(Call::CancelContextSwitch));
  rig.act(Action::SetShuffle(false));
  set_repeat(rig, 0);
  std::thread::sleep(Duration::from_secs(2));
}

fn restore(rig: &Rig, before: Modes, volume: u8, notes: &mut Vec<String>) {
  say!("restoring: pause, empty queue, shuffle, repeat, volume");
  let heard = rig.heard();
  for undo in live::restore_plan(heard.local, heard.playing, before, volume) {
    match undo {
      Undo::LeaveLocalFile => leave_local_file(rig),
      Undo::Pause => {
        if rig.look().playing {
          rig.act(Action::TogglePlayback);
          let _ = wait("the pause", 10, || (!rig.heard().playing).then_some(()));
        }
      }
      Undo::ClearQueue => rig.act(Action::ClearQueue),
      Undo::CancelSwitch => rig.click(Command::Call(Call::CancelContextSwitch)),
      Undo::Shuffle(on) => rig.act(Action::SetShuffle(on)),
      Undo::Repeat(mode) => set_repeat(rig, mode),
      Undo::Volume(volume) => rig.act(Action::SetVolume(volume)),
    }
  }
  let restored = wait("the restore", 15, || {
    let look = rig.look();
    (!look.playing && look.shuffle == before.shuffle && look.repeat == before.repeat).then_some(())
  });
  // The pump sends the volume after a short quiet.
  std::thread::sleep(Duration::from_secs(3));
  let was = format!(
    "volume {volume}, shuffle {}, repeat {}",
    before.shuffle, before.repeat
  );
  notes.push(match restored {
    Ok(()) => format!("restored: {was}"),
    Err(e) => format!("NOT fully restored ({e}). It was: {was}."),
  });
  say!("{}", notes.last().map_or("", String::as_str));
}
