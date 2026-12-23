//! Measured loudness for song files that carry no gain tag (feature `local-files`).
//!
//! A song is decoded once, its integrated loudness (EBU R128 / ITU-R BS.1770 with gating, the
//! pure-Rust `ebur128` crate) and sample peak are cached on disk keyed by path + size + mtime, and
//! [`super::loudness::gain_from_measure`] turns them into the gain. Only with Normalize volume on.
//!
//! Why this way: the music folders people have mostly carry no ReplayGain tags, so tags alone
//! would change nothing. A low-priority background thread measures the library one file at a
//! time (after a scan, on toggle), the songs that play next first ([`measure_soon`]). A song that
//! is played before its turn plays unchanged this once (its level is never changed mid-song). A
//! start only looks up: nothing is measured on the UI thread, the IoEvent pump, an audio callback
//! or the thread that stages a file.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::loudness::{gain_from_measure, normalize_on};

/// Pause between two background measurements, so the thread stays out of the way.
const BACKGROUND_PAUSE: Duration = Duration::from_millis(40);
/// Results between two writes of the cache file.
const SAVE_EVERY: u32 = 16;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Measured {
  pub lufs: f64,
  pub peak: f64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum MeasureError {
  Cancelled,
  Failed,
}

/// Decode `path` and measure it. Stops with `Cancelled` when `cancel` says so, checked about every
/// 4096 frames.
///
/// A decoder that panics on a broken file is a `Failed` file, not a dead background thread.
pub fn measure_file(path: &Path, cancel: &dyn Fn() -> bool) -> Result<Measured, MeasureError> {
  std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| measure_inner(path, cancel)))
    .unwrap_or(Err(MeasureError::Failed))
}

fn measure_inner(path: &Path, cancel: &dyn Fn() -> bool) -> Result<Measured, MeasureError> {
  use rodio::Source as _;
  let file = std::fs::File::open(path).map_err(|_| MeasureError::Failed)?;
  let mut decoder =
    rodio::Decoder::new(std::io::BufReader::new(file)).map_err(|_| MeasureError::Failed)?;
  let channels = u32::from(decoder.channels().get());
  let rate = decoder.sample_rate().get();
  let mut meter = ebur128::EbuR128::new(
    channels,
    rate,
    ebur128::Mode::I | ebur128::Mode::SAMPLE_PEAK,
  )
  .map_err(|_| MeasureError::Failed)?;
  let chunk = 4096 * channels as usize;
  let mut buf: Vec<f32> = Vec::with_capacity(chunk);
  let mut frames = 0u64;
  loop {
    buf.clear();
    buf.extend(decoder.by_ref().take(chunk));
    // A trailing partial frame is dropped.
    buf.truncate(buf.len() / channels as usize * channels as usize);
    if buf.is_empty() {
      break;
    }
    meter
      .add_frames_f32(&buf)
      .map_err(|_| MeasureError::Failed)?;
    frames += (buf.len() / channels as usize) as u64;
    if cancel() {
      return Err(MeasureError::Cancelled);
    }
  }
  if frames == 0 {
    return Err(MeasureError::Failed);
  }
  let lufs = meter.loudness_global().map_err(|_| MeasureError::Failed)?;
  let mut peak = 0f64;
  for c in 0..channels {
    peak = peak.max(meter.sample_peak(c).map_err(|_| MeasureError::Failed)?);
  }
  Ok(Measured { lufs, peak })
}

/// One cached result. `ok: false` is a song that cannot be measured (undecodable, silent): it is
/// not tried again until the file changes.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Entry {
  size: u64,
  mtime_ns: i128,
  ok: bool,
  lufs: f64,
  peak: f64,
}

fn stamp(path: &Path) -> Option<(u64, i128)> {
  let meta = std::fs::metadata(path).ok()?;
  let ns = meta
    .modified()
    .ok()
    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
    .map_or(0, |d| d.as_nanos() as i128);
  Some((meta.len(), ns))
}

fn key(path: &Path) -> String {
  path.to_string_lossy().into_owned()
}

/// The measured songs, in memory and in one JSON file.
pub struct Store {
  file: Option<PathBuf>,
  inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
  map: HashMap<String, Entry>,
  unsaved: u32,
}

impl Store {
  /// Loads `file`; a missing or broken file is an empty cache.
  pub fn open(file: Option<PathBuf>) -> Self {
    let map = file
      .as_deref()
      .and_then(|f| std::fs::read(f).ok())
      .and_then(|bytes| serde_json::from_slice::<HashMap<String, Entry>>(&bytes).ok())
      .unwrap_or_default();
    Self {
      file,
      inner: Mutex::new(Inner { map, unsaved: 0 }),
    }
  }

  fn lookup(&self, path: &Path) -> Option<Entry> {
    let (size, mtime_ns) = stamp(path)?;
    let inner = self.inner.lock().unwrap();
    inner
      .map
      .get(&key(path))
      .filter(|e| e.size == size && e.mtime_ns == mtime_ns)
      .cloned()
  }

  /// Whether `path` has an up-to-date entry.
  pub fn has(&self, path: &Path) -> bool {
    self.lookup(path).is_some()
  }

  fn put(&self, path: &Path, result: Option<Measured>) {
    let Some((size, mtime_ns)) = stamp(path) else {
      return;
    };
    let finite = result.filter(|m| m.lufs.is_finite() && m.peak.is_finite() && m.peak > 0.0);
    let entry = Entry {
      size,
      mtime_ns,
      ok: finite.is_some(),
      lufs: finite.map_or(0.0, |m| m.lufs),
      peak: finite.map_or(0.0, |m| m.peak),
    };
    let mut inner = self.inner.lock().unwrap();
    inner.map.insert(key(path), entry);
    inner.unsaved += 1;
  }

  /// Writes the cache when something changed. Best effort: a cache that cannot be written is
  /// only measured again.
  pub fn save(&self) {
    let Some(file) = &self.file else { return };
    let bytes = {
      let mut inner = self.inner.lock().unwrap();
      if inner.unsaved == 0 {
        return;
      }
      inner.unsaved = 0;
      match serde_json::to_vec(&inner.map) {
        Ok(b) => b,
        Err(_) => return,
      }
    };
    if let Some(dir) = file.parent() {
      let _ = std::fs::create_dir_all(dir);
    }
    let tmp = file.with_extension("json.tmp");
    if std::fs::write(&tmp, bytes).is_ok() && std::fs::rename(&tmp, file).is_err() {
      let _ = std::fs::remove_file(&tmp);
    }
  }

  fn unsaved(&self) -> u32 {
    self.inner.lock().unwrap().unsaved
  }

  /// The gain of `path` when it was measured; `Some(1.0)` for a song that cannot be.
  pub fn gain_of(&self, path: &Path) -> Option<f32> {
    self.lookup(path).map(|e| match e.ok {
      true => gain_from_measure(e.lufs, e.peak),
      false => 1.0,
    })
  }

  /// Measures `path` and keeps the result, a failure too.
  fn measure(&self, path: &Path, cancel: &dyn Fn() -> bool) {
    match measure_file(path, cancel) {
      Ok(m) => self.put(path, Some(m)),
      Err(MeasureError::Cancelled) => return,
      Err(MeasureError::Failed) => {
        self.put(path, None);
        // The extension only: a path is the user's business.
        log::debug!(
          "loudness: could not measure a .{} file",
          path.extension().and_then(|e| e.to_str()).unwrap_or("?")
        );
      }
    }
    self.save_if_due();
  }

  /// Drops the entries of files that are gone from the music folder `root`, whose complete scan
  /// found `songs`. A scan that found nothing says nothing: the folder may be an unmounted drive.
  /// So does a file the disk does not plainly call missing.
  fn prune(&self, root: &Path, songs: &[PathBuf]) {
    if songs.is_empty() {
      return;
    }
    let found: HashSet<String> = songs.iter().map(|song| key(song)).collect();
    let keys: Vec<String> = {
      let inner = self.inner.lock().unwrap();
      inner.map.keys().cloned().collect()
    };
    let gone: Vec<String> = keys
      .into_iter()
      .filter(|key| !found.contains(key) && Path::new(key).starts_with(root))
      .filter(|key| std::fs::metadata(key).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound))
      .collect();
    let mut inner = self.inner.lock().unwrap();
    for key in gone {
      inner.map.remove(&key);
      inner.unsaved += 1;
    }
  }

  fn save_if_due(&self) {
    if self.unsaved() >= SAVE_EVERY {
      self.save();
    }
  }
}

pub fn global_store() -> &'static Store {
  static STORE: OnceLock<Store> = OnceLock::new();
  STORE.get_or_init(|| Store::open(crate::core::paths::loudness_cache_path()))
}

// ---- the background thread -------------------------------------------------------------------

#[derive(Default)]
struct Queue {
  items: VecDeque<PathBuf>,
  /// A complete scan has finished: the entries of files that are gone can go.
  prune: bool,
}

impl Queue {
  fn put_first(&mut self, paths: Vec<PathBuf>) {
    self.items.retain(|item| !paths.contains(item));
    for path in paths.into_iter().rev() {
      self.items.push_front(path);
    }
  }
}

struct Worker {
  queue: Mutex<Queue>,
  wake: Condvar,
}

fn worker() -> &'static Arc<Worker> {
  static WORKER: OnceLock<Arc<Worker>> = OnceLock::new();
  WORKER.get_or_init(|| {
    let w = Arc::new(Worker {
      queue: Mutex::new(Queue::default()),
      wake: Condvar::new(),
    });
    let for_thread = Arc::clone(&w);
    let _ = std::thread::Builder::new()
      .name("loudness".into())
      .spawn(move || run(&for_thread));
    w
  })
}

/// The music folder of the last finished scan and its song files.
static LIBRARY: Mutex<(PathBuf, Vec<PathBuf>)> = Mutex::new((PathBuf::new(), Vec::new()));
static LIBRARY_SEEN: AtomicBool = AtomicBool::new(false);

/// The song files of a finished scan of the music folder `root`. With Normalize on, the unmeasured and changed
/// ones are measured in the background; the list is kept for a later toggle.
#[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
pub fn library_scanned(root: PathBuf, paths: Vec<PathBuf>) {
  *LIBRARY.lock().unwrap() = (root, paths);
  LIBRARY_SEEN.store(true, Ordering::Relaxed);
  if normalize_on() {
    measure_library_in_background();
  }
}

/// Queues the last scanned library (nothing before a scan has finished; its end queues it).
pub fn measure_library_in_background() {
  if !LIBRARY_SEEN.load(Ordering::Relaxed) {
    return;
  }
  let paths = LIBRARY.lock().unwrap().1.clone();
  let w = worker();
  let mut q = w.queue.lock().unwrap();
  q.items.clear();
  q.items.extend(paths);
  q.prune = true;
  drop(q);
  w.wake.notify_all();
}

/// The songs that play next (or one that was just played unmeasured): the front of the line, in
/// this order.
pub fn measure_soon(paths: Vec<PathBuf>) {
  if paths.is_empty() || !normalize_on() {
    return;
  }
  let w = worker();
  w.queue.lock().unwrap().put_first(paths);
  w.wake.notify_all();
}

fn lower_priority() {
  #[cfg(target_os = "linux")]
  // SAFETY: setpriority on this thread's own kernel id; no memory is touched.
  unsafe {
    let tid = libc::syscall(libc::SYS_gettid) as libc::id_t;
    libc::setpriority(libc::PRIO_PROCESS, tid, 19);
  }
}

fn run(w: &Worker) {
  lower_priority();
  let store = global_store();
  loop {
    let path = {
      let mut q = w.queue.lock().unwrap();
      loop {
        if !normalize_on() {
          q.items.clear();
          q.prune = false;
        }
        if std::mem::take(&mut q.prune) {
          drop(q);
          let (root, songs) = LIBRARY.lock().unwrap().clone();
          store.prune(&root, &songs);
          q = w.queue.lock().unwrap();
        }
        if let Some(p) = q.items.pop_front() {
          break p;
        }
        drop(q);
        store.save();
        q = w.queue.lock().unwrap();
        if q.items.is_empty() {
          q = w.wake.wait(q).unwrap();
        }
      }
    };
    if store.has(&path) {
      continue;
    }
    store.measure(&path, &|| !normalize_on());
    std::thread::sleep(BACKGROUND_PAUSE);
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::infra::audio::loudness::{file_gain_with, TARGET_LUFS};
  use std::process::Command;

  fn dir() -> PathBuf {
    let base = std::env::var_os("TMPDIR")
      .map(PathBuf::from)
      .unwrap_or_else(std::env::temp_dir);
    let d = base.join("row-147-measure");
    std::fs::create_dir_all(&d).unwrap();
    d
  }

  /// A 4 s 1 kHz tone of `amplitude`; `None` where ffmpeg is missing.
  fn tone(name: &str, amplitude: f32, tags: &[(&str, &str)]) -> Option<PathBuf> {
    let path = dir().join(name);
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-y", "-v", "error", "-f", "lavfi", "-i"]);
    cmd.arg(format!(
      "sine=frequency=1000:duration=4:sample_rate=44100,volume={amplitude}"
    ));
    for (k, v) in tags {
      cmd.arg("-metadata").arg(format!("{k}={v}"));
    }
    cmd.arg(&path);
    matches!(cmd.status(), Ok(s) if s.success()).then_some(path)
  }

  /// ffmpeg's own integrated loudness of `path`.
  fn ffmpeg_lufs(path: &Path) -> f64 {
    let out = Command::new("ffmpeg")
      .args(["-nostats", "-i"])
      .arg(path)
      .args(["-af", "ebur128", "-f", "null", "-"])
      .output()
      .unwrap();
    let text = String::from_utf8_lossy(&out.stderr).into_owned();
    let summary = text.rsplit("Integrated loudness:").next().unwrap();
    let line = summary
      .lines()
      .find(|l| l.trim_start().starts_with("I:"))
      .unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
  }

  fn lufs_after_gain(path: &Path, gain: f32) -> f64 {
    use rodio::Source as _;
    let src = crate::infra::audio::player::open_with_gain(path, gain).unwrap();
    let (ch, rate) = (u32::from(src.channels().get()), src.sample_rate().get());
    let samples: Vec<f32> = src.collect();
    let mut m = ebur128::EbuR128::new(ch, rate, ebur128::Mode::I).unwrap();
    m.add_frames_f32(&samples).unwrap();
    m.loudness_global().unwrap()
  }

  fn none() -> bool {
    false
  }

  #[test]
  fn the_meter_agrees_with_ffmpegs_ebur128_within_half_a_lu() {
    for (name, amp) in [
      ("a.flac", 0.05),
      ("b.flac", 0.3),
      ("c.mp3", 0.1),
      ("d.ogg", 0.5),
    ] {
      let Some(path) = tone(name, amp, &[]) else {
        return;
      };
      let ours = measure_file(&path, &none).unwrap();
      let theirs = ffmpeg_lufs(&path);
      eprintln!(
        "{name}: ours {:.2} LUFS, ffmpeg {theirs:.2} LUFS, peak {:.3}",
        ours.lufs, ours.peak
      );
      assert!(
        (ours.lufs - theirs).abs() < 0.5,
        "{name}: {} vs {theirs}",
        ours.lufs
      );
    }
  }

  #[test]
  fn a_loud_and_a_quiet_untagged_song_come_out_at_minus_14_through_the_real_gain_chain() {
    let store = Store::open(None);
    for (name, amp) in [("loud.flac", 6.0), ("quiet.flac", 0.8), ("mid.mp3", 2.0)] {
      let Some(path) = tone(name, amp, &[]) else {
        return;
      };
      store.measure(&path, &none);
      let gain = file_gain_with(&path, true, Some(&store)).unwrap();
      let out = lufs_after_gain(&path, gain);
      eprintln!("{name}: gain {gain:.3}, output {out:.2} LUFS");
      assert!((out - TARGET_LUFS).abs() < 0.5, "{name}: {out}");
    }
  }

  #[test]
  fn the_peak_caps_a_boost() {
    // Quiet by loudness but a high peak: the gain stops where the peak reaches full scale.
    let g = gain_from_measure(-30.0, 0.9);
    assert!((g - 1.0 / 0.9).abs() < 1e-5);
  }

  #[test]
  fn a_second_run_reads_the_cache_file_and_a_changed_file_is_measured_again() {
    let Some(path) = tone("cache.flac", 0.1, &[]) else {
      return;
    };
    let cache = dir().join("cache-a.json");
    let _ = std::fs::remove_file(&cache);
    let first = Store::open(Some(cache.clone()));
    assert!(!first.has(&path));
    first.measure(&path, &none);
    let g1 = first.gain_of(&path).unwrap();
    first.save();
    let second = Store::open(Some(cache.clone()));
    assert!(second.has(&path), "the entry came back from disk");
    assert_eq!(second.gain_of(&path), Some(g1), "a hit needs no measuring");
    // A different file under the same path (other size and mtime) is not the cached one.
    let louder = tone("cache2.flac", 0.4, &[]).unwrap();
    std::fs::copy(&louder, &path).unwrap();
    assert!(!second.has(&path));
    second.measure(&path, &none);
    let g2 = second.gain_of(&path).unwrap();
    assert!(g2 < g1);
  }

  #[test]
  fn a_missing_or_corrupt_cache_file_is_an_empty_cache() {
    let Some(path) = tone("corrupt.flac", 0.1, &[]) else {
      return;
    };
    let gone = Store::open(Some(dir().join("does-not-exist.json")));
    assert!(!gone.has(&path));
    let bad = dir().join("bad.json");
    std::fs::write(&bad, b"{ not json \x00").unwrap();
    let store = Store::open(Some(bad));
    assert!(!store.has(&path));
    store.measure(&path, &none);
    assert!(store.has(&path));
  }

  #[test]
  fn with_normalize_off_nothing_is_measured() {
    let Some(path) = tone("off.flac", 0.1, &[]) else {
      return;
    };
    let store = Store::open(None);
    assert_eq!(file_gain_with(&path, false, Some(&store)), Some(1.0));
    assert!(!store.has(&path));
  }

  #[test]
  fn tags_win_over_measuring() {
    let Some(path) = tone(
      "tagged.flac",
      0.1,
      &[
        ("REPLAYGAIN_TRACK_GAIN", "-6.00 dB"),
        ("REPLAYGAIN_TRACK_PEAK", "0.1"),
      ],
    ) else {
      return;
    };
    let store = Store::open(None);
    let g = file_gain_with(&path, true, Some(&store)).unwrap();
    assert!(
      (20.0 * g.log10() + 2.0).abs() < 0.05,
      "tag -6 + 4 = -2 dB, got {g}"
    );
    assert!(!store.has(&path), "a tagged song is not measured");
  }

  #[test]
  fn a_start_never_measures_a_song() {
    let Some(path) = tone("slow.flac", 0.1, &[]) else {
      return;
    };
    let store = Store::open(None);
    assert_eq!(file_gain_with(&path, true, Some(&store)), None);
    assert!(!store.has(&path));
  }

  #[test]
  fn an_undecodable_file_plays_unchanged_and_is_remembered_as_unmeasurable() {
    let path = dir().join("junk.mp3");
    std::fs::write(&path, b"this is not audio").unwrap();
    let store = Store::open(None);
    store.measure(&path, &none);
    assert_eq!(store.gain_of(&path), Some(1.0));
    assert!(store.has(&path));
  }

  #[test]
  fn the_songs_that_play_next_are_measured_first_and_once() {
    let path = |name: &str| PathBuf::from(name);
    let mut queue = Queue::default();
    queue.items.extend(["a", "b", "c"].map(path));
    queue.put_first(vec![path("c"), path("x")]);
    assert_eq!(queue.items, ["c", "x", "a", "b"].map(path));
  }

  #[test]
  fn only_files_gone_from_a_scanned_folder_lose_their_entry() {
    let root = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let file = |dir: &Path, name: &str| {
      let path = dir.join(name);
      std::fs::write(&path, b"x").unwrap();
      path
    };
    let (kept, gone) = (file(root.path(), "kept"), file(root.path(), "gone"));
    let (unlisted, away) = (file(root.path(), "unlisted"), file(other.path(), "away"));
    let store = Store::open(None);
    for path in [&kept, &gone, &unlisted, &away] {
      store.put(path, None);
    }
    std::fs::remove_file(&gone).unwrap();
    std::fs::remove_file(&away).unwrap();
    let known = |path: &Path| store.inner.lock().unwrap().map.contains_key(&key(path));

    store.prune(root.path(), &[]);
    assert!(known(&gone), "an empty folder may be an unmounted one");
    store.prune(root.path(), std::slice::from_ref(&kept));
    assert!(known(&kept) && !known(&gone));
    assert!(known(&unlisted), "still there");
    assert!(known(&away), "outside the folder");
  }

  /// Timing, not a check: `cargo test --release ... -- --ignored decode_time --nocapture`.
  /// `LOUDNESS_TIMING_FILE` may name a real song; otherwise a 4 minute noise mp3 is made.
  #[test]
  #[ignore]
  fn decode_time_of_a_long_mp3() {
    let path = match std::env::var_os("LOUDNESS_TIMING_FILE") {
      Some(p) => PathBuf::from(p),
      None => {
        let path = dir().join("long.mp3");
        let ok = Command::new("ffmpeg")
          .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "anoisesrc=d=240:c=pink:r=44100:a=0.3",
          ])
          .args(["-ac", "2", "-b:a", "192k"])
          .arg(&path)
          .status()
          .unwrap()
          .success();
        assert!(ok);
        path
      }
    };
    let t = std::time::Instant::now();
    let m = measure_file(&path, &none).unwrap();
    eprintln!(
      "decode+measure took {:?}, {:.2} LUFS, peak {:.3}",
      t.elapsed(),
      m.lufs,
      m.peak
    );
  }
}
