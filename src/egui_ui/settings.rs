//! spotagui's own settings file, `<config>/settings.yml`. Every field has a default, so a
//! missing key, an unknown key or an older file loads, and a value that does not fit its field
//! costs that field alone. A file that cannot be read or parsed is set aside as
//! `settings.yml.bad`. Saving is atomic and happens only when a value changed.
//! Adding a field is one line in the `settings!` list below.

// The next steps read most of these fields.
#![allow(dead_code)]

use super::nav::Page;
use super::pages::SidebarSort;
use super::pages::Sort as LibrarySort;
use super::pages::TrackSort;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

const FILE: &str = "settings.yml";

/// Where colours are taken from when the theme is computed from covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Colouring {
  PlaylistAndTrack,
  PlaylistFirst,
  Track,
  Off,
}

/// How much of the cover's colour the window takes (round 4, N11): `Colorful` is the full recolour
/// of every page; `Subtle` is the toned-down one, the cover's gradient under a dark veil, that
/// the Lyrics page used to have to itself ([`super::theme::subtle`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColourAmount {
  Colorful,
  #[default]
  Subtle,
}

impl ColourAmount {
  pub const ALL: [ColourAmount; 2] = [ColourAmount::Colorful, ColourAmount::Subtle];

  pub fn name(self) -> &'static str {
    match self {
      ColourAmount::Colorful => "Colorful",
      ColourAmount::Subtle => "Subtle",
    }
  }

  /// The sentence under the name in the dropdown.
  pub fn detail(self) -> &'static str {
    match self {
      ColourAmount::Colorful => "The cover\u{2019}s colours at full strength.",
      ColourAmount::Subtle => "The same colours, toned down to a dark tint.",
    }
  }
}

/// The visualizer page's look: the mock's `Bars` (cava style) and `Glow` (the ambient wallpaper).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VizStyle {
  Bars,
  Glow,
}

impl VizStyle {
  pub fn other(self) -> VizStyle {
    match self {
      VizStyle::Bars => VizStyle::Glow,
      VizStyle::Glow => VizStyle::Bars,
    }
  }
}

/// How calmly the visualizer's bars and glow follow the music: the factor on every attack and
/// decay time. Lower is more reactive; `Medium` is the mock's own constants.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VizSmoothing {
  Off,
  Low,
  #[default]
  Medium,
  High,
}

impl VizSmoothing {
  pub const ALL: [VizSmoothing; 4] = [
    VizSmoothing::Off,
    VizSmoothing::Low,
    VizSmoothing::Medium,
    VizSmoothing::High,
  ];

  /// The factor on the time constants: 1 is today's look.
  pub fn scale(self) -> f32 {
    match self {
      VizSmoothing::Off => 0.0,
      VizSmoothing::Low => 0.35,
      VizSmoothing::Medium => 1.0,
      VizSmoothing::High => 1.8,
    }
  }

  pub fn name(self) -> &'static str {
    match self {
      VizSmoothing::Off => "Off",
      VizSmoothing::Low => "Low",
      VizSmoothing::Medium => "Medium",
      VizSmoothing::High => "High",
    }
  }
}

/// How the glow reacts to the music (Preferences, "Glow style"). It applies wherever the glow is
/// drawn: the Visualizer page's Glow and the fullscreen view.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GlowStyle {
  /// The calm glow the window shipped with (several slow smoothers in a row).
  #[default]
  Smooth,
  /// The quick glow: the bands un-mirrored and followed by one short smoother, a lighter filter
  /// in the analyzer.
  Reactive,
  /// The same picture at a calm fixed level: no reaction, no audio capture, no repaints.
  Static,
}

impl GlowStyle {
  pub const ALL: [GlowStyle; 3] = [GlowStyle::Smooth, GlowStyle::Reactive, GlowStyle::Static];

  pub fn name(self) -> &'static str {
    match self {
      GlowStyle::Smooth => "Smooth",
      GlowStyle::Reactive => "Reactive",
      GlowStyle::Static => "Static",
    }
  }

  /// The next one round the list (the omnibox's "Cycle glow style").
  pub fn next(self) -> GlowStyle {
    match self {
      GlowStyle::Smooth => GlowStyle::Reactive,
      GlowStyle::Reactive => GlowStyle::Static,
      GlowStyle::Static => GlowStyle::Smooth,
    }
  }
}

/// A field that reads as its default when the file holds something of another shape (an unknown
/// page variant, a text where a size should be): one bad value must not reset the other settings.
fn lenient<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
  D: serde::Deserializer<'de>,
  T: serde::de::DeserializeOwned + Default,
{
  let value = serde_yaml::Value::deserialize(deserializer)?;
  Ok(serde_yaml::from_value(value).unwrap_or_default())
}

/// The remembered sorts, each entry on its own: one that does not read is dropped, the rest kept.
fn lenient_sorts<'de, D: serde::Deserializer<'de>>(
  deserializer: D,
) -> Result<BTreeMap<String, TrackSort>, D::Error> {
  let value = serde_yaml::Value::deserialize(deserializer)?;
  let entries: BTreeMap<String, serde_yaml::Value> =
    serde_yaml::from_value(value).unwrap_or_default();
  Ok(
    entries
      .into_iter()
      .filter_map(|(key, value)| Some((key, serde_yaml::from_value(value).ok()?)))
      .collect(),
  )
}

fn lenient_max_volume<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u8, D::Error> {
  let value = serde_yaml::Value::deserialize(deserializer)?;
  Ok(serde_yaml::from_value(value).unwrap_or(100))
}

fn lenient_true<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
  let value = serde_yaml::Value::deserialize(deserializer)?;
  Ok(serde_yaml::from_value(value).unwrap_or(true))
}

fn lenient_scroll_percent<'de, D: serde::Deserializer<'de>>(
  deserializer: D,
) -> Result<u16, D::Error> {
  let value = serde_yaml::Value::deserialize(deserializer)?;
  Ok(serde_yaml::from_value(value).unwrap_or(100))
}

/// The scroll speed as the window uses it right now (the handle keeps it current).
static SCROLL_PERCENT: AtomicU16 = AtomicU16::new(100);

/// The lowest and highest scroll speed Preferences offers, in percent.
pub const SCROLL_RANGE: std::ops::RangeInclusive<u16> = 50..=300;

/// The scroll speed in percent, 50 to 300.
pub fn scroll_percent() -> u16 {
  SCROLL_PERCENT.load(Ordering::Relaxed)
}

/// How the Local files page shows the music folder (Preferences > Library > Local files > Show as).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalView {
  /// Every song of the folder and the folders below it in one list.
  OneList,
  /// The folders as they are on disk: one page per folder, with its subfolders as tiles.
  #[default]
  Folders,
}

/// The four Local files switches and the view, as both threads read them: the window from its
/// settings, the engine from [`super::link::Shared`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalSwitches {
  pub enabled: bool,
  pub scan_at_start: bool,
  pub play_mixed: bool,
  pub allow_adding: bool,
  /// "Show as": the Local files page lists the folders as on disk ([`LocalView::Folders`]).
  pub folders: bool,
}

impl Default for LocalSwitches {
  /// What a settings file with none of the keys means.
  fn default() -> Self {
    Settings::default().local_switches()
  }
}

impl LocalSwitches {
  /// Local songs may start inside a Spotify playlist (needs the feature on).
  pub fn mixes(self) -> bool {
    self.enabled && self.play_mixed
  }

  /// Local songs may be added to Spotify playlists (needs the feature on).
  pub fn adds(self) -> bool {
    self.enabled && self.allow_adding
  }
}

impl Settings {
  /// The Local files switches.
  pub fn local_switches(&self) -> LocalSwitches {
    LocalSwitches {
      enabled: self.use_local_files,
      scan_at_start: self.local_scan_at_start,
      play_mixed: self.local_play_mixed,
      allow_adding: self.local_allow_adding,
      folders: self.local_view == LocalView::Folders,
    }
  }

  /// The sidebar's settings as the window uses them.
  pub fn sidebar(&self) -> super::pages::Sidebar {
    super::pages::Sidebar {
      follow: self.sidebar_follow_library,
      sort: self.sidebar_sort,
      pinned_first: self.sidebar_pinned_first,
      folders_first: self.sidebar_folders_first,
    }
  }

  /// The maximum volume, clamped to what Preferences offers.
  pub fn volume_cap(&self) -> u8 {
    self.max_volume.clamp(super::volume::MIN_CAP, 100)
  }

  /// The scroll speed in percent, clamped to [`SCROLL_RANGE`].
  pub fn scroll_percent(&self) -> u16 {
    self
      .scroll_percent
      .clamp(*SCROLL_RANGE.start(), *SCROLL_RANGE.end())
  }

  fn publish(&self) {
    super::volume::set_cap(self.volume_cap());
    SCROLL_PERCENT.store(self.scroll_percent(), Ordering::Relaxed);
  }
}

macro_rules! settings {
  ($($(#[$meta:meta])* $name:ident : $ty:ty = $default:expr),* $(,)?) => {
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(default)]
    pub struct Settings {
      $($(#[$meta])* pub $name: $ty,)*
    }

    impl Default for Settings {
      fn default() -> Self {
        Settings { $($name: $default,)* }
      }
    }
  };
}

settings! {
  colouring: Colouring = Colouring::PlaylistFirst,
  /// How much of the cover's colour the window takes.
  #[serde(deserialize_with = "lenient")]
  colour_amount: ColourAmount = ColourAmount::Subtle,
  /// Size cap of the cover folder on disk.
  cover_cache_mb: u64 = 512,
  /// Size cap of decoded cover textures in memory.
  texture_cache_mb: u64 = 96,
  /// Size cap of the page snapshot folder on disk.
  page_cache_mb: u64 = 64,
  /// The user chose the built-in librespot player over Soloist: the startup question about it
  /// is never asked again.
  keep_librespot: bool = false,
  /// The lyrics timing nudge of the lyrics page's sync menu: positive shows the lyrics later.
  /// The engine keeps a nudge of its own that this window never touches.
  lyrics_offset_ms: i64 = 0,
  /// The visualizer page's style.
  viz_style: VizStyle = VizStyle::Bars,
  /// How calmly the visualizer follows the music.
  #[serde(deserialize_with = "lenient")]
  viz_smoothing: VizSmoothing = VizSmoothing::Medium,
  /// How the glow reacts to the music.
  #[serde(deserialize_with = "lenient")]
  glow_style: GlowStyle = GlowStyle::Smooth,
  /// The top of the volume slider as a percent of the engine's volume (10 to 100): at 40 the
  /// slider's 100 % sends 40. Read it through [`volume_cap`], which clamps.
  #[serde(deserialize_with = "lenient_max_volume")]
  max_volume: u8 = 100,
  /// How far the wheel scrolls the pages, as a percent of the standard speed (50 to 300).
  #[serde(deserialize_with = "lenient_scroll_percent")]
  scroll_percent: u16 = 100,
  /// The Library lists folders before the playlists, whatever the sort (both the Library's sort
  /// menu and Preferences change it).
  #[serde(deserialize_with = "lenient_true")]
  folders_first: bool = true,
  /// The Library's sort for the playlists (Library order, Custom, Name, Recent); an unknown or
  /// damaged value reads as the default, the library's own order.
  #[serde(deserialize_with = "lenient")]
  library_sort: LibrarySort = LibrarySort::default(),
  /// The sidebar follows the Library page's order ("Same order as the Library page", on by
  /// default). An older file's `playlists_tab_order: last_listened` reads as off (see
  /// [`migrate_sidebar`]); a damaged value reads as on.
  #[serde(deserialize_with = "lenient_true")]
  sidebar_follow_library: bool = true,
  /// The sidebar's own sort, used with the switch off; kept while it is on.
  #[serde(deserialize_with = "lenient")]
  sidebar_sort: SidebarSort = SidebarSort::LastListened,
  /// The sidebar's own order puts pinned playlists first (on by default; Custom order ignores it).
  #[serde(deserialize_with = "lenient_true")]
  sidebar_pinned_first: bool = true,
  /// The sidebar's own order puts folders first (off by default: the old tab mixed them in).
  #[serde(deserialize_with = "lenient")]
  sidebar_folders_first: bool = false,
  /// Local files, off by default so an update changes nothing: the music folder is read, the
  /// Library shows its card and local rows of Spotify playlists are matched only when this is on.
  /// The three below mean nothing while it is off.
  #[serde(deserialize_with = "lenient")]
  use_local_files: bool = false,
  /// Read the music folder when spotagui starts (a Rescan or a folder change always reads it).
  #[serde(deserialize_with = "lenient_true")]
  local_scan_at_start: bool = true,
  /// Local songs in a Spotify playlist play at their place between the Spotify songs.
  #[serde(deserialize_with = "lenient_true")]
  local_play_mixed: bool = true,
  /// Local songs can be added to Spotify playlists (their tags go to Spotify, never the file).
  #[serde(deserialize_with = "lenient_true")]
  local_allow_adding: bool = true,
  /// How the Local files page shows the music folder: the folders as they are on disk (the
  /// default) or one list. A damaged value reads as the default.
  #[serde(deserialize_with = "lenient")]
  local_view: LocalView = LocalView::Folders,
  /// "spotagui controls playback" (experimental, off by default): every list started from a
  /// track table is kept by the engine, which hands the player only the song that plays and its
  /// next one (`core/app/sorted_play.rs`). Off: lists play as Spotify contexts, as before.
  #[serde(deserialize_with = "lenient")]
  controls_playback: bool = false,
  /// The sort each collection page was left in (a playlist sorted by Added, newest first, say),
  /// keyed by `collection::sort_key` (`playlist:<uri>`, `liked`, ...). Only the window's view is
  /// ordered: the playlist on Spotify keeps its own order. A page in its own order has no entry;
  /// a damaged entry is dropped alone.
  #[serde(deserialize_with = "lenient_sorts")]
  collection_sorts: BTreeMap<String, TrackSort> = BTreeMap::new(),
  /// Legacy: older builds remembered the name typed into the join form here. A guest now joins
  /// under its Spotify display name and nothing reads or writes this any more; the key stays so
  /// old files still parse.
  party_name: String = String::new(),
  /// The window's inner size in points the last time it was a normal window (not maximised, not
  /// fullscreen); the next launch opens at it. No position: Wayland has none.
  #[serde(deserialize_with = "lenient")]
  window_size: Option<[u32; 2]> = None,
  /// The one-time switch-off of the engine's Global Song Counter has run: the engine's default
  /// became off, but a `config.yml` written earlier keeps its old `true`. Once set, the user's
  /// own choice is never touched again.
  song_counter_reset: bool = false,
  /// The page open when the window last closed (or settled); the next launch opens it instead
  /// of Home. An unknown or damaged value reads as none.
  #[serde(deserialize_with = "lenient")]
  last_page: Option<Page> = None,
}

/// Reads `text` as settings; a value that does not fit its field is dropped and logged, the
/// others stay. An error only when the text is no list of keys at all.
fn parse(text: &str) -> Result<Settings, serde_yaml::Error> {
  let whole = match serde_yaml::from_str::<Option<Settings>>(text) {
    // An empty file parses as nothing.
    Ok(settings) => return Ok(settings.unwrap_or_default()),
    Err(e) => e,
  };
  let Ok(serde_yaml::Value::Mapping(mut keys)) = serde_yaml::from_str(text) else {
    return Err(whole);
  };
  keys.retain(|key, value| {
    let alone = serde_yaml::Mapping::from_iter([(key.clone(), value.clone())]);
    let read = serde_yaml::from_value::<Settings>(serde_yaml::Value::Mapping(alone));
    if let Err(e) = &read {
      log::warn!("[settings] {key:?} has no usable value ({e}); using its default");
    }
    read.is_ok()
  });
  serde_yaml::from_value(serde_yaml::Value::Mapping(keys))
}

/// Moves a file that gives no settings out of the way of the next save.
fn set_aside(dir: &Path, why: &dyn std::fmt::Display) {
  let path = dir.join(FILE);
  let moved = std::fs::rename(&path, dir.join(format!("{FILE}.bad"))).is_ok();
  log::warn!(
    "[settings] {} is not valid ({why}); {} and using defaults",
    path.display(),
    if moved {
      "set aside as settings.yml.bad"
    } else {
      "could not set it aside"
    }
  );
}

/// Reads `<dir>/settings.yml`. A missing file gives the defaults; one that cannot be read or
/// parsed is renamed to `settings.yml.bad` and gives the defaults too.
pub fn load(dir: &Path) -> Settings {
  let path = dir.join(FILE);
  let text = match std::fs::read_to_string(&path) {
    Ok(text) => text,
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Settings::default(),
    Err(e) => {
      set_aside(dir, &e);
      return Settings::default();
    }
  };
  match parse(&text) {
    Ok(mut settings) => {
      if let Ok(raw) = serde_yaml::from_str::<serde_yaml::Value>(&text) {
        migrate_sidebar(&mut settings, &raw);
      }
      settings
    }
    Err(e) => {
      set_aside(dir, &e);
      Settings::default()
    }
  }
}

/// Reads the two keys the sidebar had before it got its own settings, `playlists_tab_order`
/// (`library` | `last_listened`) and `playlists_pinned_first`, so updating changes nothing on
/// screen: `last_listened` comes up as the switch off with Last listened and its saved pin value.
/// Each is read only while its new key is absent; a saved file has the new keys, which win, and
/// is never written with the old ones.
fn migrate_sidebar(settings: &mut Settings, raw: &serde_yaml::Value) {
  let has = |key: &str| raw.get(key).is_some();
  if !has("sidebar_follow_library") {
    let old = raw.get("playlists_tab_order").and_then(|v| v.as_str());
    settings.sidebar_follow_library = old != Some("last_listened");
  }
  if !has("sidebar_pinned_first") {
    if let Some(pinned) = raw.get("playlists_pinned_first").and_then(|v| v.as_bool()) {
      settings.sidebar_pinned_first = pinned;
    }
  }
}

/// Writes the file atomically: a temp file next to it, then a rename.
pub fn save(dir: &Path, settings: &Settings) -> anyhow::Result<()> {
  let text = serde_yaml::to_string(settings)?;
  let tmp = dir.join(format!(".{FILE}.{}.tmp", std::process::id()));
  std::fs::write(&tmp, text)?;
  std::fs::rename(&tmp, dir.join(FILE))?;
  Ok(())
}

/// The loaded settings plus a setter that saves in the background when something changed.
pub struct SettingsHandle {
  dir: PathBuf,
  /// Shared with every reader: a frame reads them several times, and the remembered sorts grow.
  current: Mutex<Arc<Settings>>,
  /// Saves run one at a time, each writing the latest value.
  saving: Mutex<()>,
  pending: AtomicUsize,
  /// The file belongs to another running window: changes stay in memory.
  read_only: AtomicBool,
}

impl SettingsHandle {
  pub fn new(dir: PathBuf, loaded: Settings) -> Arc<Self> {
    loaded.publish();
    Arc::new(SettingsHandle {
      dir,
      current: Mutex::new(Arc::new(loaded)),
      saving: Mutex::new(()),
      pending: AtomicUsize::new(0),
      read_only: AtomicBool::new(false),
    })
  }

  /// This window was refused because another one runs: it writes the file no more.
  ///
  /// Why: every save writes the whole file from this window's copy, which would put the other
  /// window's newer settings back.
  pub fn stop_saving(&self) {
    self.read_only.store(true, Ordering::SeqCst);
  }

  pub fn get(&self) -> Arc<Settings> {
    self
      .current
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .clone()
  }

  /// Applies `change`; when it altered anything the file is saved on a background thread.
  pub fn update(self: &Arc<Self>, change: impl FnOnce(&mut Settings)) {
    {
      let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
      let mut changed = Settings::clone(&current);
      change(&mut changed);
      if changed == **current {
        return;
      }
      *current = Arc::new(changed);
      current.publish();
    }
    self.pending.fetch_add(1, Ordering::SeqCst);
    let this = Arc::clone(self);
    std::thread::spawn(move || {
      {
        let _one_at_a_time = this.saving.lock().unwrap_or_else(PoisonError::into_inner);
        // Asked under the lock, so a save still waiting when the refusal came writes nothing.
        if this.read_only.load(Ordering::SeqCst) {
          log::debug!("[settings] not saved: another window owns the file");
        } else if let Err(e) = save(&this.dir, &this.get()) {
          log::warn!("[settings] could not save: {e:#}");
        }
      }
      this.pending.fetch_sub(1, Ordering::SeqCst);
    });
  }

  /// True exactly once per settings file: the caller then switches the engine's Global Song
  /// Counter off (see `song_counter_reset`) and the flag is saved.
  pub fn take_song_counter_reset(self: &Arc<Self>) -> bool {
    if self.get().song_counter_reset {
      return false;
    }
    self.update(|settings| settings.song_counter_reset = true);
    true
  }

  /// Waits for saves in flight, at most `limit` (shutdown must not hang on a stuck disk).
  pub fn wait_saved_for(&self, limit: std::time::Duration) {
    let end = std::time::Instant::now() + limit;
    while self.pending.load(Ordering::SeqCst) > 0 && std::time::Instant::now() < end {
      std::thread::sleep(std::time::Duration::from_millis(5));
    }
  }

  /// Waits for saves in flight (tests, shutdown).
  pub fn wait_saved(&self) {
    while self.pending.load(Ordering::SeqCst) > 0 {
      std::thread::sleep(std::time::Duration::from_millis(5));
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_colour_amount_defaults_to_subtle_keeps_colorful_when_saved_and_a_bad_value_reads_as_the_default(
  ) {
    assert_eq!(Settings::default().colour_amount, ColourAmount::Subtle);
    let dir = tempfile::tempdir().unwrap();
    let handle = SettingsHandle::new(dir.path().to_path_buf(), Settings::default());
    handle.update(|s| s.colour_amount = ColourAmount::Colorful);
    handle.wait_saved();
    assert_eq!(load(dir.path()).colour_amount, ColourAmount::Colorful);
    std::fs::write(dir.path().join(FILE), "max_volume: 40\n").unwrap();
    assert_eq!(load(dir.path()).colour_amount, ColourAmount::Subtle);
    std::fs::write(dir.path().join(FILE), "colour_amount: colorful\n").unwrap();
    assert_eq!(load(dir.path()).colour_amount, ColourAmount::Colorful);
    std::fs::write(
      dir.path().join(FILE),
      "colour_amount: loud\nmax_volume: 40\n",
    )
    .unwrap();
    let loaded = load(dir.path());
    assert_eq!(loaded.colour_amount, ColourAmount::Subtle);
    assert_eq!(loaded.max_volume, 40, "one bad value keeps the others");
  }

  #[test]
  fn a_missing_file_gives_the_defaults_and_creates_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let settings = load(dir.path());
    assert_eq!(settings, Settings::default());
    assert_eq!(settings.colouring, Colouring::PlaylistFirst);
    assert_eq!(
      (
        settings.cover_cache_mb,
        settings.texture_cache_mb,
        settings.page_cache_mb
      ),
      (512, 96, 64)
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
  }

  #[test]
  fn keep_librespot_defaults_to_false_survives_a_reload_and_an_old_file_without_it_loads() {
    assert!(!Settings::default().keep_librespot);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(FILE), "cover_cache_mb: 10\n").unwrap();
    assert!(!load(dir.path()).keep_librespot);
    let handle = SettingsHandle::new(dir.path().to_path_buf(), load(dir.path()));
    handle.update(|s| s.keep_librespot = true);
    handle.wait_saved();
    let reloaded = load(dir.path());
    assert!(reloaded.keep_librespot);
    assert_eq!(reloaded.cover_cache_mb, 10);
  }

  #[test]
  fn the_song_counter_reset_is_offered_once_and_stays_done_after_a_reload() {
    let dir = tempfile::tempdir().unwrap();
    let handle = SettingsHandle::new(dir.path().to_path_buf(), load(dir.path()));
    assert!(handle.take_song_counter_reset());
    assert!(!handle.take_song_counter_reset());
    handle.wait_saved();
    let again = SettingsHandle::new(dir.path().to_path_buf(), load(dir.path()));
    assert!(!again.take_song_counter_reset());
  }

  #[test]
  fn unknown_and_missing_keys_are_tolerated() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
      dir.path().join(FILE),
      "from_the_future: 3\ncover_cache_mb: 10\n",
    )
    .unwrap();
    let settings = load(dir.path());
    assert_eq!(settings.cover_cache_mb, 10);
    assert_eq!(settings.page_cache_mb, 64);
  }

  #[test]
  fn a_broken_file_is_set_aside_and_defaults_are_used() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(FILE), "colouring: [not, a, mode\n").unwrap();
    assert_eq!(load(dir.path()), Settings::default());
    assert!(!dir.path().join(FILE).exists());
    assert!(dir.path().join("settings.yml.bad").exists());
  }

  #[test]
  fn a_bad_value_in_any_field_costs_that_field_alone() {
    let every = serde_yaml::to_value(Settings::default()).unwrap();
    for key in every.as_mapping().unwrap().keys() {
      let dir = tempfile::tempdir().unwrap();
      let (kept, value) = if key == "viz_style" {
        ("colouring", "off")
      } else {
        ("viz_style", "glow")
      };
      let text = format!("{kept}: {value}\n{}: {{no: such}}\n", key.as_str().unwrap());
      std::fs::write(dir.path().join(FILE), text).unwrap();
      let read = load(dir.path());
      assert!(
        read.viz_style == VizStyle::Glow || read.colouring == Colouring::Off,
        "{key:?}"
      );
      assert!(!dir.path().join("settings.yml.bad").exists(), "{key:?}");
    }
    // The default of the field, not of its type.
    assert_eq!(load_text("cover_cache_mb: lots\n").cover_cache_mb, 512);
    assert_eq!(
      load_text("colouring: rainbow\n").colouring,
      Colouring::PlaylistFirst
    );
  }

  #[test]
  fn a_file_that_is_no_text_is_set_aside_and_not_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(FILE), b"viz_style: glow\n\xff\xfe").unwrap();
    let handle = SettingsHandle::new(dir.path().to_path_buf(), load(dir.path()));
    handle.update(|s| s.max_volume = 40);
    handle.wait_saved();
    let kept = std::fs::read(dir.path().join("settings.yml.bad")).unwrap();
    assert!(kept.starts_with(b"viz_style: glow"));
  }

  #[test]
  fn a_refused_window_changes_nothing_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let refused = SettingsHandle::new(dir.path().to_path_buf(), load(dir.path()));
    let owner = SettingsHandle::new(dir.path().to_path_buf(), load(dir.path()));
    owner.update(|s| s.colouring = Colouring::Off);
    owner.wait_saved();
    refused.stop_saving();
    refused.update(|s| s.window_size = Some([900, 700]));
    refused.wait_saved();
    let read = load(dir.path());
    assert_eq!((read.colouring, read.window_size), (Colouring::Off, None));
  }

  #[test]
  fn a_changed_value_survives_a_reload() {
    let dir = tempfile::tempdir().unwrap();
    let handle = SettingsHandle::new(dir.path().to_path_buf(), load(dir.path()));
    handle.update(|s| s.colouring = Colouring::Off);
    handle.wait_saved();
    assert_eq!(load(dir.path()).colouring, Colouring::Off);
  }

  #[test]
  fn the_lyrics_offset_defaults_to_zero_and_survives_a_settings_round_trip() {
    assert_eq!(Settings::default().lyrics_offset_ms, 0);
    let dir = tempfile::tempdir().unwrap();
    let handle = SettingsHandle::new(dir.path().to_path_buf(), load(dir.path()));
    handle.update(|s| s.lyrics_offset_ms = -1500);
    handle.wait_saved();
    assert_eq!(load(dir.path()).lyrics_offset_ms, -1500);
  }

  #[test]
  fn the_visualizer_style_defaults_to_bars_survives_a_round_trip_and_switches() {
    assert_eq!(Settings::default().viz_style, VizStyle::Bars);
    let dir = tempfile::tempdir().unwrap();
    let handle = SettingsHandle::new(dir.path().to_path_buf(), load(dir.path()));
    handle.update(|s| s.viz_style = s.viz_style.other());
    handle.wait_saved();
    assert_eq!(load(dir.path()).viz_style, VizStyle::Glow);
    assert_eq!(VizStyle::Glow.other(), VizStyle::Bars);
  }

  #[test]
  fn folders_first_is_on_by_default_survives_a_round_trip_and_a_damaged_value_reads_as_on() {
    assert!(Settings::default().folders_first);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(FILE), "folders_first: sideways\n").unwrap();
    assert!(load(dir.path()).folders_first);
    let handle = SettingsHandle::new(dir.path().to_path_buf(), Settings::default());
    handle.update(|s| s.folders_first = false);
    handle.wait_saved();
    assert!(!load(dir.path()).folders_first);
  }

  #[test]
  fn the_sidebar_defaults_to_following_the_library_and_survives_a_round_trip() {
    let default = Settings::default().sidebar();
    assert_eq!(default, crate::egui_ui::pages::Sidebar::default());
    assert!(default.follow && default.pinned_first && !default.folders_first);
    assert_eq!(default.sort, SidebarSort::LastListened);
    let dir = tempfile::tempdir().unwrap();
    let handle = SettingsHandle::new(dir.path().to_path_buf(), Settings::default());
    handle.update(|s| {
      s.sidebar_follow_library = false;
      s.sidebar_sort = SidebarSort::Custom;
      s.sidebar_pinned_first = false;
      s.sidebar_folders_first = true;
    });
    handle.wait_saved();
    let again = load(dir.path()).sidebar();
    assert_eq!(
      again,
      crate::egui_ui::pages::Sidebar {
        follow: false,
        sort: SidebarSort::Custom,
        pinned_first: false,
        folders_first: true,
      }
    );
  }

  fn load_text(text: &str) -> Settings {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(FILE), text).unwrap();
    load(dir.path())
  }

  #[test]
  fn an_old_last_listened_file_comes_up_with_the_switch_off_and_the_look_it_had() {
    let side = load_text(
      "playlists_tab_order: last_listened
playlists_pinned_first: false
",
    )
    .sidebar();
    assert!(!side.follow);
    assert_eq!(side.sort, SidebarSort::LastListened);
    assert!(!side.pinned_first);
    assert!(!side.folders_first, "folders stay mixed in");
  }

  #[test]
  fn an_old_library_or_missing_or_damaged_key_comes_up_following_the_library() {
    for text in [
      "playlists_tab_order: library
",
      "folders_first: false
",
      "playlists_tab_order: sideways
playlists_pinned_first: sideways
",
      "",
    ] {
      let side = load_text(text).sidebar();
      assert!(side.follow, "{text:?}");
      assert!(side.pinned_first, "{text:?}");
    }
    // A damaged new value reads as its default, the others stay.
    let side = load_text(
      "sidebar_follow_library: sideways
sidebar_sort: sideways
sidebar_pinned_first: false
",
    )
    .sidebar();
    assert!(side.follow && !side.pinned_first);
    assert_eq!(side.sort, SidebarSort::LastListened);
  }

  #[test]
  fn a_saved_new_key_is_not_overridden_by_the_old_one_on_the_next_start() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
      dir.path().join(FILE),
      "playlists_tab_order: last_listened\nplaylists_pinned_first: false\n",
    )
    .unwrap();
    let handle = SettingsHandle::new(dir.path().to_path_buf(), load(dir.path()));
    assert!(!handle.get().sidebar().follow);
    handle.update(|s| {
      s.sidebar_follow_library = true;
      s.sidebar_pinned_first = true;
    });
    handle.wait_saved();
    let text = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
    assert!(!text.contains("playlists_tab_order") && !text.contains("playlists_pinned_first"));
    let side = load(dir.path()).sidebar();
    assert!(side.follow && side.pinned_first);
  }

  #[test]
  fn the_librarys_sort_survives_a_round_trip_and_a_damaged_value_reads_as_the_default() {
    assert_eq!(Settings::default().library_sort, LibrarySort::Library);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
      dir.path().join(FILE),
      "library_sort: sideways\nfolders_first: false\n",
    )
    .unwrap();
    let loaded = load(dir.path());
    assert_eq!(loaded.library_sort, LibrarySort::Library);
    assert!(!loaded.folders_first, "the other values are kept");
    let handle = SettingsHandle::new(dir.path().to_path_buf(), loaded);
    handle.update(|s| s.library_sort = LibrarySort::Custom);
    handle.wait_saved();
    assert_eq!(load(dir.path()).library_sort, LibrarySort::Custom);
  }

  #[test]
  fn a_remembered_sort_survives_a_round_trip_and_a_damaged_entry_is_dropped_alone() {
    use super::super::pages::TrackSort;
    assert!(Settings::default().collection_sorts.is_empty());
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
      dir.path().join(FILE),
      "collection_sorts:\n  liked: sideways\n  playlist:spotify:playlist:x:\n    column: added\n    ascending: false\nfolders_first: false\n",
    )
    .unwrap();
    let loaded = load(dir.path());
    assert!(!loaded.folders_first);
    assert_eq!(loaded.collection_sorts.len(), 1);
    let recent = loaded.collection_sorts["playlist:spotify:playlist:x"];
    assert!(!recent.ascending);
    let handle = SettingsHandle::new(dir.path().to_path_buf(), loaded);
    handle.update(|s| {
      s.collection_sorts
        .insert("liked".to_owned(), TrackSort::default());
    });
    handle.wait_saved();
    let again = load(dir.path());
    assert_eq!(
      again.collection_sorts["playlist:spotify:playlist:x"],
      recent
    );
    assert!(again.collection_sorts.contains_key("liked"));
  }

  #[test]
  fn the_party_name_defaults_to_empty_survives_a_round_trip_and_an_old_file_without_it_loads() {
    assert_eq!(Settings::default().party_name, "");
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
      dir.path().join(FILE),
      "cover_cache_mb: 10\nviz_style: glow\n",
    )
    .unwrap();
    let old = load(dir.path());
    assert_eq!((old.party_name.as_str(), old.cover_cache_mb), ("", 10));
    let handle = SettingsHandle::new(dir.path().to_path_buf(), old);
    handle.update(|s| s.party_name = "Mo".to_owned());
    handle.wait_saved();
    let reloaded = load(dir.path());
    assert_eq!(reloaded.party_name, "Mo");
    assert_eq!(reloaded.viz_style, VizStyle::Glow);
  }

  #[test]
  fn the_window_size_and_last_page_default_to_none_and_an_old_file_without_them_loads() {
    let defaults = Settings::default();
    assert_eq!((defaults.window_size, defaults.last_page), (None, None));
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(FILE), "cover_cache_mb: 10\n").unwrap();
    let old = load(dir.path());
    assert_eq!(
      (old.window_size, old.last_page, old.cover_cache_mb),
      (None, None, 10)
    );
  }

  #[test]
  fn the_window_size_and_every_kind_of_last_page_survive_a_round_trip() {
    use super::super::nav::Target;
    let target = |id: &str| Target {
      id: id.into(),
      title: "A title".into(),
      sub: "12 tracks".into(),
      image_url: Some("https://i.example/c.jpg".into()),
    };
    let pages = [
      Page::Home,
      Page::Library,
      Page::LikedSongs,
      Page::Lyrics,
      Page::Visualizer,
      Page::Party,
      Page::Playlist(target("spotify:playlist:p1")),
      Page::Album(target("alb1")),
      Page::Artist(target("art1")),
      Page::Podcast(target("show1")),
    ];
    for page in pages {
      let dir = tempfile::tempdir().unwrap();
      let handle = SettingsHandle::new(dir.path().to_path_buf(), Settings::default());
      let kept = page.clone();
      handle.update(|s| {
        s.last_page = Some(kept);
        s.window_size = Some([900, 600]);
      });
      handle.wait_saved();
      let reloaded = load(dir.path());
      assert_eq!(reloaded.last_page, Some(page.clone()), "{page:?}");
      assert_eq!(reloaded.window_size, Some([900, 600]));
      // The title and cover come along, so the page shows them before any data arrives.
      let title = |page: &Page| {
        page
          .target()
          .map(|t| (t.title.clone(), t.image_url.clone()))
      };
      assert_eq!(title(reloaded.last_page.as_ref().unwrap()), title(&page));
    }
  }

  #[test]
  fn an_unknown_page_or_a_damaged_size_reads_as_none_and_leaves_the_other_settings_alone() {
    for bad in [
      "last_page: SomePageFromTheFuture\n",
      "last_page: 42\n",
      "last_page: !Album {nope: 1}\n",
      "window_size: wide\n",
      "window_size: [1, 2, 3]\n",
      "window_size: [-5, 600]\n",
    ] {
      let dir = tempfile::tempdir().unwrap();
      std::fs::write(
        dir.path().join(FILE),
        format!("{bad}cover_cache_mb: 10\nviz_style: glow\n"),
      )
      .unwrap();
      let loaded = load(dir.path());
      assert_eq!(loaded.last_page, None, "{bad}");
      assert_eq!(loaded.window_size, None, "{bad}");
      assert_eq!(loaded.cover_cache_mb, 10, "{bad}");
      assert_eq!(loaded.viz_style, VizStyle::Glow, "{bad}");
      assert!(!dir.path().join("settings.yml.bad").exists(), "{bad}");
    }
  }

  #[test]
  fn the_smoothing_defaults_to_medium_round_trips_and_an_old_or_damaged_file_loads() {
    assert_eq!(Settings::default().viz_smoothing, VizSmoothing::Medium);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(FILE), "cover_cache_mb: 10\n").unwrap();
    assert_eq!(load(dir.path()).viz_smoothing, VizSmoothing::Medium);
    std::fs::write(
      dir.path().join(FILE),
      "viz_smoothing: sideways\ncover_cache_mb: 10\n",
    )
    .unwrap();
    let damaged = load(dir.path());
    assert_eq!(
      (damaged.viz_smoothing, damaged.cover_cache_mb),
      (VizSmoothing::Medium, 10)
    );
    for each in VizSmoothing::ALL {
      let dir = tempfile::tempdir().unwrap();
      let handle = SettingsHandle::new(dir.path().to_path_buf(), Settings::default());
      handle.update(|s| s.viz_smoothing = each);
      handle.wait_saved();
      assert_eq!(load(dir.path()).viz_smoothing, each);
    }
  }

  #[test]
  fn the_glow_style_defaults_to_smooth_round_trips_and_a_damaged_value_loads_as_smooth() {
    assert_eq!(Settings::default().glow_style, GlowStyle::Smooth);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(FILE), "cover_cache_mb: 10\n").unwrap();
    assert_eq!(load(dir.path()).glow_style, GlowStyle::Smooth);
    std::fs::write(
      dir.path().join(FILE),
      "glow_style: sideways\ncover_cache_mb: 10\n",
    )
    .unwrap();
    let damaged = load(dir.path());
    assert_eq!(
      (damaged.glow_style, damaged.cover_cache_mb),
      (GlowStyle::Smooth, 10)
    );
    for each in GlowStyle::ALL {
      let dir = tempfile::tempdir().unwrap();
      let handle = SettingsHandle::new(dir.path().to_path_buf(), Settings::default());
      handle.update(|s| s.glow_style = each);
      handle.wait_saved();
      let text = std::fs::read_to_string(dir.path().join(FILE)).unwrap_or_default();
      assert_eq!(load(dir.path()).glow_style, each, "{text}");
    }
    assert_eq!(GlowStyle::Static.next(), GlowStyle::Smooth);
  }

  #[test]
  fn an_unchanged_value_writes_no_file() {
    let dir = tempfile::tempdir().unwrap();
    let handle = SettingsHandle::new(dir.path().to_path_buf(), Settings::default());
    handle.update(|s| s.cover_cache_mb = 512);
    handle.wait_saved();
    assert!(!dir.path().join(FILE).exists());
  }

  #[test]
  fn the_local_view_defaults_to_folders_keeps_a_saved_one_list_and_reaches_the_switches() {
    assert_eq!(Settings::default().local_view, LocalView::Folders);
    assert!(Settings::default().local_switches().folders);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(FILE), "local_view: one_list\n").unwrap();
    let loaded = load(dir.path());
    assert_eq!(loaded.local_view, LocalView::OneList, "a saved choice");
    assert!(!loaded.local_switches().folders);
    std::fs::write(dir.path().join(FILE), "local_view: folders\n").unwrap();
    assert!(load(dir.path()).local_switches().folders);
    std::fs::write(dir.path().join(FILE), "use_local_files: true\n").unwrap();
    assert_eq!(
      load(dir.path()).local_view,
      LocalView::Folders,
      "a missing key"
    );
  }

  #[test]
  fn the_local_files_switches_default_to_off_on_on_on_and_a_damaged_value_reads_as_its_default() {
    let defaults = Settings::default().local_switches();
    assert_eq!(
      (
        defaults.enabled,
        defaults.scan_at_start,
        defaults.play_mixed,
        defaults.allow_adding
      ),
      (false, true, true, true)
    );
    assert!(
      !defaults.mixes() && !defaults.adds(),
      "nothing works while the feature is off"
    );
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
      dir.path().join(FILE),
      "use_local_files: maybe\nlocal_scan_at_start: 7\nlocal_play_mixed: false\nviz_style: glow\nlocal_view: sideways\n",
    )
    .unwrap();
    let loaded = load(dir.path());
    assert_eq!(
      loaded.local_view,
      LocalView::Folders,
      "a damaged view reads as the default"
    );
    assert!(!loaded.use_local_files);
    assert!(loaded.local_scan_at_start);
    assert!(!loaded.local_play_mixed);
    assert_eq!(
      loaded.viz_style,
      VizStyle::Glow,
      "one bad value resets nothing else"
    );
    assert!(!dir.path().join("settings.yml.bad").exists());
    let on = LocalSwitches {
      enabled: true,
      ..defaults
    };
    assert!(on.mixes() && on.adds());
  }
}
