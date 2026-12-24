//! The playtest (`tools/playtest.sh`, `superdoc/architecture/playtest.md`): the scenarios of
//! `scenarios.rs` driven through the window's own command dispatch into the real engine loop,
//! pump, routers and publisher, against a simulated Spotify (`spotify.rs`) or, only when the user
//! starts it, the real one (`live.rs`, `run.rs`). Each step is measured twice: until the window's
//! snapshot shows the result, and until the player reports it.
//!
//! The simulated side is compiled for tests only. The live side is its own binary
//! (`spotagui-playtest`, feature `playtest`), since a test build never reaches the user's files or
//! Spotify. A normal build holds none of this.
//!
//! Songs are told apart by uri (a local file by its `file://` uri); names are for the report.

mod live;
#[cfg(all(feature = "playtest", not(test)))]
mod run;
mod scenarios;
#[cfg(test)]
mod spotify;

use crate::core::action::{Action, OpenTarget};
use crate::core::app::App;
#[cfg(test)]
use crate::core::user_config::{PlaybackEngine, UserConfig};
use crate::egui_ui::link::{Call, Command};
use crate::egui_ui::model::{CollectionView, Repeat, Snapshot};
use crate::egui_ui::pages::table;
use crate::egui_ui::playtest_window::{self, Clicker};
use scenarios::{Do, Expect, Song, Sound, Step, Want};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
#[cfg(test)]
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
#[cfg(test)]
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

pub use live::{note_app, owns_signals};
#[cfg(all(feature = "playtest", not(test)))]
pub use run::run_playtest;

/// One line of the report: scenario, profile, step, expected, happened, window ms, sound ms, result.
type Line = [String; 8];

/// Every limit of the playtest, in one place.
mod limits {
  /// From a click until the window shows it. The window has to answer at once, whatever Spotify
  /// does (the user: "it should be fast in the GUI and handle the rest in the back").
  pub const WINDOW_MS: u64 = 50;
  /// The local player: a file is opened, decoded and started on this machine; the engine hears of
  /// its end at its next tick (250 ms).
  pub const LOCAL_MS: u64 = 300;
  /// Soloist's socket: 20 ms to the process and 20 ms for its report, plus the engine.
  pub const SOCKET_MS: u64 = 150;
  /// One Web API request: the answer's time plus this.
  pub const WEB_MS: u64 = 250;
  /// The silence allowed at a song's end: the engine detects it at its tick (250 ms) and starts
  /// the next one.
  pub const END_MS: u64 = 400;
}

/// The tags of the generated local files.
#[cfg(test)]
const ARTIST: &str = "Playtest Band";
#[cfg(test)]
const ALBUM: &str = "Playtest Album";
#[cfg(test)]
const LOCAL_MS: u64 = 20_000;

#[cfg(test)]
const MIXED_ID: &str = "000000000000000000mixd";
#[cfg(test)]
const OTHER_ID: &str = "000000000000000000othr";

/// Where the player's sound is read.
enum Player {
  #[cfg(test)]
  Sim(spotify::Shared),
  #[cfg_attr(test, allow(dead_code))]
  Live,
}

/// What the window shows and what is heard at one moment.
#[derive(Clone, Default, PartialEq)]
struct Look {
  now: String,
  playing: bool,
  position: u64,
  queue: Vec<String>,
  shuffle: bool,
  repeat: u8,
}

#[derive(Clone, Default)]
struct Heard {
  /// The song that sounds or is paused.
  now: String,
  playing: bool,
  position: u64,
  /// Everything that makes a sound right now.
  sounds: Vec<String>,
  shuffle: bool,
  repeat: u8,
  /// The song is a local file.
  local: bool,
}

struct Rig {
  shared: Arc<crate::egui_ui::link::Shared>,
  clicker: Clicker,
  app: Arc<Mutex<App>>,
  player: Player,
  /// The playlist under test, the Spotify-only one and the Local files list, as the window
  /// loaded them.
  main: Arc<CollectionView>,
  other: Arc<CollectionView>,
  local: Arc<CollectionView>,
  /// Where `LAYOUT` begins in the playlist under test, the local file to queue and the rows of
  /// the other playlist that are queued (`Song::Extra`).
  offset: usize,
  spare_local: usize,
  extra: Vec<usize>,
  keys: Keys,
  /// Set by Ctrl+C in a live run.
  stop: Arc<AtomicBool>,
}

/// The names of the songs by their key, the uri.
#[derive(Default)]
struct Keys {
  /// The rows of the three lists.
  listed: HashMap<String, String>,
  /// A local entry's uri (`spotify:local:…`) to its file's.
  alias: HashMap<String, String>,
  /// Songs heard or shown that no list holds.
  learned: RefCell<HashMap<String, String>>,
}

impl Keys {
  fn of(views: &[&CollectionView]) -> Keys {
    let mut keys = Keys::default();
    for view in views {
      for (row, track) in view.tracks.iter().enumerate() {
        if let Some(local) = view.local(row) {
          if let Some(file) = &local.file {
            keys.alias.insert(local.uri.clone(), file.clone());
            if let Some(uri) = &track.uri {
              keys.alias.insert(uri.clone(), file.clone());
            }
            keys.listed.insert(file.clone(), track.name.clone());
            continue;
          }
        }
        if let Some(uri) = &track.uri {
          keys.listed.insert(uri.clone(), track.name.clone());
        }
      }
    }
    keys
  }

  /// The key of a song the window or a player names. A uri no list holds (Spotify may play a
  /// relinked copy of a row) takes the row with its title, but only when no other has it.
  fn key(&self, uri: Option<&str>, title: &str) -> String {
    let uri = uri.map(|uri| self.alias.get(uri).map_or(uri, String::as_str));
    if let Some(uri) = uri.filter(|uri| self.listed.contains_key(*uri)) {
      return uri.to_owned();
    }
    let mut same = self.listed.iter().filter(|(_, name)| *name == title);
    if let (Some((key, _)), None) = (same.next(), same.next()) {
      return key.clone();
    }
    let key = uri.unwrap_or(title).to_owned();
    if !title.is_empty() {
      self
        .learned
        .borrow_mut()
        .insert(key.clone(), title.to_owned());
    }
    key
  }

  /// The song's title, never its uri: the report holds no ids.
  fn name(&self, key: &str) -> String {
    self
      .listed
      .get(key)
      .cloned()
      .or_else(|| self.learned.borrow().get(key).cloned())
      .unwrap_or_else(|| {
        if key.is_empty() {
          String::new()
        } else {
          "an unlisted song".to_owned()
        }
      })
  }
}

impl Rig {
  fn click(&self, command: Command) {
    self.clicker.click(vec![command]);
  }

  fn act(&self, action: Action) {
    self.click(Command::act(action));
  }

  /// The view and row of a song.
  fn place(&self, song: Song) -> (&CollectionView, usize) {
    match song {
      Song::Row(n) => (&self.main, self.offset + n),
      Song::First => (&self.main, 0),
      Song::Last => (&self.main, self.main.len() - 1),
      Song::Extra(n) => (
        &self.other,
        self.extra.get(n).copied().unwrap_or(usize::MAX),
      ),
      Song::Other(n) => (&self.other, n),
      Song::Local => (&self.local, self.spare_local),
    }
  }

  /// The key of the song at a place.
  fn song(&self, song: Song) -> String {
    let (view, row) = self.place(song);
    self.at(view, row)
  }

  fn at(&self, view: &CollectionView, row: usize) -> String {
    view.tracks.get(row).map_or_else(String::new, |track| {
      let file = view.local(row).and_then(|local| local.file.as_deref());
      self.keys.key(file.or(track.uri.as_deref()), &track.name)
    })
  }

  fn look(&self) -> Look {
    let view: Snapshot = self.shared.snapshot();
    let item = view.playback.item.as_ref();
    let playing = item.is_some_and(|item| item.is_playing);
    let duration = item.map_or(0, |item| item.duration_ms);
    Look {
      now: item.map_or_else(String::new, |item| {
        self.keys.key(item.uri.as_deref(), &item.title)
      }),
      playing,
      position: view.position.at(Instant::now(), playing, duration),
      queue: (0..view.queue.context_start())
        .filter_map(|at| {
          view
            .queue
            .row(at)
            .map(|row| self.keys.key(row.uri.as_deref(), &row.title))
        })
        .collect(),
      shuffle: view.playback.shuffle,
      repeat: match view.playback.repeat {
        Repeat::Off => 0,
        Repeat::Context => 1,
        Repeat::Track => 2,
      },
    }
  }

  fn heard(&self) -> Heard {
    use crate::infra::queue::QueueNowPlaying;
    let mut heard = Heard::default();
    let (remote, file, decoded) = {
      let app = self.app.blocking_lock();
      let remote = match &self.player {
        #[cfg(test)]
        Player::Sim(world) => {
          let (uri, playing, position) = spotify::heard(world);
          let (shuffle, repeat) = spotify::modes(world);
          let title = uri
            .rsplit(':')
            .next()
            .unwrap_or_default()
            .trim_start_matches('0')
            .to_owned();
          Some((uri, title, playing, position, shuffle, repeat))
        }
        Player::Live => live::heard(&app),
      };
      let session = |player: &crate::infra::audio::LocalPlayer| {
        (
          !player.is_paused() && !player.is_finished(),
          player.position().as_millis() as u64,
          !player.is_finished(),
        )
      };
      let file = match (&app.queue_now, &app.local_playback) {
        (Some(QueueNowPlaying::Decoded(slot)), _) => Some((
          slot.track.uri.clone().unwrap_or_default(),
          session(&slot.player),
        )),
        (_, Some(local)) => local
          .queue
          .get(local.index)
          .map(|uri| (uri.clone(), session(&local.player))),
        _ => None,
      };
      (remote, file, app.active_decoded_source())
    };
    if let Some((uri, title, playing, position, shuffle, repeat)) = remote {
      let song = self.keys.key(Some(&uri), &title);
      if playing {
        heard.sounds.push(song.clone());
      }
      heard.now = song;
      heard.playing = playing;
      heard.position = position;
      heard.shuffle = shuffle;
      heard.repeat = match repeat {
        crate::infra::soloist::protocol::Repeat::Off => 0,
        crate::infra::soloist::protocol::Repeat::Context => 1,
        crate::infra::soloist::protocol::Repeat::Track => 2,
      };
    }
    if let Some((uri, (playing, position, loaded))) = file {
      let song = self.keys.key(Some(&uri), "");
      if playing {
        heard.sounds.push(song.clone());
      }
      if playing || (decoded && loaded) {
        heard.now = song;
        heard.playing = playing;
        heard.position = position;
        heard.local = true;
      }
    }
    heard
  }

  /// Sends one click of a scenario, built from what the window shows now.
  fn run(&self, what: Do) {
    let snapshot = self.shared.snapshot();
    let row = |at: usize| snapshot.queue.row(at);
    let all: Vec<usize> = (0..self.main.len()).collect();
    let play = |at: usize| {
      for command in table::play(&self.main, &all, at, false, Default::default()) {
        self.click(command);
      }
    };
    match what {
      Do::Play(n) => play(self.offset + n),
      Do::PlayLast => play(self.main.len() - 1),
      Do::Next => self.act(Action::NextTrack),
      Do::Previous => self.act(Action::PreviousTrack),
      Do::Toggle => self.act(Action::TogglePlayback),
      Do::Seek(ms) => self.act(Action::SeekTo(ms as u32)),
      Do::Shuffle => self.act(Action::ToggleShuffle),
      Do::Repeat => self.act(Action::CycleRepeat),
      Do::Add(song) => {
        let (view, at) = self.place(song);
        if let Some(command) = table::queue(view, at) {
          self.click(command);
        }
      }
      Do::PlayNext(song) => {
        let (view, at) = self.place(song);
        if let Some(track) = view.playable_track(at) {
          self.click(Command::Call(Call::QueueNext(vec![track])));
        }
      }
      Do::Remove(at) => {
        if let Some(command) =
          row(at).and_then(|r| playtest_window::remove_entry(&snapshot.queue, &r, at))
        {
          self.click(command);
        }
      }
      Do::Move(from, to) => {
        // The window's drop: the gap before row `to`.
        for command in playtest_window::move_commands(&snapshot.queue.native, &[from], to) {
          self.click(command);
        }
      }
      Do::Clear => self.act(Action::ClearQueue),
      Do::PlayQueued(at) => {
        if let Some(command) =
          row(at).and_then(|r| playtest_window::play_entry(&snapshot.queue, &r, at))
        {
          self.click(command);
        }
      }
      Do::Switch => self.click(Command::Call(Call::SwitchContext {
        uri: self.other.key.clone(),
        name: "Other".to_owned(),
        start: crate::core::app::SwitchStart::Context,
        preview: self.other.tracks.iter().take(50).cloned().collect(),
      })),
      Do::Gap(ms) => std::thread::sleep(Duration::from_millis(ms)),
      Do::End => unreachable!("handled by the step"),
    }
  }
}

/// What a step expects, with its songs named.
struct Goal {
  now: Option<String>,
  playing: bool,
  queue: Vec<String>,
  position: Option<(u64, u64)>,
  shuffle: Option<bool>,
  repeat: Option<u8>,
  /// Songs played since the scenario began, for `Want::Fresh`.
  fresh_from: Option<(Vec<String>, HashSet<String>)>,
}

impl Goal {
  /// A song that runs has moved on by `elapsed` ms since the click: the place is judged as it was
  /// at the click.
  fn placed(&self, position: u64, elapsed: u64) -> bool {
    let run = if self.playing { elapsed } else { 0 };
    self
      .position
      .is_none_or(|(from, to)| position >= from && position.saturating_sub(run) <= to)
  }

  fn now_ok(&self, now: &str) -> bool {
    match (&self.now, &self.fresh_from) {
      (Some(want), _) => want == now,
      (None, Some((pool, seen))) => pool.iter().any(|s| s == now) && !seen.contains(now),
      (None, None) => true,
    }
  }

  fn window(&self, look: &Look, elapsed: u64) -> bool {
    self.now_ok(&look.now)
      && look.playing == self.playing
      && look.queue == self.queue
      && self.placed(look.position, elapsed)
      && self.shuffle.is_none_or(|on| look.shuffle == on)
      && self.repeat.is_none_or(|mode| look.repeat == mode)
  }

  fn sound(&self, heard: &Heard, elapsed: u64) -> bool {
    self.now_ok(&heard.now)
      && heard.playing == self.playing
      && self.placed(heard.position, elapsed)
      // With a local song the window's session holds these; the Spotify player does not sound.
      && (heard.local || self.shuffle.is_none_or(|on| heard.shuffle == on))
      && (heard.local || self.repeat.is_none_or(|mode| heard.repeat == mode))
  }

  fn describe(&self, keys: &Keys) -> String {
    let mut parts = Vec::new();
    match &self.now {
      Some(now) => parts.push(format!("now {}", keys.name(now))),
      None => parts.push("a fresh song".to_owned()),
    }
    parts.push(if self.playing { "playing" } else { "paused" }.to_owned());
    parts.push(format!("queue [{}]", names(keys, &self.queue)));
    if let Some((a, b)) = self.position {
      parts.push(format!("at {a}-{b}"));
    }
    if let Some(on) = self.shuffle {
      parts.push(format!("shuffle {on}"));
    }
    if let Some(mode) = self.repeat {
      parts.push(format!("repeat {mode}"));
    }
    parts.join(", ")
  }
}

fn names(keys: &Keys, songs: &[String]) -> String {
  let names: Vec<String> = songs.iter().map(|song| keys.name(song)).collect();
  names.join(" ")
}

/// Whether the counts a queue row went through run one way from `from` to `to`. A row shown
/// twice, or gone and back, does not.
fn steady(counts: &[usize], from: usize, to: usize) -> bool {
  let (low, high) = (from.min(to), from.max(to));
  let within = counts.iter().all(|c| (low..=high).contains(c));
  let one_way = if from <= to {
    counts.windows(2).all(|w| w[0] <= w[1])
  } else {
    counts.windows(2).all(|w| w[0] >= w[1])
  };
  within && one_way
}

/// Whether the counts rose at most to `peak` and then only fell, ending on `to`.
fn one_peak(counts: &[usize], peak: usize, to: usize) -> bool {
  let top = counts.iter().copied().max().unwrap_or(0);
  let at = counts.iter().position(|&c| c == top).unwrap_or(0);
  top <= peak
    && counts[..=at].windows(2).all(|w| w[0] <= w[1])
    && counts[at..].windows(2).all(|w| w[0] >= w[1])
    && counts.last() == Some(&to)
}

struct Outcome {
  expected: String,
  failures: Vec<String>,
  window_ms: Option<u64>,
  sound_ms: Option<u64>,
}

/// The songs heard so far, in order.
#[derive(Default)]
struct History {
  songs: Vec<String>,
}

fn limit_of(sound: Sound, answer_ms: u64) -> u64 {
  match sound {
    Sound::Local => limits::LOCAL_MS,
    Sound::Socket => limits::SOCKET_MS,
    Sound::Web => answer_ms + limits::WEB_MS,
    Sound::Gapless => limits::END_MS,
    Sound::EndWeb => answer_ms + limits::END_MS,
  }
}

fn goal_of(rig: &Rig, expect: &Expect, before: &Look, history: &History) -> Goal {
  // Shuffle picks from the whole playlist.
  let pool: Vec<String> = (0..rig.main.len())
    .map(|row| rig.at(&rig.main, row))
    .collect();
  let (now, fresh_from) = match expect.now {
    None => (Some(before.now.clone()), None),
    Some(Want::Is(song)) => (Some(rig.song(song)), None),
    Some(Want::Back) => (history.songs.iter().rev().nth(1).cloned(), None),
    Some(Want::Fresh) => (None, Some((pool, history.songs.iter().cloned().collect()))),
  };
  Goal {
    now,
    playing: expect.playing.unwrap_or(before.playing),
    queue: expect.queue.as_ref().map_or_else(
      || before.queue.clone(),
      |songs| songs.iter().map(|&s| rig.song(s)).collect(),
    ),
    position: expect.position,
    shuffle: expect.shuffle,
    repeat: expect.repeat,
    fresh_from,
  }
}

/// Runs one step and watches it. `answer_ms` is how long Spotify takes, `patience` how much
/// longer than the limit the step is watched.
fn step(rig: &Rig, step: &Step, history: &mut History, answer_ms: u64, lag_ms: u64) -> Outcome {
  let before = rig.look();
  let heard_before = rig.heard();
  let goal = goal_of(rig, &step.expect, &before, history);
  let sound_limit = limit_of(step.sound, answer_ms);
  let checks_sound = step.expect.now.is_some()
    || step.expect.playing.is_some()
    || step.expect.position.is_some()
    || step.expect.shuffle.is_some()
    || step.expect.repeat.is_some();
  let settle = Duration::from_millis((2 * answer_ms + 800).min(4_000) + lag_ms);
  let patience = Duration::from_millis(sound_limit + 2_500 + 2 * answer_ms + lag_ms);
  let natural = matches!(step.run.first(), Some(Do::End));
  let mut failures: Vec<String> = Vec::new();
  let fail = |failures: &mut Vec<String>, text: String| {
    if !failures.contains(&text) {
      failures.push(text);
    }
  };

  // Everything a step may make heard: what played before it and what it asks for.
  let mut allowed: HashSet<String> = heard_before.sounds.iter().cloned().collect();
  allowed.insert(heard_before.now.clone());
  allowed.extend(goal.now.clone());
  if let Some((pool, seen)) = &goal.fresh_from {
    allowed.extend(pool.iter().filter(|s| !seen.contains(*s)).cloned());
  }
  // Quick clicks pass through the songs between.
  if step.run.len() > 1 {
    let from = (0..scenarios::LAYOUT.len())
      .find(|&n| rig.song(Song::Row(n)) == before.now)
      .unwrap_or(0);
    allowed.extend((from..scenarios::LAYOUT.len()).map(|n| rig.song(Song::Row(n))));
    for what in &step.run {
      if let Do::Add(song) = what {
        allowed.insert(rig.song(*song));
      }
    }
  }

  let mut started = Instant::now();
  if natural {
    // A real song runs for minutes, so the engine has polled it long before it ends; here the
    // end follows the start at once, so wait for that poll first.
    if !heard_before.local {
      let polled = || {
        let app = rig.app.blocking_lock();
        crate::infra::media_metadata::raw_playback_snapshot(&app).is_some_and(|item| {
          rig.keys.key(item.item_uri.as_deref(), &item.metadata.title) == heard_before.now
        })
      };
      let _ = wait("the poll", 8 + 3 * answer_ms / 1_000, || {
        polled().then_some(())
      });
    }
    // The seek below must not fall on a time the song has passed.
    let heard_before = rig.heard();
    let length = match &rig.player {
      #[cfg(test)]
      Player::Sim(_) if goal_is_local(rig, &heard_before.now) => LOCAL_MS,
      #[cfg(test)]
      Player::Sim(_) => spotify::SONG_MS,
      // Real songs and files have their own lengths.
      Player::Live => live::duration_ms(&rig.app),
    };
    rig.act(Action::SeekTo(length.saturating_sub(1_500) as u32));
    let deadline = Instant::now() + Duration::from_millis(12_000 + 3 * answer_ms);
    let mut last = 0;
    loop {
      let heard = rig.heard();
      let gone = !heard.playing
        || heard.now != heard_before.now
        || (last > length / 2 && heard.position < 1_000);
      if gone {
        break;
      }
      last = heard.position;
      if Instant::now() > deadline || rig.stop.load(Ordering::Relaxed) {
        fail(&mut failures, "the song never ended".to_owned());
        break;
      }
      std::thread::sleep(Duration::from_millis(2));
    }
    started = Instant::now();
  } else {
    for &what in &step.run {
      rig.run(what);
    }
    // Quick clicks are measured from the last one.
    if step.run.len() > 1 {
      started = Instant::now();
    }
  }

  let mut window_at: Option<Duration> = None;
  let mut sound_at: Option<Duration> = None;
  let mut queue_counts: BTreeMap<String, Vec<usize>> = BTreeMap::new();
  let count = |rows: &[String], title: &str| rows.iter().filter(|r| *r == title).count();
  let titles: HashSet<String> = before.queue.iter().chain(&goal.queue).cloned().collect();
  let mut two_since: Option<Instant> = None;
  let (mut look, mut heard);
  let mut ended;
  loop {
    look = rig.look();
    heard = rig.heard();
    let at = started.elapsed();
    ended = at.as_millis() as u64;
    if window_at.is_none() && goal.window(&look, ended) {
      window_at = Some(at);
    }
    if sound_at.is_none() && goal.sound(&heard, ended) {
      sound_at = Some(at);
    }
    if window_at.is_some() && !goal.now_ok(&look.now) {
      fail(
        &mut failures,
        format!(
          "window showed the result, then went to {}",
          rig.keys.name(&look.now)
        ),
      );
    }
    for title in &look.queue {
      if !queue_counts.contains_key(title) {
        // It was not there until now.
        let start = if count(&before.queue, title) == 0 {
          vec![0]
        } else {
          Vec::new()
        };
        queue_counts.insert(title.clone(), start);
      }
    }
    for title in &titles {
      queue_counts.entry(title.clone()).or_default();
    }
    for (title, seen) in &mut queue_counts {
      let n = count(&look.queue, title);
      if seen.last() != Some(&n) {
        seen.push(n);
      }
    }
    for sound in &heard.sounds {
      if !allowed.contains(sound) {
        fail(
          &mut failures,
          format!("heard {}, which nothing lists", rig.keys.name(sound)),
        );
      }
    }
    if heard.sounds.len() > 1 {
      let since = *two_since.get_or_insert_with(Instant::now);
      if since.elapsed() > Duration::from_millis(100) {
        fail(
          &mut failures,
          format!(
            "two songs at once: {}",
            names(&rig.keys, &heard.sounds).replace(' ', " and ")
          ),
        );
      }
    } else {
      two_since = None;
    }
    let done = window_at.is_some() && (sound_at.is_some() || !checks_sound);
    let last = window_at
      .unwrap_or_default()
      .max(sound_at.unwrap_or_default());
    if (done && at > last + settle) || at > patience || rig.stop.load(Ordering::Relaxed) {
      break;
    }
    std::thread::sleep(Duration::from_millis(2));
  }

  for (title, counts) in &queue_counts {
    let from = count(&before.queue, title);
    let to = count(&goal.queue, title);
    let mut path = vec![from];
    path.extend(counts.iter().copied().skip_while(|&c| c == from));
    // A song the step itself adds may show and go again when the step then plays it.
    let added = step
      .run
      .iter()
      .filter(|what| matches!(what, Do::Add(song) if rig.song(*song) == *title))
      .count();
    let fine = if added > 0 && step.run.iter().any(|what| matches!(what, Do::Next)) {
      one_peak(&path, from + added, to)
    } else {
      steady(&path, from, to)
    };
    if !fine {
      let shown: Vec<String> = path.iter().map(usize::to_string).collect();
      fail(
        &mut failures,
        format!(
          "queue row {} was shown {} times in turn",
          rig.keys.name(title),
          shown.join(",")
        ),
      );
    }
  }

  // A natural end: the window is measured against the sound.
  let window_ms = window_at.map(|at| {
    let base = if natural {
      sound_at.unwrap_or_default()
    } else {
      Duration::ZERO
    };
    at.saturating_sub(base).as_millis() as u64
  });
  let sound_ms = sound_at
    .filter(|_| checks_sound)
    .map(|at| at.as_millis() as u64);
  if !goal.window(&look, ended) {
    let shows = format!(
      "window ends on {} ({}) at {} queue [{}] shuffle {} repeat {}",
      rig.keys.name(&look.now),
      if look.playing { "playing" } else { "paused" },
      look.position,
      names(&rig.keys, &look.queue),
      look.shuffle,
      look.repeat
    );
    fail(&mut failures, shows);
  }
  if checks_sound && !goal.sound(&heard, ended) {
    let plays = format!(
      "player ends on {} ({}) at {}",
      rig.keys.name(&heard.now),
      if heard.playing { "playing" } else { "paused" },
      heard.position
    );
    fail(&mut failures, plays);
  }
  match window_ms {
    None => fail(&mut failures, "window never showed it".to_owned()),
    Some(ms) if ms > limits::WINDOW_MS => {
      fail(
        &mut failures,
        format!("window over {} ms", limits::WINDOW_MS),
      );
    }
    Some(_) => {}
  }
  if checks_sound {
    match sound_ms {
      None => fail(&mut failures, "the player never did it".to_owned()),
      Some(ms) if ms > sound_limit => {
        fail(&mut failures, format!("sound over {sound_limit} ms"));
      }
      Some(_) => {}
    }
  }
  if history.songs.last() != Some(&heard.now) {
    // Back walks the history, it does not extend it.
    if matches!(step.expect.now, Some(Want::Back)) {
      history.songs.pop();
    } else {
      history.songs.push(heard.now.clone());
    }
  }
  Outcome {
    expected: goal.describe(&rig.keys),
    failures,
    window_ms,
    sound_ms,
  }
}

#[cfg(test)]
fn goal_is_local(rig: &Rig, song: &str) -> bool {
  rig
    .local
    .tracks
    .iter()
    .any(|track| track.uri.as_deref() == Some(song))
}

/// Runs every step and hands over a report line per step. True when all passed.
fn run_scenario(
  rig: &Rig,
  scenario: &scenarios::Scenario,
  name: &str,
  answer_ms: u64,
  lag_ms: u64,
  emit: &mut dyn FnMut(Line),
) -> bool {
  let mut history = History::default();
  let mut passed = true;
  let mut all_ok = true;
  for s in &scenario.steps {
    if rig.stop.load(Ordering::Relaxed) {
      return false;
    }
    let outcome = step(rig, s, &mut history, answer_ms, lag_ms);
    let ms = |v: Option<u64>| v.map_or_else(|| "-".to_owned(), |ms| ms.to_string());
    let happened = if outcome.failures.is_empty() {
      "ok".to_owned()
    } else {
      outcome.failures.join("; ")
    };
    let verdict = match (outcome.failures.is_empty(), passed) {
      (true, _) => "PASS",
      (false, true) => "FAIL",
      // An earlier step of this scenario already failed: this one may only follow from it.
      (false, false) => "FAIL*",
    };
    all_ok &= outcome.failures.is_empty();
    // Only a wrong state carries over to the steps after; a late one does not.
    passed &= outcome
      .failures
      .iter()
      .all(|f| f.starts_with("window over") || f.starts_with("sound over"));
    emit([
      scenario.name.to_owned(),
      name.to_owned(),
      s.name.to_owned(),
      outcome.expected,
      happened,
      ms(outcome.window_ms),
      ms(outcome.sound_ms),
      verdict.to_owned(),
    ]);
  }
  all_ok
}

/// Waits for `found`, at most `seconds`.
fn wait<T>(what: &str, seconds: u64, mut found: impl FnMut() -> Option<T>) -> Result<T, String> {
  let deadline = Instant::now() + Duration::from_secs(seconds);
  loop {
    if let Some(value) = found() {
      return Ok(value);
    }
    if Instant::now() > deadline {
      return Err(format!("timed out waiting for {what}"));
    }
    std::thread::sleep(Duration::from_millis(5));
  }
}

/// Opens a playlist the way a click in the sidebar does and waits for the whole page, local rows
/// matched to their files.
#[cfg(test)]
fn open(
  shared: &crate::egui_ui::link::Shared,
  clicker: &Clicker,
  id: &str,
) -> Result<Arc<CollectionView>, String> {
  clicker.click(vec![Command::act(Action::Open(OpenTarget::Playlist {
    id: id.to_owned(),
    from_search: false,
  }))]);
  let key = format!("spotify:playlist:{id}");
  wait("the playlist page", 30, || {
    let view = shared.snapshot().collections.playlist.clone()?;
    let matched =
      (0..view.len()).all(|row| view.local(row).is_none_or(|local| local.file.is_some()));
    (view.key == key && !view.has_more && !view.tracks.is_empty() && matched).then_some(view)
  })
}

/// spotagui's settings for a run: Local files on, everything else as new.
fn window_settings() -> crate::egui_ui::settings::Settings {
  crate::egui_ui::settings::Settings {
    use_local_files: true,
    local_scan_at_start: true,
    local_play_mixed: true,
    ..Default::default()
  }
}

#[cfg(test)]
/// A 20 s tone-free WAV with its tags.
fn write_wav(path: &Path, title: &str) {
  let rate = 8_000u32;
  let data = vec![0u8; rate as usize * 2 * (LOCAL_MS as usize / 1000)];
  let mut info = b"INFO".to_vec();
  for (id, value) in [(b"INAM", title), (b"IART", ARTIST), (b"IPRD", ALBUM)] {
    let mut value = value.as_bytes().to_vec();
    value.push(0);
    info.extend_from_slice(id);
    info.extend_from_slice(&(value.len() as u32).to_le_bytes());
    if value.len() % 2 == 1 {
      value.push(0);
    }
    info.extend(value);
  }
  let mut out = b"RIFF".to_vec();
  out.extend(((4 + 24 + 8 + info.len() + 8 + data.len()) as u32).to_le_bytes());
  out.extend_from_slice(b"WAVEfmt ");
  out.extend(16u32.to_le_bytes());
  out.extend(1u16.to_le_bytes());
  out.extend(1u16.to_le_bytes());
  out.extend(rate.to_le_bytes());
  out.extend((rate * 2).to_le_bytes());
  out.extend(2u16.to_le_bytes());
  out.extend(16u16.to_le_bytes());
  out.extend_from_slice(b"LIST");
  out.extend((info.len() as u32).to_le_bytes());
  out.extend(info);
  out.extend_from_slice(b"data");
  out.extend((data.len() as u32).to_le_bytes());
  out.extend(data);
  std::fs::write(path, out).expect("write a test song");
}

#[cfg(test)]
fn simulated_playlists() -> Vec<spotify::Playlist> {
  let row = |title: String, local: bool| spotify::Row {
    local_uri: local.then(|| crate::core::local_entry::build_uri(ARTIST, ALBUM, &title, LOCAL_MS)),
    title,
  };
  let (mut online, mut local) = (0, 0);
  let mixed = scenarios::LAYOUT
    .chars()
    .map(|kind| {
      let (letter, n) = if kind == 'L' {
        (&'L', &mut local)
      } else {
        (&'S', &mut online)
      };
      let title = format!("{letter}{n}");
      *n += 1;
      row(title, kind == 'L')
    })
    .collect();
  let other = (0..4)
    .map(|n| format!("T{n}"))
    .chain((0..4).map(|n| format!("X{n}")))
    .map(|title| row(title, false))
    .collect();
  vec![
    spotify::Playlist {
      id: MIXED_ID.to_owned(),
      rows: mixed,
    },
    spotify::Playlist {
      id: OTHER_ID.to_owned(),
      rows: other,
    },
  ]
}

#[cfg(test)]
/// The engine over the simulated Spotify, with its window dispatch.
fn simulated(home: &Path, profile: spotify::Profile) -> Result<Rig, String> {
  let music = home.join("music");
  std::fs::create_dir_all(&music).map_err(|e| e.to_string())?;
  for n in 0..4 {
    write_wav(&music.join(format!("L{n}.wav")), &format!("L{n}"));
  }
  // The login the pump asks about; nothing reads its content, every request goes to the fake.
  let cache =
    crate::infra::spotify::credentials::get_default_cache_path().ok_or("no cache folder")?;
  std::fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
  std::fs::write(
    cache.join("credentials.json"),
    r#"{"username":"playtest","auth_type":1,"auth_data":"cGxheXRlc3Q="}"#,
  )
  .map_err(|e| e.to_string())?;

  let pages = Arc::new(crate::egui_ui::cache::Pages::open(
    home.join("pages"),
    1 << 24,
    Duration::from_millis(50),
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

  let (io_tx, io_rx) = std::sync::mpsc::channel();
  let mut config = UserConfig::new();
  config.behavior.local_music_path = Some(music.to_string_lossy().into_owned());
  config.behavior.playback_engine = PlaybackEngine::Soloist;
  config.behavior.enable_global_song_count = false;
  config.behavior.enable_discord_rpc = false;
  let mut app = App::new(io_tx, config, Some(std::time::SystemTime::now()));
  app.spotify_connected = true;
  let (link, commands) = crate::infra::soloist::SoloistLink::test_pair(spotify::DEVICE);
  app.install_soloist_link(Arc::clone(&link));
  let app = Arc::new(Mutex::new(app));

  let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
  listener.set_nonblocking(true).map_err(|e| e.to_string())?;
  let base = format!(
    "http://{}/",
    listener.local_addr().map_err(|e| e.to_string())?
  );
  let (world, reports) = spotify::World::new(simulated_playlists(), profile);

  let engine_app = Arc::clone(&app);
  let engine_world = Arc::clone(&world);
  std::thread::Builder::new()
    .name("playtest-engine".into())
    .stack_size(16 * 1024 * 1024)
    .spawn(move || {
      use crate::infra::network::requests::fake::use_fake_spotify;
      let each = base.clone();
      let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .on_thread_start(move || std::mem::forget(use_fake_spotify(each.clone())))
        .build()
        .expect("runtime");
      let _fake = use_fake_spotify(base);
      runtime.block_on(async move {
        tokio::spawn(spotify::run(
          engine_world,
          Arc::clone(&engine_app),
          link,
          commands,
          reports,
          listener,
        ));
        let pump_app = Arc::clone(&engine_app);
        tokio::spawn(async move {
          let login = crate::core::auth::SpotifyLogin::cached();
          assert!(login.is_some(), "the fake login is not read");
          let mut network = crate::infra::network::Network::new(login, &pump_app);
          crate::runtime::pump::start_tokio(io_rx, &mut network, tokio::task::JoinSet::new()).await;
        });
        let tick = Duration::from_millis(
          engine_app
            .lock()
            .await
            .user_config
            .behavior
            .tick_rate_milliseconds,
        );
        let mut driver = crate::core::driver::Driver::new(None, None);
        let mut publisher = crate::egui_ui::publish::Publisher::new(
          Arc::clone(&engine_link.shared),
          Arc::clone(&pages),
        );
        super::serve_until_quit(
          &engine_app,
          &mut driver,
          engine_link.inbox,
          tick,
          &mut publisher,
          &engine_link.shared,
          pages,
        )
        .await;
      });
    })
    .map_err(|e| e.to_string())?;

  let clicker = Clicker::new(
    ui_link,
    settings,
    Arc::new(crate::egui_ui::cache::Pages::open(
      home.join("window-pages"),
      1 << 24,
      Duration::from_millis(50),
    )),
  );
  let local = wait("the music folder's scan", 30, || {
    let view = shared.snapshot().collections.local.clone()?;
    (view.len() == 4).then_some(view)
  })?;
  let other = open(&shared, &clicker, OTHER_ID)?;
  let main = open(&shared, &clicker, MIXED_ID)?;
  // The page loaded and Soloist's first report is out: the window shows the resumed song.
  wait("the first playback state", 30, || {
    (shared.snapshot().playback.item.is_some()).then_some(())
  })?;
  std::thread::sleep(Duration::from_millis(1_000));
  spotify::start_measuring(&world);
  let spare_local = (0..local.len())
    .find(|&row| local.tracks[row].name == "L3")
    .ok_or("no spare local song")?;
  Ok(Rig {
    keys: Keys::of(&[&main, &other, &local]),
    extra: vec![4, 5, 6, 7],
    shared,
    clicker,
    app,
    player: Player::Sim(world),
    main,
    other,
    local,
    offset: 0,
    spare_local,
    stop: Arc::default(),
  })
}

#[cfg(test)]
static HOME_GUARD: OnceLock<Option<PathBuf>> = OnceLock::new();

#[cfg(test)]
/// The private home `tools/playtest.sh` made for this process. Without it nothing runs: a tick of
/// the engine writes under `HOME`.
fn private_home() -> Option<PathBuf> {
  HOME_GUARD
    .get_or_init(|| {
      let home = std::env::var_os("HOME")?;
      let ours = std::env::var_os("SPOTAGUI_PLAYTEST_HOME")?;
      (home == ours).then(|| PathBuf::from(home))
    })
    .clone()
}

#[cfg(test)]
/// Lists `scenario profile` pairs for the script.
#[test]
#[ignore = "tools/playtest.sh runs it"]
fn playtest_list() {
  for scenario in scenarios::all() {
    for profile in scenario.profiles {
      println!("\nPTL {} {profile}", scenario.name);
    }
  }
}

#[cfg(test)]
#[test]
#[ignore = "tools/playtest.sh runs it"]
fn playtest_sim() {
  let Some(home) = private_home() else {
    println!("run tools/playtest.sh");
    return;
  };
  let name = std::env::var("SPOTAGUI_PLAYTEST_SCENARIO").expect("a scenario");
  let profile = std::env::var("SPOTAGUI_PLAYTEST_PROFILE").expect("a profile");
  let scenario = scenarios::all()
    .into_iter()
    .find(|s| s.name == name)
    .expect("a known scenario");
  let profile = spotify::PROFILES
    .into_iter()
    .find(|p| p.name == profile)
    .expect("a known profile");
  let rig = simulated(&home, profile).expect("the simulated engine starts");
  let passed = run_scenario(
    &rig,
    &scenario,
    profile.name,
    profile.answer_ms,
    profile.lag_ms,
    &mut |line| println!("\nPT|{}", line.join("|")),
  );
  // The engine thread is left running: the process ends here.
  assert!(passed, "see the steps above");
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_queue_row_shown_twice_or_gone_and_back_is_noticed() {
    assert!(steady(&[0, 1], 0, 1));
    assert!(steady(&[1, 0], 1, 0));
    assert!(steady(&[1], 1, 1));
    assert!(!steady(&[0, 1, 2, 1], 0, 1));
    assert!(!steady(&[1, 0, 1], 1, 1));
    assert!(!steady(&[0, 1, 0, 1], 0, 1));
    assert!(one_peak(&[0, 1, 0], 1, 0));
    assert!(!one_peak(&[0, 1, 0, 1, 0], 1, 0));
    assert!(!one_peak(&[0, 2, 0], 1, 0));
  }

  #[test]
  fn every_scenario_names_profiles_the_simulation_has() {
    for scenario in scenarios::all() {
      for name in scenario.profiles {
        assert!(
          spotify::PROFILES.iter().any(|p| p.name == *name),
          "{}: {name}",
          scenario.name
        );
      }
    }
  }
}
