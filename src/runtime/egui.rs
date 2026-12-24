//! spotagui's entry point. The main thread runs the egui window, which paints before anything
//! else happens. The engine (the shared boot, frontend runtime and tick loop) runs on one
//! background thread with its own tokio runtime, and talks to the window only through
//! `egui_ui::link`: view structs one way, commands the other. No loopback server, no page
//! bridge, no update checks: this frontend is the engine plus a window.

use super::bootstrap::{self, BootOptions};
use super::instance;
use super::library_sync;
use super::startup::{prepare_frontend, shutdown_frontend, FrontendHandles};
use crate::core::action::Action;
use crate::core::app::{App, DisplayDomain, MixedNext, PlaybackOwner};
use crate::core::driver::{Driver, TickEnv, VizNeed};
use crate::core::i18n::system_language;
use crate::core::state::PersistedRuntimeState;
use crate::egui_ui::cache::Outcome;
use crate::egui_ui::publish::{Lookup, Publisher};
use crate::egui_ui::viz::{self, Feed, BARS};
use crate::egui_ui::{self, Engine, EngineLink, Inbound, Load, Mode, Phase};
use crate::infra::network::mapping::playlist_items_page;
use crate::infra::network::requests::{
  is_forbidden_error, is_not_found_error, spotify_api_request_json_for, spotify_get_typed_for,
};
use crate::infra::network::IoEvent;
use anyhow::Result;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::Mutex;

#[path = "local_library.rs"]
mod local_library;
#[path = "mixed_read.rs"]
mod mixed_read;
#[path = "playlist_edits.rs"]
mod playlist_edits;
#[cfg(any(test, feature = "playtest"))]
#[path = "playtest/mod.rs"]
mod playtest;
#[cfg(all(feature = "playtest", not(test)))]
pub use playtest::run_playtest;
#[path = "smart_dj.rs"]
mod smart_dj;

/// The same stack the other windowed shim gives its engine thread.
const ENGINE_STACK: usize = 16 * 1024 * 1024;

/// How often the History list asks the engine for the listen log again (a listen only counts
/// after 30 seconds, so there is nothing to see sooner than this after a track change).
const HISTORY_EVERY: Duration = Duration::from_secs(60);

/// How long the runtime may take to wind down once the engine has saved and stopped.
const RUNTIME_WIND_DOWN: Duration = Duration::from_secs(2);

/// Runs spotagui: the window on this thread, the engine on another. Returns when the window
/// closed and the engine has saved its state and stopped.
pub fn run_spotagui() -> Result<()> {
  let began = Instant::now();
  // Before any thread exists: glibc's arena limit.
  mem::tune();
  let args: Vec<String> = std::env::args().skip(1).collect();
  // Everything that is not a start is answered before the lock, the log, the config, the login
  // or any window: a mistyped flag must never start the real player.
  match parse_args(&args) {
    Args::Help => {
      println!("{USAGE}");
      Ok(())
    }
    Args::Version => {
      println!("spotagui {}", env!("CARGO_PKG_VERSION"));
      Ok(())
    }
    Args::Unknown(arg) => {
      eprintln!("unknown argument: {arg}\n{USAGE}");
      std::process::exit(2);
    }
    // Safe at any time: no log file, no instance lock, no login, no network.
    Args::ProbeFirstFrame => egui_ui::run_window(Mode::Probe, began),
    // The engine's audio capture alone: no login, no Spotify, no window, no instance lock.
    Args::ProbeViz(seconds) => probe_viz(seconds),
    // Development flags: no engine, no lock, no login, so no Spotify. `--offline` still fetches
    // the real cover URLs of its pages over the network (plain HTTPS, no credentials);
    // `--write-demo-pages` touches no network.
    Args::WriteDemo(dir) => egui_ui::demo::write_pages(std::path::Path::new(&dir)),
    Args::Offline(dir) => {
      mem::start();
      egui_ui::run_window(Mode::Offline(dir), began)
    }
    Args::Start { debug } => {
      super::start_logging(debug)?;
      log::info!("spotagui {} starting up", env!("CARGO_PKG_VERSION"));
      mem::start();
      egui_ui::run_window(Mode::Engine(Box::new(spawn_engine)), began)
    }
  }
}

const USAGE: &str = "usage: spotagui [OPTION]

  (no arguments)             start the player
  --offline [DIR]            demo window, no engine and no login (pages from DIR)
  --write-demo-pages DIR     write the demo pages into DIR
  --probe-first-frame        time the first frame and exit
  --probe-viz [SECONDS]      read the audio capture for a while (default 5)
  --debug                    start the player with debug logging
  -h, --help                 show this text
  -V, --version              show the version";

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
enum Args {
  Start { debug: bool },
  Offline(Option<std::path::PathBuf>),
  WriteDemo(String),
  ProbeFirstFrame,
  ProbeViz(u64),
  Help,
  Version,
  Unknown(String),
}

/// Reads the arguments (without the program name). Help, the version and a bad argument win over
/// any mode wherever they stand.
fn parse_args(args: &[String]) -> Args {
  let mut mode = Args::Start { debug: false };
  let mut debug = false;
  let mut at = 0;
  // The value after a flag, when there is one that is not another flag.
  let value = |at: &mut usize| {
    let next = args.get(*at + 1).filter(|next| !next.starts_with('-'));
    if next.is_some() {
      *at += 1;
    }
    next.cloned()
  };
  while let Some(arg) = args.get(at) {
    match arg.as_str() {
      "--help" | "-h" => return Args::Help,
      "--version" | "-V" => return Args::Version,
      "--debug" => debug = true,
      "--probe-first-frame" => mode = Args::ProbeFirstFrame,
      "--probe-viz" => {
        mode = Args::ProbeViz(value(&mut at).and_then(|v| v.parse().ok()).unwrap_or(5));
      }
      "--offline" => mode = Args::Offline(value(&mut at).map(std::path::PathBuf::from)),
      "--write-demo-pages" => match value(&mut at) {
        Some(dir) => mode = Args::WriteDemo(dir),
        None => return Args::Unknown(format!("{arg} needs a folder")),
      },
      other => return Args::Unknown(other.to_owned()),
    }
    at += 1;
  }
  match mode {
    Args::Start { .. } => Args::Start { debug },
    other => other,
  }
}

#[cfg(test)]
mod args_tests {
  use super::*;

  fn parse(args: &[&str]) -> Args {
    parse_args(&args.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>())
  }

  #[test]
  fn no_arguments_start_the_player_and_debug_only_turns_the_log_up() {
    assert_eq!(parse(&[]), Args::Start { debug: false });
    assert_eq!(parse(&["--debug"]), Args::Start { debug: true });
  }

  #[test]
  fn the_development_modes_take_their_values() {
    assert_eq!(
      parse(&["--offline", "pages"]),
      Args::Offline(Some("pages".into()))
    );
    assert_eq!(parse(&["--offline"]), Args::Offline(None));
    assert_eq!(
      parse(&["--write-demo-pages", "d"]),
      Args::WriteDemo("d".into())
    );
    assert_eq!(parse(&["--probe-first-frame"]), Args::ProbeFirstFrame);
    assert_eq!(parse(&["--probe-viz"]), Args::ProbeViz(5));
    assert_eq!(parse(&["--probe-viz", "9"]), Args::ProbeViz(9));
  }

  #[test]
  fn help_version_and_unknown_arguments_never_start_anything() {
    assert_eq!(parse(&["--help"]), Args::Help);
    assert_eq!(parse(&["-h"]), Args::Help);
    assert_eq!(parse(&["--version"]), Args::Version);
    assert_eq!(parse(&["-V"]), Args::Version);
    assert_eq!(parse(&["--bogus"]), Args::Unknown("--bogus".into()));
    // Wherever it stands, and ahead of a mode.
    assert_eq!(
      parse(&["--offline", "x", "--bogus"]),
      Args::Unknown("--bogus".into())
    );
    assert_eq!(parse(&["--debug", "-h"]), Args::Help);
    assert_eq!(parse(&["stray"]), Args::Unknown("stray".into()));
    assert!(matches!(parse(&["--write-demo-pages"]), Args::Unknown(_)));
  }
}

#[cfg(test)]
mod crash_tests {
  use super::*;

  #[test]
  fn a_panic_of_the_engine_shows_in_the_window_and_an_orderly_end_does_not() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let shared = egui_ui::link::Shared::new(eframe::egui::Context::default());
    shared.update(|snapshot| snapshot.phase = Arc::new(Phase::Running));
    run_engine(&runtime, &shared, async { Ok(()) });
    assert_eq!(*shared.snapshot().phase, Phase::Running);
    run_engine(&runtime, &shared, async { panic!("a tick breaks") });
    assert!(matches!(&*shared.snapshot().phase, Phase::Crashed(_)));
  }
}

/// Starts the engine thread. The window is already up, so nothing here delays the first frame.
fn spawn_engine(link: EngineLink) -> Engine {
  let (stopped_tx, stopped) = mpsc::channel();
  let shared = Arc::clone(&link.shared);
  let spawned = std::thread::Builder::new()
    .name("spotagui-engine".into())
    .stack_size(ENGINE_STACK)
    .spawn(move || {
      let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
      {
        Ok(runtime) => runtime,
        Err(e) => {
          log::error!("could not build the tokio runtime: {e}");
          shared.update(|snapshot| {
            snapshot.phase = Arc::new(Phase::Failed(format!("tokio runtime: {e}")));
          });
          return;
        }
      };
      run_engine(&runtime, &shared, engine(link));
      let _ = stopped_tx.send(());
      runtime.shutdown_timeout(RUNTIME_WIND_DOWN);
    });
  if let Err(e) = spawned {
    log::error!("could not start the engine thread: {e}");
  }
  Engine { stopped }
}

/// Runs the engine to its end, and tells the window when that was no orderly one.
///
/// Why: a panic went past the `Err` check, so the window looked alive and every button did
/// nothing.
fn run_engine(
  runtime: &tokio::runtime::Runtime,
  shared: &egui_ui::link::Shared,
  engine: impl std::future::Future<Output = Result<()>>,
) {
  let run = std::panic::AssertUnwindSafe(|| runtime.block_on(engine));
  match std::panic::catch_unwind(run) {
    Ok(Ok(())) => {}
    Ok(Err(e)) => {
      log::error!("{e:#}");
      shared.update(|snapshot| snapshot.phase = Arc::new(Phase::Failed(format!("{e:#}"))));
    }
    Err(_) => engine_crashed(shared),
  }
}

/// The engine is gone: the window says so and its playhead stands still.
fn engine_crashed(shared: &egui_ui::link::Shared) {
  log::error!("spotagui's engine crashed (the panic is above and in spotatui_panic.log)");
  shared.update(|snapshot| {
    snapshot.phase = Arc::new(Phase::Crashed(
      "Something inside spotagui broke, and the buttons no longer do anything. Close the window \
       and start spotagui again. The log has the details."
        .to_owned(),
    ));
    if let Some(item) = Arc::make_mut(&mut snapshot.playback).item.as_mut() {
      item.is_playing = false;
    }
  });
}

/// Boot, then tick and apply commands until the window closes.
async fn engine(link: EngineLink) -> Result<()> {
  let EngineLink {
    shared,
    pages,
    inbox,
    questions,
    settings,
  } = link;
  bootstrap::init_audio_backend();
  bootstrap::install_panic_hook();
  let mut instance_lock = match instance::acquire() {
    Ok(lock) => lock,
    // The window stays up to say so; closing it ends the process.
    Err(e) if e.is::<instance::AlreadyRunning>() => {
      settings.stop_saving();
      shared.update(|snapshot| snapshot.phase = Arc::new(Phase::Refused(format!("{e:#}"))));
      return Ok(());
    }
    Err(e) => return Err(e),
  };
  if let Err(e) = crate::core::migrations::apply_legacy_state_file_migrations() {
    log::warn!("[state] failed to migrate legacy app data files: {e}");
  }
  // No auto-update: this binary is not the console one an update would replace.
  let options = BootOptions {
    system_language: Some(system_language()),
    config_path: None,
    tick_rate: None,
    subcommand: None,
    reconfigure_auth: false,
    play_file: None,
    no_update: true,
  };
  // The window answers the first-launch questions, so it is already up before boot asks them.
  let mut boot = bootstrap::boot(options, questions.clone(), &mut instance_lock).await?;
  // Nothing has started a player yet: this is the one place to ask before librespot could.
  if !hold_for_engine_choice(&mut boot, &questions, &settings).await? {
    // The window closed while the question was open: quit without starting native streaming.
    return Ok(());
  }
  let FrontendHandles {
    app,
    user_config,
    mpris,
    discord,
    history_collector,
  } = prepare_frontend(boot).await;
  // The live playtest reads the player's state from the engine it started.
  #[cfg(any(test, feature = "playtest"))]
  playtest::note_app(&app);
  shared.update(|snapshot| snapshot.phase = Arc::new(Phase::Running));
  // The engine's Global Song Counter became off by default; a config written earlier keeps its
  // old `true`, so it is switched off once (the Preferences row turns it on again).
  if settings.take_song_counter_reset() {
    app
      .lock()
      .await
      .apply(crate::core::action::Action::SetSetting {
        id: egui_ui::publish::SONG_COUNT.to_owned(),
        value: crate::core::action::SettingInput::Bool(false),
      });
  }
  let tick_rate = Duration::from_millis(user_config.behavior.tick_rate_milliseconds);
  let mut driver = Driver::new(mpris, discord);
  let dj_pages = Arc::clone(&pages);
  let mut publisher = Publisher::new(Arc::clone(&shared), pages);
  let serve = serve_until_quit(
    &app,
    &mut driver,
    inbox,
    tick_rate,
    &mut publisher,
    &shared,
    dj_pages,
  );
  let stop = tokio::select! {
    stop = serve => Some(stop),
    // Every command would go nowhere from here on: save, stop, and say so.
    () = super::pump::died().notified() => None,
  };
  // Save where the playhead ended and let the page writer finish before the process goes.
  publisher.finish(&*app.lock().await);
  leave_party_and_close(&app).await;
  shutdown_frontend(&app, &mut driver, history_collector, |_| {}).await;
  drop(driver);
  match stop {
    Some(Stop::Signal) => shared.close_window(),
    Some(_) => {}
    None => engine_crashed(&shared),
  }
  Ok(())
}

/// Closes the engine's command channel, after a party guest's player got its own queue, shuffle
/// and repeat back.
///
/// Why before: a closed channel drops what leaving sends, so the player kept the party's shuffle,
/// repeat or next song.
async fn leave_party_and_close(app: &Arc<Mutex<App>>) {
  if app.lock().await.party_leave_on_quit() {
    tokio::time::sleep(Duration::from_millis(400)).await;
  }
  app.lock().await.close_io_channel();
}

/// Soloist is compiled in and Spotify ships a build for this system.
fn soloist_available() -> bool {
  cfg!(feature = "soloist") && !cfg!(all(target_os = "macos", target_arch = "x86_64"))
}

/// Between `boot` (the config is loaded, no player started) and `prepare_frontend` (which starts
/// librespot or Soloist from `boot.user_config`): when the engine is librespot and the user has
/// not told spotagui to keep it, asks in the window and holds the startup until answered.
///
/// "Use Soloist" sets the engine on the `App` through its own settings write (`config.yml`, so
/// spotatui sees it too), mirrors it into `boot.user_config` (the copy `prepare_frontend`
/// reads, which equals what was just persisted) and drops the `ApplyPlaybackEngine` that write
/// queued, because the startup itself starts Soloist. "Keep" stores `keep_librespot`.
/// Returns false when the window closed before an answer.
async fn hold_for_engine_choice(
  boot: &mut bootstrap::Boot,
  questions: &Arc<egui_ui::Questions>,
  settings: &Arc<egui_ui::SettingsHandle>,
) -> Result<bool> {
  use egui_ui::engine_choice::{self, Answer};
  let facts = engine_choice::StartupFacts {
    engine_is_librespot: boot.user_config.behavior.playback_engine
      == crate::core::user_config::PlaybackEngine::Librespot,
    soloist_available: soloist_available(),
    streaming_on: boot.user_config.behavior.enable_streaming && boot.spotify.is_some(),
    keep_librespot: settings.get().keep_librespot,
  };
  if !engine_choice::should_ask(facts) {
    return Ok(true);
  }
  let asker = Arc::clone(questions);
  let reply = tokio::task::spawn_blocking(move || {
    asker.ask_choice(
      engine_choice::QUESTION_TITLE,
      engine_choice::QUESTION_BODY,
      engine_choice::USE_SOLOIST,
      engine_choice::KEEP_BUILT_IN,
    )
  })
  .await?;
  let use_soloist = match reply {
    Ok(use_soloist) => use_soloist,
    Err(_) if questions.is_window_closed() => return Ok(false),
    Err(e) => return Err(e),
  };
  let effect = engine_choice::effect(if use_soloist {
    Answer::UseSoloist
  } else {
    Answer::KeepBuiltIn
  });
  if effect.store_keep_librespot {
    settings.update(|settings| settings.keep_librespot = true);
    settings.wait_saved();
  }
  if effect.engine_becomes_soloist {
    use crate::core::user_config::PlaybackEngine;
    {
      let mut app = boot.app.lock().await;
      app.apply(crate::core::action::Action::SetSetting {
        id: engine_choice::ENGINE_ROW.to_owned(),
        value: crate::core::action::SettingInput::Text(engine_choice::SOLOIST.to_owned()),
      });
      if app.user_config.behavior.playback_engine != PlaybackEngine::Soloist {
        return Err(anyhow::anyhow!(
          "could not switch the playback engine to Soloist; the built-in player was not started"
        ));
      }
    }
    boot.user_config.behavior.playback_engine = PlaybackEngine::Soloist;
    // The startup starts Soloist; the switch the write queued would start it a second time.
    let mut others = Vec::new();
    while let Ok(event) = boot.sync_io_rx.try_recv() {
      if !matches!(event, IoEvent::ApplyPlaybackEngine) {
        others.push(event);
      }
    }
    let mut app = boot.app.lock().await;
    for event in others {
      app.dispatch(event);
    }
  }
  Ok(true)
}

/// Why the loop ended: the window closed, or a signal asked the process to stop.
#[derive(Debug, PartialEq, Eq)]
enum Stop {
  Window,
  Signal,
}

/// Completes at Ctrl-C or, on Unix, at SIGTERM (`kill`, the end of a desktop session): both save
/// and stop in order. Never completes when no handler can register, because a completed future
/// must not be polled again.
async fn stop_signal() {
  // The live playtest restores the player first, so Ctrl+C is its own.
  #[cfg(any(test, feature = "playtest"))]
  if playtest::owns_signals() {
    std::future::pending::<()>().await;
  }
  let ctrl_c = async {
    if let Err(e) = tokio::signal::ctrl_c().await {
      log::warn!("Ctrl-C handler unavailable: {e}");
      std::future::pending::<()>().await;
    }
  };
  let terminate = async {
    #[cfg(unix)]
    match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
      Ok(mut asked) => {
        if asked.recv().await.is_some() {
          return;
        }
      }
      Err(e) => log::warn!("SIGTERM handler unavailable: {e}"),
    }
    std::future::pending::<()>().await;
  };
  tokio::select! {
    () = ctrl_c => {}
    () = terminate => {}
  }
}

/// Ticks the driver, applies the window's actions and publishes what changed, until a quit.
async fn serve_until_quit(
  app: &Arc<Mutex<App>>,
  driver: &mut Driver,
  mut inbox: UnboundedReceiver<Inbound>,
  tick_rate: Duration,
  publisher: &mut Publisher,
  shared: &Arc<egui_ui::link::Shared>,
  dj_pages: Arc<egui_ui::cache::Pages>,
) -> Stop {
  let (dj_tx, mut dj_rx) = tokio::sync::mpsc::unbounded_channel::<smart_dj::Event>();
  let pages = Arc::clone(&dj_pages);
  let mut dj = smart_dj::Dj::new(dj_pages, dj_tx);
  dj.seed(&mut *app.lock().await);
  // The Local files list: scanned off the loop, whatever the Spotify session is doing.
  let (local_tx, mut local_rx) = tokio::sync::mpsc::unbounded_channel::<local_library::Event>();
  let mut local = local_library::Library::new(local_tx, std::env::var_os("HOME").map(Into::into));
  // A playlist that mixes Spotify songs with local files: the order reads and the library check.
  let (mixed_tx, mut mixed_rx) = tokio::sync::mpsc::unbounded_channel::<mixed_read::Read>();
  let mut mixed_seen = egui_ui::local_match::Matcher::default();
  // What the party was last told about the music folder (`App::set_party_files`).
  let mut party_seen: Option<(
    egui_ui::local_match::Matcher,
    Arc<egui_ui::model::CollectionView>,
  )> = None;
  let mut shuffle_hint: Option<(bool, Instant)> = None;
  driver.dispatch_startup(&mut *app.lock().await);
  // Nothing in the startup route loads the history the left column shows, so ask for it here;
  // the silent event does not navigate anywhere.
  request_history(&mut *app.lock().await);
  // The Queue tab lists Spotify's upcoming tracks: the engine fetches them on every playback
  // change from now on, and once playback is known.
  {
    let mut app = app.lock().await;
    app.keep_up_next_fresh();
    // The own queue is the master copy: Spotify's queue only carries it (core/queue_plan.rs).
    app.enable_queue_delegation();
  }
  let mut history_asked = Instant::now();
  // Home and the Library load once the session is up (it may come after the window), and the
  // window asks again when the user opens them.
  let mut catalogue_loaded = false;
  let mut ticks = tokio::time::interval(tick_rate);
  ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  let mut last_tick = Instant::now();
  // The visualizer: the capture runs only while its page is on screen and sound plays (see
  // `viz::Feed`), and its frames are read on their own clock, not at the tick rate.
  let available = crate::gui::visualizer::AVAILABLE;
  // The capture hears the sound after the volume: level the input before cava, so the bars do
  // not shrink with it (the terminal keeps cava's own behaviour; this is set only here).
  #[cfg(any(feature = "audio-viz", feature = "audio-viz-cpal"))]
  crate::infra::audio::normalise_input(true);
  let mut feed = Feed::default();
  let mut volume_watch = egui_ui::volume::Watch::default();
  let mut measured_for = None;
  let mut stream_gain = crate::infra::soloist::stream_gain::Controller::default();
  let mut frames = tokio::time::interval(VIZ_FRAME);
  frames.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
  let stop_signal = stop_signal();
  tokio::pin!(stop_signal);
  let (lookups_tx, mut lookups) = tokio::sync::mpsc::unbounded_channel::<(String, Lookup)>();
  // The view the record was last taught from: every change of an open page is a new view.
  let mut member_seen: Option<Arc<egui_ui::model::CollectionView>> = None;
  let (member_tx, mut member_rx) = tokio::sync::mpsc::unbounded_channel::<MemberEvent>();
  // The edits of playlists and liked songs leave one at a time, beside the pump.
  let (edits_tx, jobs) = tokio::sync::mpsc::unbounded_channel();
  let (edited_tx, mut edited) = tokio::sync::mpsc::unbounded_channel();
  tokio::spawn(playlist_edits::work(jobs, edited_tx));
  let mut reads = library_sync::Reads::default();
  // `app` is the locked state inside the loop's arms.
  let engine_app = app;
  let mut catch_up = library_sync::CatchUp::default();
  let (reachable_tx, mut reachable) = tokio::sync::mpsc::unbounded_channel::<bool>();
  let (credits_tx, mut credits) =
    tokio::sync::mpsc::unbounded_channel::<(String, Option<egui_ui::publish::Credits>)>();
  // Soloist's pushes (track, state, context, options, device) show at once, not at the next tick.
  let soloist_shown = app.lock().await.soloist_shown();
  loop {
    // A predicted song's end or time limit (`egui_ui/predict.rs`).
    let predicted = shared.predict_due();
    tokio::select! {
      () = tokio::time::sleep_until(predicted.unwrap_or_else(Instant::now).into()),
        if predicted.is_some() => shared.predict(),
      _ = ticks.tick() => {
        let now = Instant::now();
        let mut app = app.lock().await;
        feed.note(
          shared.viz.watched(now),
          sounding(&app),
          app.audio_capture_active,
          now,
        );
        // The Reactive glow asks the analyzer for a lighter smoothing while it is on screen; the
        // Bars and the Smooth glow keep the standard one.
        #[cfg(any(feature = "audio-viz", feature = "audio-viz-cpal"))]
        crate::infra::audio::set_noise_reduction(
          shared
            .viz
            .wants_fast_filter(now)
            .then_some(viz::REACTIVE_NOISE_REDUCTION),
        );
        let need = feed.wants_capture(available, now).then_some(VizNeed::Samples);
        driver.tick(&mut app, now - last_tick, tick_env(now, need));
        sync_volume(&mut app, &mut volume_watch, &mut stream_gain, now);
        let revisions = app.display_revisions();
        let revision = [DisplayDomain::Queue, DisplayDomain::Playback].map(|d| revisions.get(d));
        if measured_for.replace(revision) != Some(revision) {
          crate::infra::audio::measure::measure_soon(next_files(&app));
        }
        shared.viz.set_capture(feed.status(available, now));
        if !app.audio_capture_active {
          shared.viz.clear();
        }
        last_tick = now;
        if !catalogue_loaded && app.spotify_connected {
          catalogue_loaded = true;
          // The playlists are already asked for: by the startup, or by the login that connected.
          load_saved(&mut app);
          load(&mut app, Load::Home);
        }
        // What did not load (a start before the network is up) is asked for again.
        if catch_up.due(library_sync::incomplete(&app), now) {
          let tx = reachable_tx.clone();
          tokio::spawn(async move {
            let _ = tx.send(library_sync::reachable().await);
          });
        }
        reads.new_likes(&app, engine_app);
        reads.grow_playing(&mut app, engine_app, &shared.engine_snapshot(), now);
        if now.duration_since(history_asked) >= HISTORY_EVERY {
          history_asked = now;
          request_history(&mut app);
        }
        local.tick(
          app.user_config.behavior.local_music_path.as_deref(),
          shared.local_switches(),
        );
        publisher.set_matcher(local.matcher());
        mixed_read::sync(&mut app, &local.matcher(), &mut mixed_seen);
        // A party matches a song file's tags to this folder the way a playlist's local rows are.
        let (matcher, songs) = (local.matcher(), local.songs_view());
        let changed = party_seen
          .as_ref()
          .is_none_or(|(m, s)| !m.same_as(&matcher) || !Arc::ptr_eq(s, &songs));
        if changed {
          let resolve = matcher.clone();
          app.set_party_files(
            Arc::new(move |entry: &str| resolve.resolve(entry).file),
            &songs.tracks,
          );
          party_seen = Some((matcher, songs));
        }
        mixed_read::kick(&mut app, &local.matcher(), &mixed_tx);
        publisher.publish(&app, now);
        local.publish(shared);
        // A party guest plays the host's list: its Smart DJ waits until it leaves.
        if !app.party_guest_follows() {
          dj.tick(&mut app, &shared.engine_snapshot(), now);
        }
        dj.publish(shared);
        // A playlist page that is open whole teaches the membership record for free.
        teach_membership(shared, &mut member_seen);
        shared.membership.save_if_dirty();
        // The covers of an image-less playlist's first tracks, one playlist at a time, off
        // the engine's own queue: a plain read that touches no `App` state.
        // The playing track's album and artist ids, which the engine's playback view lacks.
        if let Some(uri) = publisher.credits_next(&app) {
          let tx = credits_tx.clone();
          tokio::spawn(async move {
            let found = track_credits(&uri).await;
            let _ = tx.send((uri, found));
          });
        }
        // Which tracks the user's own playlists hold, for the marks in "Add to playlist": one
        // playlist at a time, paced, the ones the picker lists first.
        if app.spotify_connected && app.playlists().is_some() {
          let editable: Vec<String> = app
            .editable_playlists()
            .iter()
            .map(|playlist| playlist.uri.clone())
            .collect();
          let busy = app.pending_playlist_open.is_some();
          if let Some(uri) = shared.membership.next(now, busy, &editable) {
            let tx = member_tx.clone();
            tokio::spawn(async move {
              let found = read_uris(&uri).await;
              let _ = tx.send(MemberEvent::Read(uri, found));
            });
          }
        }
        if let Some(uri) = publisher.backfill_next(&app, now) {
          let tx = lookups_tx.clone();
          tokio::spawn(async move {
            let found = first_covers(&uri).await;
            let _ = tx.send((uri, found));
          });
        }
      }
      Some(event) = member_rx.recv() => {
        let app = app.lock().await;
        member_event(shared, event);
        publisher.publish(&app, Instant::now());
      }
      Some(done) = edited.recv() => {
        let mut app = app.lock().await;
        playlist_edits::settle(&mut app, shared, publisher, &pages, done);
        app.note_display_changes();
        // The list is read whole again: its content teaches the marks afresh.
        member_seen = None;
        mixed_read::kick(&mut app, &local.matcher(), &mixed_tx);
        publisher.publish(&app, Instant::now());
      }
      Some(answers) = reachable.recv() => {
        let mut app = app.lock().await;
        catch_up.answered(answers, Instant::now());
        if answers {
          library_sync::ask_missing(&mut app);
        }
      }
      Some((uri, found)) = credits.recv() => {
        let app = app.lock().await;
        publisher.credits_done(&uri, found);
        publisher.publish(&app, Instant::now());
      }
      Some((uri, found)) = lookups.recv() => {
        let app = app.lock().await;
        publisher.backfill_done(&uri, found, Instant::now());
        publisher.publish(&app, Instant::now());
      }
      _ = frames.tick(), if feed.streaming(available, Instant::now()) => {
        if let Some(spectrum) = driver.spectrum(BARS) {
          shared.viz.publish(&spectrum.bands, Instant::now());
          shared.wake();
        }
      }
      // A command or a request that the pump has answered shows at once, not at the next tick.
      _ = super::pump::events_handled().notified() => {
        let app = app.lock().await;
        publisher.publish(&app, Instant::now());
      }
      _ = soloist_shown.notified() => {
        let app = app.lock().await;
        publisher.publish(&app, Instant::now());
      }
      Some(read) = mixed_rx.recv() => {
        let mut app = app.lock().await;
        if read.refused {
          app.mixed_order_refused(read.playlist);
        } else {
          app.mixed_order_read(read.playlist, read.entries);
        }
        mixed_read::kick(&mut app, &local.matcher(), &mixed_tx);
        publisher.publish(&app, Instant::now());
      }
      Some(event) = local_rx.recv() => {
        if local.on_event(event) {
          local.publish(shared);
          // The open playlist's local rows match against the new list.
          let app = app.lock().await;
          publisher.set_matcher(local.matcher());
          publisher.publish(&app, Instant::now());
        }
      }
      Some(event) = dj_rx.recv() => {
        let mut app = app.lock().await;
        dj.on_event(&mut app, event);
        dj.publish(shared);
        publisher.publish(&app, Instant::now());
      }
      message = inbox.recv() => match message {
        Some(Inbound::Call(egui_ui::link::Call::SmartDj(on))) => {
          let mut app = app.lock().await;
          if app.party_guest_refuses("The Smart DJ") {
            publisher.publish(&app, Instant::now());
            continue;
          }
          dj.toggle(&mut app, &shared.engine_snapshot(), on);
          dj.publish(shared);
          publisher.publish(&app, Instant::now());
        }
        // The rest of a saved list is read off the pump, all of it.
        Some(Inbound::Action(action))
          if matches!(*action, Action::LoadMore(target) if reads.rest_of(app, target)) => {}
        Some(Inbound::Action(action)) => {
          // The window is no web page: there is no origin to distrust, so the plain `apply`
          // (the page's `apply_page_action` only adds a guard against a page writing program paths).
          let mut app = app.lock().await;
          // While the Smart DJ order plays, Next goes down its order, not the playlist's.
          if matches!(*action, Action::NextTrack)
            && !app.party_guest_follows()
            && dj.intercept_next(&mut app, &shared.engine_snapshot())
          {
            publisher.publish(&app, Instant::now());
            continue;
          }
          // The maximum volume: the window sends the slider's own value, the engine gets the
          // capped one (`egui_ui::volume`).
          let engine = app.desired_volume().min(100) as u8;
          let step = app.user_config.behavior.volume_increment;
          // Another device's volume is no choice of the slider for what plays here.
          let elsewhere = app.another_device_sounds();
          egui_ui::volume::set_elsewhere(elsewhere);
          let cap = egui_ui::volume::cap();
          if !elsewhere {
            volume_watch.note_action(&action, engine, step, cap, Instant::now());
          }
          let action = egui_ui::volume::capped_with(
            *action,
            volume_watch.slider_or(engine, cap),
            step,
            cap,
          );
          // A whole-playlist Play of a playlist the engine knows holds local songs starts through
          // the mixed session (the first entry may be local, and the player would skip it). Any
          // other playlist starts plainly at once (no wait for an order): the tick adopts the
          // session when the order has been read.
          match &action {
            Action::SetShuffle(on) => shuffle_hint = Some((*on, Instant::now())),
            Action::PlayContext { uri, offset: None }
              if uri.starts_with("spotify:playlist:")
                && app.spotify_connected
                && app.mixed_known_with_local(uri) =>
            {
              let shuffle = shuffle_hint
                .filter(|(_, at)| at.elapsed() < Duration::from_secs(2))
                .map(|(on, _)| on);
              app.mixed_play(crate::core::app::MixedPlay {
                playlist: uri.clone(),
                order: None,
                shown: None,
                shuffle,
                target: crate::core::app::MixedTarget::First,
              });
              mixed_read::kick(&mut app, &local.matcher(), &mixed_tx);
              publisher.publish(&app, Instant::now());
              continue;
            }
            Action::AddTrackToPlaylist { playlist, .. }
            | Action::RemoveTrackFromPlaylist { playlist, .. } => {
              app.mixed_playlist_edited(playlist);
            }
            _ => {}
          }
          let edits_queue = matches!(
            action,
            Action::AddToQueue(_)
              | Action::QueueTrack(_)
              | Action::RemoveFromQueue { .. }
              | Action::ClearQueue
          );
          app.apply(action);
          if edits_queue {
            // The hand-over goes out with the edit, not at the next tick.
            app.flush_user_queue();
            app.refresh_up_next();
          }
          // A new music folder is picked up now, not at the next tick.
          local.tick(
          app.user_config.behavior.local_music_path.as_deref(),
          shared.local_switches(),
        );
          local.publish(shared);
          publisher.set_matcher(local.matcher());
          publisher.publish(&app, Instant::now());
        }
        Some(Inbound::Load(Load::LocalFiles)) => {
          local.rescan();
          local.publish(shared);
          let app = app.lock().await;
          publisher.set_matcher(local.matcher());
          publisher.publish(&app, Instant::now());
        }
        Some(Inbound::Load(what)) => {
          let mut app = app.lock().await;
          load(&mut app, what);
          publisher.publish(&app, Instant::now());
        }
        Some(Inbound::Call(call))
          if call.edits().is_some()
            || matches!(call, egui_ui::link::Call::ReadDescription { .. }) =>
        {
          let mut app = app.lock().await;
          let _ = edits_tx.send(playlist_edits::start(&mut app, call));
        }
        Some(Inbound::Call(call)) => {
          let mut app = app.lock().await;
          if let egui_ui::link::Call::TrackDetails { uri } = &call {
            publisher.watch_details(uri);
          }
          egui_ui::link::run_call(&mut app, call);
          app.flush_user_queue();
          mixed_read::kick(&mut app, &local.matcher(), &mixed_tx);
          publisher.publish(&app, Instant::now());
        }
        Some(Inbound::SearchPage { query, kind, offset }) => {
          let mut app = app.lock().await;
          app.request_search_page(&query, kind, offset);
          publisher.publish(&app, Instant::now());
        }
        Some(Inbound::DismissError) => {
          let mut app = app.lock().await;
          app.clear_api_error();
          publisher.publish(&app, Instant::now());
        }
        Some(Inbound::Quit) | None => return Stop::Window,
      },
      () = &mut stop_signal => return Stop::Signal,
    }
  }
}

/// What the membership reads report back.
enum MemberEvent {
  /// The whole content of a playlist as bare uris, or why it could not be read.
  Read(String, Result<Vec<String>, Outcome>),
}

/// Every uri of a playlist through the request funnel (one list read, no track lookups).
async fn read_uris(uri: &str) -> Result<Vec<String>, Outcome> {
  let Some(id) = uri.strip_prefix("spotify:playlist:") else {
    return Err(Outcome::Skip);
  };
  let path = format!("playlists/{id}/items");
  let query = [("uris_only", "1".to_owned())];
  match spotify_api_request_json_for(reqwest::Method::GET, &path, &query, None).await {
    Ok(value) => Ok(
      value["uris"]
        .as_array()
        .map(|list| {
          list
            .iter()
            .filter_map(|uri| uri.as_str().map(str::to_owned))
            .collect()
        })
        .unwrap_or_default(),
    ),
    Err(e) if is_forbidden_error(&e) || is_not_found_error(&e) => Err(Outcome::Skip),
    Err(e) => {
      log::debug!("[membership] {uri} not read: {e}");
      Err(Outcome::Stop)
    }
  }
}

/// `GET albums/{id}/tracks`, every page: the album's track uris in order (Smart DJ on an album).
async fn read_album_uris(uri: &str) -> Result<Vec<String>, Outcome> {
  let Some(id) = uri.strip_prefix("spotify:album:") else {
    return Err(Outcome::Skip);
  };
  let path = format!("albums/{id}/tracks");
  let mut uris = Vec::new();
  loop {
    let query = [
      ("limit", "50".to_owned()),
      ("offset", uris.len().to_string()),
    ];
    let page = spotify_api_request_json_for(reqwest::Method::GET, &path, &query, None)
      .await
      .map_err(|e| {
        log::debug!("[smart-dj] {uri} not read: {e}");
        Outcome::Stop
      })?;
    let items = page["items"].as_array().map_or(&[][..], Vec::as_slice);
    uris.extend(
      items
        .iter()
        .filter_map(|item| item["uri"].as_str().map(str::to_owned)),
    );
    let total = page["total"].as_u64().unwrap_or(0) as usize;
    if items.is_empty() || uris.len() >= total {
      return Ok(uris);
    }
  }
}

/// Tells the membership record what the open playlist page holds, once for every view of it: a
/// playlist can change on another device and keep its length, so only the view itself says whether
/// it is still the one the record knows. `seen` is that view.
fn teach_membership(
  shared: &Arc<egui_ui::link::Shared>,
  seen: &mut Option<Arc<egui_ui::model::CollectionView>>,
) {
  let snapshot = shared.snapshot();
  let Some(view) = snapshot.collections.playlist.as_ref() else {
    return;
  };
  let whole = view.kind == egui_ui::model::Kind::Playlist
    && !view.tracks.is_empty()
    && view.tracks.len() as u32 == view.total;
  let taught = seen.as_ref().is_some_and(|seen| Arc::ptr_eq(seen, view));
  // While an edit is under way the window's own marks are ahead of any view.
  if !whole || taught || shared.editing(&view.key) {
    return;
  }
  // A local row counts by its entry, so the picker's marks see it too.
  let held: Vec<String> = (0..view.tracks.len())
    .filter_map(|row| view.playlist_uri(row))
    .collect();
  shared
    .membership
    .set(&view.key, held.iter().map(String::as_str));
  *seen = Some(Arc::clone(view));
}

/// Applies a membership read to the record.
fn member_event(shared: &Arc<egui_ui::link::Shared>, event: MemberEvent) {
  let now = Instant::now();
  let MemberEvent::Read(uri, read) = event;
  match read {
    // Read while an edit is under way: it may lack it, so the window's own marks stay.
    Ok(_) if shared.editing(&uri) => shared.membership.done(&uri, &Outcome::Read, now),
    Ok(uris) => {
      shared.membership.set(&uri, uris.iter().map(String::as_str));
      shared.membership.done(&uri, &Outcome::Read, now);
    }
    Err(outcome) => shared.membership.done(&uri, &outcome, now),
  }
  shared.wake();
}

/// The album and the credited artists of one track through the request funnel. Nothing is
/// written to `App`.
async fn track_credits(uri: &str) -> Option<egui_ui::publish::Credits> {
  let id = uri.strip_prefix("spotify:track:")?;
  let path = format!("tracks/{id}");
  match spotify_get_typed_for::<rspotify::model::FullTrack>(&path, &[]).await {
    Ok(track) => {
      let info = crate::core::plugin_api::TrackInfo::from(&track);
      Some(egui_ui::publish::Credits {
        album_id: info.album_id,
        artists: info.artist_refs,
      })
    }
    Err(e) => {
      log::debug!("[credits] {uri} not read: {e}");
      None
    }
  }
}

/// How many tracks the background read asks for: enough to find four different covers.
const COVER_LOOKUP_TRACKS: u32 = 10;

/// The first tracks of a playlist through the request funnel (rate-limit window included), as
/// the cover URLs the track table would show. Nothing is written to `App`.
async fn first_covers(uri: &str) -> Lookup {
  let Some(id) = uri.strip_prefix("spotify:playlist:") else {
    return Lookup::Skip;
  };
  let query = [
    ("limit", COVER_LOOKUP_TRACKS.to_string()),
    ("offset", "0".to_owned()),
  ];
  let path = format!("playlists/{id}/items");
  match spotify_get_typed_for::<rspotify::model::Page<rspotify::model::PlaylistItem>>(&path, &query)
    .await
  {
    Ok(page) => {
      let page = playlist_items_page(&page);
      let covers = page
        .items
        .iter()
        .filter_map(|(_, item)| match item {
          crate::core::plugin_api::PlayableInfo::Track(track) => track.image_url.clone(),
          _ => None,
        })
        .collect();
      Lookup::Covers {
        covers,
        complete: page.next.is_none(),
      }
    }
    Err(e) if is_forbidden_error(&e) || is_not_found_error(&e) => Lookup::Skip,
    Err(e) => {
      log::debug!("[mosaic] {uri} not read: {e}");
      Lookup::Stop
    }
  }
}

/// What a page of the window refreshes. The same events the other frontends dispatch when they
/// open these screens, without their navigation. The playlists too, so what another device changed
/// shows: the engine keeps its whole list until a refresh is through, and own edits it does not
/// know of yet (`App::keep_own_edits`). The liked songs' count comes with the liked songs page,
/// which loads them all.
fn load(app: &mut App, what: Load) {
  if !app.spotify_connected {
    return;
  }
  match what {
    // The runtime's own list: handled in the loop, before this, with no session needed.
    Load::LocalFiles => {}
    Load::Home => {
      app.fetch_discover();
      request_history(app);
    }
    Load::Library => {
      app.dispatch(IoEvent::GetPlaylists);
      load_saved(app);
    }
    Load::Queue => app.refresh_up_next(),
  }
}

/// The first pages of the saved albums, artists and shows.
fn load_saved(app: &mut App) {
  app.dispatch(IoEvent::GetCurrentUserSavedAlbums(None));
  app.dispatch(IoEvent::GetFollowedArtists(None));
  app.dispatch(IoEvent::GetCurrentUserSavedShows(None));
}

/// Loads the recently played tracks (the engine's local listen log) for the History list.
fn request_history(app: &mut App) {
  if app.spotify_connected {
    app.dispatch(IoEvent::GetRecentlyPlayedSilent);
  }
}

/// What the driver needs from the frontend on each tick: the audio capture the visualizer page
/// asks for (the cover decoding is off for now).
fn tick_env(now: Instant, viz: Option<VizNeed>) -> TickEnv {
  TickEnv {
    now,
    viz,
    cover_art_full_image_support: false,
  }
}

/// How often the visualizer's frames are read while the capture runs: the mock's 30 Hz.
const VIZ_FRAME: Duration = Duration::from_millis(33);

/// The two things the window's volume does outside the engine's own paths, once per tick: a
/// changed maximum volume sends the volume again (the slider keeps its place), and MPRIS is told
/// the volume. The engine publishes the Volume property only when a librespot mixer or the
/// native fast path changes it, never at start and never under Soloist, where the volume goes
/// through the Web API path: `playerctl volume` therefore read the property's default, 1.0.
fn sync_volume(
  app: &mut App,
  watch: &mut egui_ui::volume::Watch,
  stream_gain: &mut crate::infra::soloist::stream_gain::Controller,
  now: Instant,
) {
  // Soloist's cap goes onto its audio stream (or, with no stream control, scales the volume);
  // every other engine applies the cap inside the player.
  let soloist = app.soloist_engine_selected();
  let (playing, track) = {
    let snapshot = app.playback_view().0.as_ref();
    (
      snapshot.is_some_and(|s| s.is_playing),
      snapshot.and_then(|s| s.item_uri.clone()),
    )
  };
  // A new Soloist process (start, restart) is unconfirmed: the volume stays scaled until a run
  // has set the stream's volume.
  let pid = crate::infra::soloist::supervisor::child_pid().filter(|_| soloist);
  // The stream method is off (`egui_ui::volume::STREAM_METHOD`): the engine volume is always the
  // slider scaled onto the cap, so the controller and the audio tools are never run.
  if egui_ui::volume::STREAM_METHOD {
    stream_gain.process(pid);
  }
  if egui_ui::volume::STREAM_METHOD
    && stream_gain.due(
      now,
      soloist,
      playing,
      egui_ui::volume::user_cap(),
      track.as_deref(),
    )
  {
    if let Some(pid) = crate::infra::soloist::supervisor::child_pid() {
      crate::infra::soloist::stream_gain::apply(pid, egui_ui::volume::stream_factor());
    }
  }
  egui_ui::volume::set_soloist(soloist);
  let elsewhere = app.another_device_sounds();
  egui_ui::volume::set_elsewhere(elsewhere);
  let engine = app.desired_volume().min(100) as u8;
  if elsewhere {
    // The maximum may change while the phone plays; under Soloist it scales the volume the next
    // local song or Soloist run starts at, so the saved one follows it.
    let own = watch.look_away(egui_ui::volume::user_cap());
    if let Some(own) = own.filter(|own| soloist && app.runtime_state.volume_percent != *own) {
      app.runtime_state.volume_percent = own;
      app.schedule_state_save(PersistedRuntimeState::volume_percent(own));
    }
  } else if let Some(resend) = watch.resend(engine, egui_ui::volume::cap(), now) {
    app.set_volume_percent(resend);
  }
  #[cfg(all(feature = "mpris", target_os = "linux"))]
  if let (Some(percent), Some(mpris)) = (watch.mpris(engine), app.mpris_manager.as_ref()) {
    mpris.set_volume(percent);
  }
  #[cfg(not(all(feature = "mpris", target_os = "linux")))]
  let _ = watch.mpris(engine);
}

/// The song files that can play after the playing song: a queued one, the playlist's next, the
/// next of the Local files page. They are measured while the playing song still runs.
fn next_files(app: &App) -> Vec<std::path::PathBuf> {
  let queued = (app.native_queue.iter()).filter_map(|track| track.uri.clone());
  // With no list of Spotify's: only the files that follow at once.
  let mixed = app.mixed_upcoming(&[]).unwrap_or_default();
  let mixed = mixed.into_iter().filter_map(|next| match next {
    MixedNext::Local { file, .. } => Some(file),
    MixedNext::Spotify(_) | MixedNext::Named { .. } => None,
  });
  let listed = (app.local_playback.as_ref()).and_then(|local| local.queue.get(local.index + 1));
  (queued.take(2))
    .chain(mixed.take(2))
    .chain(listed.cloned())
    .filter(|uri| uri.starts_with("file:"))
    .filter_map(|uri| crate::infra::local::file_uri_to_path(&uri).ok())
    .collect()
}

/// Whether this process makes sound the capture would hear: a player here owns playback, it is
/// playing, and the volume is above zero (the capture hears the whole computer).
fn sounding(app: &App) -> bool {
  let owns = matches!(
    app.playback_owner(),
    PlaybackOwner::Queue | PlaybackOwner::Decoded | PlaybackOwner::NativeSpotify
  ) || app.soloist_is_target();
  owns
    && app.desired_volume() > 0
    && app
      .playback_view()
      .0
      .as_ref()
      .is_some_and(|snapshot| snapshot.is_playing)
}

/// `--probe-viz [SECONDS]`: opens the engine's audio capture (the visualizer's own: PipeWire, the
/// cpal fallback) directly, with no driver, no config and no scripts, and prints one line a
/// second with the peak bar and the three band averages, then closes it and exits.
fn probe_viz(seconds: u64) -> Result<()> {
  bootstrap::init_audio_backend();
  let available = crate::gui::visualizer::AVAILABLE;
  println!("[probe-viz] capture available on this build: {available}; reading for {seconds} s");
  let capture = if available {
    crate::infra::audio::AudioCaptureManager::new(BARS)
  } else {
    None
  };
  let began = Instant::now();
  let mut last_line = began;
  let (mut peak, mut sums, mut reads) = (0.0_f32, [0.0_f32; 3], 0_u32);
  // The old thirds of the mirrored bars, for comparison with the true bands.
  let mut thirds_sum = [0.0_f32; 3];
  let mut seen_audio = false;
  while began.elapsed() < Duration::from_secs(seconds) {
    std::thread::sleep(VIZ_FRAME);
    let now = Instant::now();
    if let Some(spectrum) = capture.as_ref().and_then(|c| c.get_spectrum(BARS)) {
      let bands = viz::fold_spectrum(&spectrum.bands);
      let thirds = viz::fold_bands(&spectrum.bands);
      for (sum, third) in thirds_sum.iter_mut().zip(thirds) {
        *sum += third;
      }
      peak = peak.max(spectrum.bands.iter().copied().fold(0.0, f32::max));
      for (sum, band) in sums.iter_mut().zip(bands) {
        *sum += band;
      }
      reads += 1;
    }
    if now.duration_since(last_line) >= Duration::from_secs(1) {
      last_line = now;
      let mean = |k: usize| {
        if reads == 0 {
          0.0
        } else {
          sums[k] / reads as f32
        }
      };
      seen_audio |= peak > 0.001;
      println!(
        "[probe-viz] t={:>2}s capture={} peak={:.3} bass={:.3} mids={:.3} highs={:.3} reads={} \
         (calm thirds of the mirrored bars: {:.3} {:.3} {:.3})",
        began.elapsed().as_secs(),
        if capture.as_ref().is_some_and(|c| c.is_active()) {
          "open"
        } else {
          "closed"
        },
        peak,
        mean(0),
        mean(1),
        mean(2),
        reads,
        thirds_sum[0] / reads.max(1) as f32,
        thirds_sum[1] / reads.max(1) as f32,
        thirds_sum[2] / reads.max(1) as f32,
      );
      (peak, sums, reads, thirds_sum) = (0.0, [0.0; 3], 0, [0.0; 3]);
    }
  }
  let opened = capture.is_some();
  drop(capture);
  println!("[probe-viz] closed; heard audio = {seen_audio}; opened = {opened}");
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::egui_ui::demo;
  use crate::egui_ui::link::Shared;
  use crate::egui_ui::model::{CollectionView, Kind};

  const LIST: &str = "spotify:playlist:a";

  #[tokio::test]
  async fn closing_the_window_in_a_party_sends_a_guests_own_state_before_the_channel_closes() {
    let (tx, rx) = std::sync::mpsc::channel();
    let config = crate::core::user_config::UserConfig::new();
    let mut app = App::new(tx, config, Some(std::time::SystemTime::now()));
    app.enable_queue_delegation();
    app.set_party_session(Some(crate::infra::network::sync::PartySession {
      role: crate::infra::network::sync::PartyRole::Guest,
      code: "ABC123".into(),
      guests: Vec::new(),
      control_mode: Default::default(),
      host_name: "Host".into(),
      host_state_at: Some(Instant::now()),
    }));
    let mut context = crate::core::test_helpers::playing_with_art("a", "");
    context.shuffle_state = true;
    app.native_device_id = context.device.id.clone();
    app.current_playback_context = Some(context);
    let own = "spotify:track:0000000000000000000009";
    app.native_queue = vec![crate::core::test_helpers::queued_track(own, "Own")];
    app.party_park();
    rx.try_iter().count();

    leave_party_and_close(&Arc::new(Mutex::new(app))).await;
    let sent: Vec<IoEvent> = rx.iter().collect();
    assert!(sent
      .iter()
      .any(|event| matches!(event, IoEvent::Shuffle(true))));
    assert!(sent
      .iter()
      .any(|event| matches!(event, IoEvent::SetUserQueue(uris) if uris == &[own.to_string()])));
  }

  /// A song with an id of its own (a one-letter name).
  fn song(name: &str) -> crate::core::plugin_api::TrackInfo {
    demo::track(name, "x", u32::from(name.as_bytes()[0]))
  }

  fn show(shared: &Arc<Shared>, songs: &[&str]) {
    let tracks: Vec<_> = songs.iter().map(|name| song(name)).collect();
    let view = CollectionView {
      kind: Kind::Playlist,
      key: LIST.into(),
      total: tracks.len() as u32,
      tracks,
      ..CollectionView::default()
    };
    shared.update(|snapshot| {
      Arc::make_mut(&mut snapshot.collections).playlist = Some(Arc::new(view));
    });
  }

  #[test]
  fn a_playlist_that_changed_but_kept_its_length_teaches_its_marks_again() {
    let shared = Shared::new(eframe::egui::Context::default());
    let uri = |name: &str| song(name).uri.unwrap();
    let holds = |name: &str| shared.membership.contains(LIST, &uri(name));
    let mut seen = None;
    show(&shared, &["A", "B"]);
    teach_membership(&shared, &mut seen);
    assert_eq!((holds("A"), holds("C")), (Some(true), Some(false)));
    show(&shared, &["B", "C"]);
    teach_membership(&shared, &mut seen);
    assert_eq!((holds("A"), holds("C")), (Some(false), Some(true)));
    // The same view teaches once: the window's own marks are not overwritten by it.
    shared.membership.added(LIST, [uri("D").as_str()]);
    teach_membership(&shared, &mut seen);
    assert_eq!(holds("D"), Some(true));
    // Nor by a view that an edit under way is ahead of.
    shared.edit_sent(LIST);
    show(&shared, &["B"]);
    teach_membership(&shared, &mut seen);
    assert_eq!(holds("D"), Some(true));
  }

  #[test]
  fn opening_the_library_asks_for_the_playlists_too() {
    let (tx, events) = std::sync::mpsc::channel();
    let mut app = App::new(tx, crate::core::user_config::UserConfig::new(), None);
    app.spotify_connected = true;
    load(&mut app, Load::Library);
    let asked: Vec<IoEvent> = events.try_iter().collect();
    assert_eq!(asked.len(), 4);
    assert!(matches!(asked[0], IoEvent::GetPlaylists));
  }
}

/// Memory housekeeping of the window process (glibc malloc on Linux) and the optional
/// `SPOTAGUI_TRACE_MEM` log. Why: the start-up peaks (cover decodes on four workers, the library
/// JSON, mosaics) are freed inside the app but glibc keeps the pages in per-thread arenas, and
/// with ~40 threads that left ~130 MB of anonymous memory, nearly all of it untouched in swap.
mod mem {
  use std::time::{Duration, Instant};

  /// The arena limit when `SPOTAGUI_MALLOC_ARENAS` does not say otherwise; 0 there turns the
  /// whole tuning (limit and trims) off.
  const ARENAS: i32 = 2;
  /// The first trim comes this long after start, then at most one per [`TRIM_EVERY`].
  const FIRST_TRIM: Duration = Duration::from_secs(10);
  const TRIM_EVERY: Duration = Duration::from_secs(60);
  /// The thread looks at the process this often (and writes the trace line).
  const LOOK: Duration = Duration::from_secs(10);
  /// A trim waits while the process used more than this share of one CPU in the last look:
  /// it is not idle (a backfill, a decode burst, playback startup).
  const BUSY_SHARE: f64 = 0.05;
  const TRACE_ENV: &str = "SPOTAGUI_TRACE_MEM";

  fn arenas() -> i32 {
    std::env::var("SPOTAGUI_MALLOC_ARENAS")
      .ok()
      .and_then(|v| v.parse().ok())
      .unwrap_or(ARENAS)
  }

  /// Limits the malloc arenas. Call before any thread exists (a thread's arena is chosen when
  /// it first allocates), so first thing in `run_spotagui`.
  pub fn tune() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if arenas() > 0 {
      // SAFETY: `mallopt` only sets a process-wide tunable.
      unsafe { libc::mallopt(libc::M_ARENA_MAX, arenas()) };
    }
  }

  /// Gives free heap pages back to the kernel; the time it took, None where unsupported.
  fn trim() -> Option<Duration> {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
      let began = Instant::now();
      // SAFETY: `malloc_trim` is safe to call from any thread at any time.
      unsafe { libc::malloc_trim(0) };
      Some(began.elapsed())
    }
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    None
  }

  /// CPU time this process has used, all threads.
  fn cpu() -> Duration {
    #[cfg(target_os = "linux")]
    {
      let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
      };
      // SAFETY: `ts` is a valid out pointer.
      if unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut ts) } == 0 {
        return Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32);
      }
    }
    Duration::ZERO
  }

  /// The value in kB of `key` in a `/proc` file of the `Key:   N kB` form.
  fn kb(text: &str, key: &str) -> Option<u64> {
    text
      .lines()
      .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))?
      .split_whitespace()
      .next()?
      .parse()
      .ok()
  }

  /// One trace line: `RssAnon`, `RssFile`, `Pss_Anon`, `VmSwap` (kB), the malloc heap in use and
  /// free (kB), the last trim's duration (a loaded fallback font logs its own line, `glyphs.rs`).
  fn line(trim: Option<Duration>) -> String {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let rollup = std::fs::read_to_string("/proc/self/smaps_rollup").unwrap_or_default();
    let n = |v: Option<u64>| v.map_or("?".to_owned(), |v| v.to_string());
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    let heap = {
      // SAFETY: `mallinfo2` only reads the allocator's counters.
      let info = unsafe { libc::mallinfo2() };
      format!(
        "heap_used_kb={} heap_free_kb={} mmapped_kb={}",
        info.uordblks / 1024,
        info.fordblks / 1024,
        info.hblkhd / 1024
      )
    };
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    let heap = String::new();
    format!(
      "RssAnon_kb={} RssFile_kb={} Pss_Anon_kb={} VmSwap_kb={} {heap} trim_ms={}",
      n(kb(&status, "RssAnon")),
      n(kb(&status, "RssFile")),
      n(kb(&rollup, "Pss_Anon")),
      n(kb(&status, "VmSwap")),
      trim.map_or("-".to_owned(), |d| format!(
        "{:.2}",
        d.as_secs_f64() * 1000.0
      )),
    )
  }

  /// Starts the housekeeping thread: a trim 10 s in, then at most one a minute while the
  /// process is idle, and the trace line every 10 s when `SPOTAGUI_TRACE_MEM=<file>` is set.
  /// *Why a thread of its own:* the trim takes the arena locks for a few ms, and here it can
  /// stall neither the window's frame nor the engine's tick.
  pub fn start() {
    let trace = std::env::var_os(TRACE_ENV).map(std::path::PathBuf::from);
    let trimming = arenas() > 0 && cfg!(all(target_os = "linux", target_env = "gnu"));
    if trace.is_none() && !trimming {
      return;
    }
    let _ = std::thread::Builder::new()
      .name("spotagui-mem".into())
      .spawn(move || {
        let began = Instant::now();
        let mut last_trim: Option<Instant> = None;
        let mut last_took = None;
        let mut last_cpu = cpu();
        loop {
          std::thread::sleep(LOOK);
          let used = cpu();
          let idle = used.saturating_sub(last_cpu).as_secs_f64() / LOOK.as_secs_f64() < BUSY_SHARE;
          last_cpu = used;
          let due = match last_trim {
            None => began.elapsed() >= FIRST_TRIM,
            Some(at) => at.elapsed() >= TRIM_EVERY && idle,
          };
          if trimming && due {
            last_trim = Some(Instant::now());
            last_took = trim();
            log::debug!("malloc_trim took {last_took:?}");
          }
          if let Some(file) = &trace {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new()
              .create(true)
              .append(true)
              .open(file)
            {
              let _ = writeln!(f, "{:>5}s {}", began.elapsed().as_secs(), line(last_took));
            }
          }
        }
      });
  }

  #[cfg(test)]
  mod tests {
    use super::*;

    #[test]
    fn a_proc_status_value_is_read_by_its_key() {
      let text = "Name:\tx\nRssAnon:\t   1234 kB\nRssFile:\t 55 kB\nVmSwap:\t0 kB\n";
      assert_eq!(kb(text, "RssAnon"), Some(1234));
      assert_eq!(kb(text, "VmSwap"), Some(0));
      assert_eq!(kb(text, "Pss_Anon"), None);
    }
  }
}
