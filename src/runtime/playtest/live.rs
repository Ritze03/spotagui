//! The live backend: the same scenarios against the real app, engine and player with the user's
//! own login. **Only the user starts it** (`tools/playtest.sh --live`); no agent or CI does.
//!
//! What it touches: it plays and queues songs, changes volume, shuffle and repeat and puts them
//! back, and writes no playlist, like or library entry. The window's settings and page cache go
//! to a private folder. It refuses when spotagui runs (the engine's single-instance lock) and when
//! the own queue holds songs, which it would otherwise lose.

use super::*;
use std::io::Write;

/// Set once by the live run: the engine's `App`, and Ctrl+C is ours.
static LIVE: AtomicBool = AtomicBool::new(false);
static ENGINE_APP: OnceLock<Arc<Mutex<App>>> = OnceLock::new();

pub fn note_app(app: &Arc<Mutex<App>>) {
  if LIVE.load(Ordering::Relaxed) {
    let _ = ENGINE_APP.set(Arc::clone(app));
  }
}

pub fn owns_signals() -> bool {
  LIVE.load(Ordering::Relaxed)
}

/// What Soloist reports: the song, whether it runs, its place, shuffle and repeat.
pub(super) fn heard(
  app: &App,
) -> Option<(
  String,
  bool,
  u64,
  bool,
  crate::infra::soloist::protocol::Repeat,
)> {
  let link = app.soloist_link()?;
  let report = link.snapshot();
  let uri = report.item_uri.clone()?;
  // The title of the report's uri, from what the engine knows of it.
  let title = crate::infra::media_metadata::tracking_playback_snapshot(app)
    .filter(|item| item.item_uri.as_deref() == Some(uri.as_str()))
    .map_or(uri, |item| item.metadata.title);
  Some((
    title,
    report.status.is_playing(),
    report
      .position_at(chrono::Utc::now().timestamp_millis())
      .unwrap_or(0),
    report.shuffle,
    report.repeat,
  ))
}

/// The length of the Spotify song that plays.
pub(super) fn duration_ms(app: &Arc<Mutex<App>>) -> u64 {
  crate::infra::media_metadata::tracking_playback_snapshot(&app.blocking_lock())
    .map_or(180_000, |item| u64::from(item.metadata.duration_ms))
}

#[derive(Debug, PartialEq)]
struct Args {
  mixed: String,
  spotify: String,
  volume: u8,
}

/// The id of a playlist from its uri, link or id.
fn playlist_id(text: &str) -> Option<String> {
  let id = text
    .split('?')
    .next()?
    .rsplit([':', '/'])
    .next()?
    .to_owned();
  (id.len() == 22 && id.chars().all(|c| c.is_ascii_alphanumeric())).then_some(id)
}

fn read_args(env: impl Fn(&str) -> Option<String>) -> Result<Args, String> {
  if env("SPOTAGUI_PLAYTEST_LIVE").as_deref() != Some("yes-it-is-me") {
    return Err("the live playtest needs tools/playtest.sh --live".to_owned());
  }
  let list = |name: &str, flag: &str| {
    env(name)
      .as_deref()
      .and_then(playlist_id)
      .ok_or_else(|| format!("{flag} needs a playlist uri or link"))
  };
  Ok(Args {
    mixed: list("SPOTAGUI_PLAYTEST_MIXED", "--mixed")?,
    spotify: list("SPOTAGUI_PLAYTEST_SPOTIFY", "--spotify")?,
    volume: match env("SPOTAGUI_PLAYTEST_VOLUME") {
      Some(text) => text
        .parse()
        .ok()
        .filter(|v| *v <= 100)
        .ok_or("--volume needs 0 to 100")?,
      None => 0,
    },
  })
}

/// Where the rows of a playlist first match `LAYOUT`; `locals` says per row whether it is a
/// local file.
fn layout_at(locals: &[bool]) -> Option<usize> {
  let want: Vec<bool> = scenarios::LAYOUT.chars().map(|c| c == 'L').collect();
  locals.windows(want.len()).position(|rows| rows == want)
}

/// Puts volume, shuffle and repeat back and pauses, also when the run fails or panics.
struct Restore<'a> {
  rig: &'a Rig,
  volume: u8,
  shuffle: bool,
  repeat: u8,
}

impl Drop for Restore<'_> {
  fn drop(&mut self) {
    println!("restoring: pause, empty queue, shuffle, repeat, volume");
    let rig = self.rig;
    if rig.look().playing {
      rig.act(Action::TogglePlayback);
    }
    rig.act(Action::ClearQueue);
    rig.click(Command::Call(Call::CancelContextSwitch));
    rig.act(Action::SetShuffle(self.shuffle));
    for _ in 0..3 {
      if rig.look().repeat == self.repeat {
        break;
      }
      let now = rig.look().repeat;
      rig.act(Action::CycleRepeat);
      let _ = wait("repeat", 10, || (rig.look().repeat != now).then_some(()));
    }
    rig.act(Action::SetVolume(self.volume));
    let restored = wait("the restore", 15, || {
      let look = rig.look();
      (!look.playing && look.shuffle == self.shuffle && look.repeat == self.repeat).then_some(())
    });
    // The pump sends the volume after a short quiet.
    std::thread::sleep(Duration::from_secs(3));
    match restored {
      Ok(()) => println!("restored (volume {}).", self.volume),
      Err(e) => println!(
        "NOT fully restored ({e}). It was: volume {}, shuffle {}, repeat {}.",
        self.volume, self.shuffle, self.repeat
      ),
    }
  }
}

/// The real engine on its own thread, as `spawn_engine` starts it, with the window's dispatch.
fn start(home: &Path, args: &Args, stop: Arc<AtomicBool>) -> Result<Rig, String> {
  let pages = Arc::new(crate::egui_ui::cache::Pages::open(
    home.join("pages"),
    1 << 26,
    Duration::from_secs(1),
  ));
  let settings =
    crate::egui_ui::settings::SettingsHandle::new(home.join("spotagui"), window_settings());
  let (ui_link, engine_link) = crate::egui_ui::link::pair(
    eframe::egui::Context::default(),
    crate::core::i18n::Language::En,
    Arc::clone(&pages),
    Arc::clone(&settings),
  );
  let shared = Arc::clone(&ui_link.shared);
  LIVE.store(true, Ordering::Relaxed);
  let interrupted = Arc::clone(&stop);
  std::thread::Builder::new()
    .name("playtest-engine".into())
    .stack_size(16 * 1024 * 1024)
    .spawn(move || {
      let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("runtime");
      runtime.block_on(async move {
        tokio::spawn(async move {
          if tokio::signal::ctrl_c().await.is_ok() {
            println!("\ninterrupted: stopping after the restore");
            interrupted.store(true, Ordering::Relaxed);
          }
        });
        if let Err(e) = super::super::engine(engine_link).await {
          println!("the engine stopped: {e:#}");
        }
      });
    })
    .map_err(|e| e.to_string())?;
  let clicker = Clicker::new(ui_link, settings, pages);
  let waiting = |what: &str, seconds: u64, found: &mut dyn FnMut() -> bool| {
    wait(what, seconds, || {
      let view = shared.snapshot();
      if let crate::egui_ui::Phase::Refused(why) = &*view.phase {
        return Some(Err(format!("refused: {why}")));
      }
      if stop.load(Ordering::Relaxed) {
        return Some(Err("interrupted".to_owned()));
      }
      found().then_some(Ok(()))
    })?
  };
  waiting(
    "the engine (is a login or a question open in spotagui?)",
    60,
    &mut || {
      *shared.snapshot().phase == crate::egui_ui::Phase::Running && ENGINE_APP.get().is_some()
    },
  )?;
  let app = Arc::clone(ENGINE_APP.get().ok_or("no engine")?);
  if !app.blocking_lock().native_queue.is_empty() {
    return Err("your queue holds songs, which the playtest would lose: empty it first".to_owned());
  }
  waiting("Soloist to connect", 90, &mut || {
    app
      .blocking_lock()
      .soloist_link()
      .is_some_and(|link| link.snapshot().logged_in)
  })?;
  waiting(
    "the music folder's scan (set one in spotagui first)",
    180,
    &mut || {
      shared
        .snapshot()
        .collections
        .local
        .as_ref()
        .is_some_and(|view| view.len() > 0)
    },
  )?;
  let local = shared
    .snapshot()
    .collections
    .local
    .clone()
    .ok_or("no local songs")?;
  let other = open(&shared, &clicker, &args.spotify)?;
  if other.len() < 8 {
    return Err("the --spotify playlist needs at least 8 songs".to_owned());
  }
  let main = open(&shared, &clicker, &args.mixed)?;
  let locals: Vec<bool> = (0..main.len())
    .map(|row| main.local(row).is_some())
    .collect();
  let offset = layout_at(&locals).ok_or_else(|| {
    format!(
      "the --mixed playlist needs, somewhere in a row, the songs {} (S Spotify, L a local file \
       that is found in the music folder)",
      scenarios::LAYOUT
    )
  })?;
  let used: HashSet<&str> = (0..main.len())
    .filter_map(|row| main.local(row).and_then(|l| l.file.as_deref()))
    .collect();
  let spare_local = (0..local.len())
    .find(|&row| {
      local.tracks[row]
        .uri
        .as_deref()
        .is_some_and(|uri| !used.contains(uri))
    })
    .ok_or("every local song is in the --mixed playlist: one more is needed for the queue")?;
  Ok(Rig {
    shared,
    clicker,
    app,
    player: Player::Live,
    main,
    other,
    local,
    offset,
    spare_local,
    stop,
  })
}

#[test]
#[ignore = "only the user runs it: tools/playtest.sh --live"]
fn playtest_live() {
  let args = match read_args(|name| std::env::var(name).ok()) {
    Ok(args) => args,
    Err(why) => {
      println!("{why}");
      return;
    }
  };
  println!(
    "The live playtest uses your real Spotify login and takes a few minutes.\n\
     It plays and queues songs of the two playlists and your music folder, turns shuffle and \
     repeat on and off and sets the app's volume to {} (the sound of Soloist and of local files); \
     all three are put back. The songs count as played in your history. It pauses at the end and \
     does not resume what played before. It changes no playlist, like or library entry.\n\
     Type yes to start:",
    args.volume
  );
  std::io::stdout().flush().ok();
  let mut answer = String::new();
  if std::io::stdin().read_line(&mut answer).is_err() || answer.trim() != "yes" {
    println!("not started");
    return;
  }
  let home = std::env::var_os("SPOTAGUI_PLAYTEST_DIR")
    .map(PathBuf::from)
    .expect("the script names a folder");
  let stop = Arc::new(AtomicBool::new(false));
  let rig = match start(&home, &args, Arc::clone(&stop)) {
    Ok(rig) => rig,
    Err(why) => panic!("not started: {why}"),
  };
  let before = rig.look();
  let volume = rig.shared.snapshot().playback.volume_percent;
  let restore = Restore {
    rig: &rig,
    volume,
    shuffle: before.shuffle,
    repeat: before.repeat,
  };
  rig.act(Action::SetVolume(args.volume));
  let mut passed = true;
  for scenario in scenarios::all() {
    if stop.load(Ordering::Relaxed) {
      break;
    }
    // Each scenario starts from the same state.
    rig.act(Action::ClearQueue);
    rig.click(Command::Call(Call::CancelContextSwitch));
    rig.act(Action::SetShuffle(false));
    for _ in 0..2 {
      if rig.look().repeat != 0 {
        rig.act(Action::CycleRepeat);
        std::thread::sleep(Duration::from_secs(1));
      }
    }
    std::thread::sleep(Duration::from_secs(2));
    // A real answer takes about half a second.
    passed &= run_scenario(&rig, &scenario, "live", 500, 0);
  }
  drop(restore);
  assert!(
    passed && !stop.load(Ordering::Relaxed),
    "see the steps above"
  );
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn nothing_starts_without_the_flag_and_both_playlists() {
    let id = "37i9dQZF1DXcBWIGoYBM5M";
    let env = |live: &'static str, mixed: &'static str| {
      move |name: &str| match name {
        "SPOTAGUI_PLAYTEST_LIVE" => Some(live.to_owned()),
        "SPOTAGUI_PLAYTEST_MIXED" => Some(mixed.to_owned()),
        "SPOTAGUI_PLAYTEST_SPOTIFY" => Some(format!("spotify:playlist:{id}")),
        _ => None,
      }
    };
    let link = "https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M?si=x";
    assert!(read_args(env("", link)).is_err());
    assert!(read_args(env("yes-it-is-me", "")).is_err());
    assert_eq!(
      read_args(env("yes-it-is-me", link)),
      Ok(Args {
        mixed: id.to_owned(),
        spotify: id.to_owned(),
        volume: 0
      })
    );
  }

  #[test]
  fn the_layout_is_found_inside_a_longer_playlist() {
    let rows = |text: &str| text.chars().map(|c| c == 'L').collect::<Vec<_>>();
    assert_eq!(layout_at(&rows("SSLSLLSS")), Some(1));
    assert_eq!(layout_at(&rows("SSSSSSSS")), None);
  }
}
