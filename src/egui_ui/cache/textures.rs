//! Decoded cover textures. [`TextureStore`] is the GPU-free accounting: a byte cap with
//! least-recently-used eviction that never drops what the current frame asked for. [`Covers`]
//! is the service the window uses: `get` returns a texture when it is ready and otherwise
//! starts the load (disk or network, decode, downscale) on a small pool of worker threads and
//! repaints the window when it is done. The pool exists as soon as the window does, so a
//! cover from the last session needs no engine.

use super::covers::Fetcher;
use super::fnv1a;
use crate::egui_ui::style::Palette;
use crate::egui_ui::theme;
use eframe::egui::{self, Color32};
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// At most this many covers load (fetch, decode) at a time.
const WORKERS: usize = 4;
/// A cover that failed to load is not requested again for this long.
const RETRY_AFTER: Duration = Duration::from_secs(60);

/// The sizes a cover is kept at: the edge in pixels is the largest display size of the bucket
/// at 2x, so one cover is never held at ten sizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Size {
  /// Bottom bar and list rows (40 to 56 points).
  Thumb,
  /// Cards (about 160 points).
  Card,
  /// The left column (about 248 points) and later the backdrop.
  Large,
  /// The big image view: as large as the picture is (up to 2048 pixels) and not cut square.
  Original,
}

impl Size {
  pub fn edge(self) -> u32 {
    match self {
      Size::Thumb => 112,
      Size::Card => 320,
      Size::Large => 512,
      Size::Original => 2048,
    }
  }
}

struct Entry<H> {
  handle: H,
  bytes: usize,
  /// Ever-growing use counter: the smallest is the least recently used.
  used: u64,
  frame: u64,
}

/// Textures under a byte cap. `H` is the handle (an egui `TextureHandle`; anything in a test).
pub struct TextureStore<K, H> {
  entries: HashMap<K, Entry<H>>,
  bytes: usize,
  cap: usize,
  clock: u64,
}

impl<K: Hash + Eq + Copy, H: Clone> TextureStore<K, H> {
  pub fn new(cap: usize) -> Self {
    TextureStore {
      entries: HashMap::new(),
      bytes: 0,
      cap,
      clock: 0,
    }
  }

  /// The handle, marked as used in `frame`.
  pub fn get(&mut self, key: &K, frame: u64) -> Option<H> {
    self.clock += 1;
    let entry = self.entries.get_mut(key)?;
    entry.used = self.clock;
    entry.frame = frame;
    Some(entry.handle.clone())
  }

  /// Adds a texture (counted as used in `frame`) and evicts the least recently used ones until
  /// the total fits the cap. Textures used in `frame` stay, so the total can exceed the cap
  /// only by what a single frame is showing.
  pub fn insert(&mut self, key: K, handle: H, bytes: usize, frame: u64) {
    self.clock += 1;
    let entry = Entry {
      handle,
      bytes,
      used: self.clock,
      frame,
    };
    if let Some(old) = self.entries.insert(key, entry) {
      self.bytes -= old.bytes;
    }
    self.bytes += bytes;
    while self.bytes > self.cap {
      let victim = self
        .entries
        .iter()
        .filter(|(_, entry)| entry.frame != frame)
        .min_by_key(|(_, entry)| entry.used)
        .map(|(key, _)| *key);
      let Some(victim) = victim else { break };
      if let Some(old) = self.entries.remove(&victim) {
        self.bytes -= old.bytes;
      }
    }
  }

  #[cfg(test)]
  pub fn bytes(&self) -> usize {
    self.bytes
  }

  #[cfg(test)]
  pub fn len(&self) -> usize {
    self.entries.len()
  }
}

type Key = u64;

fn key(url: &str, size: Size) -> Key {
  fnv1a(url.as_bytes()) ^ (size.edge() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

struct Job {
  url: String,
  size: Size,
  key: Key,
  /// Extract the cover's palette instead of making a texture.
  palette: bool,
  /// Make the lyrics backdrop (the cover, shrunk and blurred) instead of the plain texture.
  backdrop: bool,
}

/// At most this many palettes are kept (a palette is a few hundred bytes).
const PALETTE_CAP: usize = 64;

/// Keeps a palette's job and result apart from the texture's of the same URL.
fn palette_key(url: &str) -> Key {
  fnv1a(url.as_bytes()) ^ 0x7061_6c65_7474_6521
}

/// Keeps a backdrop's job and texture apart from the plain cover's of the same URL.
fn backdrop_key(url: &str) -> Key {
  fnv1a(url.as_bytes()) ^ 0x6261_636b_6472_6f70
}

struct State {
  store: TextureStore<Key, egui::TextureHandle>,
  palettes: HashMap<Key, Palette>,
  /// The mean colour of each finished backdrop, made with it (see `Covers::backdrop_mean`).
  means: HashMap<Key, Color32>,
  inflight: HashSet<Key>,
  failed: HashMap<Key, Instant>,
}

struct Inner {
  ctx: egui::Context,
  state: Mutex<State>,
  fetcher: Fetcher,
}

/// The window's cover service. Cheap to clone.
#[derive(Clone)]
pub struct Covers(Option<(Arc<Inner>, Sender<Job>)>);

impl Covers {
  /// A service that never loads anything (the first-frame probe, no cache folder).
  pub fn off() -> Covers {
    Covers(None)
  }

  /// Starts the worker pool. `texture_cap` is in bytes.
  pub fn start(ctx: egui::Context, fetcher: Fetcher, texture_cap: usize) -> Covers {
    let inner = Arc::new(Inner {
      ctx,
      state: Mutex::new(State {
        store: TextureStore::new(texture_cap),
        palettes: HashMap::new(),
        means: HashMap::new(),
        inflight: HashSet::new(),
        failed: HashMap::new(),
      }),
      fetcher,
    });
    let (tx, rx) = channel();
    let rx = Arc::new(Mutex::new(rx));
    for n in 0..WORKERS {
      let (inner, rx) = (Arc::clone(&inner), Arc::clone(&rx));
      let spawned = std::thread::Builder::new()
        .name(format!("spotagui-cover-{n}"))
        .spawn(move || work(&inner, &rx));
      if let Err(e) = spawned {
        log::warn!("[cache] no cover worker: {e}");
      }
    }
    Covers(Some((inner, tx)))
  }

  /// The picture's bytes as the cache holds them (the file as downloaded, or the composed JPEG
  /// of a mosaic), fetched now: it blocks, so call it from a thread of its own.
  pub fn bytes(&self, url: &str) -> Result<Vec<u8>, String> {
    let (inner, _) = self.0.as_ref().ok_or("no cover cache")?;
    inner.fetcher.bytes(url).map_err(|e| e.plain())
  }

  /// The texture for `url` at `size` when it is ready. Otherwise `None`, and the load starts;
  /// the window is repainted when it finishes. Call it every frame the cover is shown: that
  /// is what keeps the texture from being evicted.
  pub fn get(&self, url: &str, size: Size) -> Option<egui::TextureHandle> {
    let (inner, tx) = self.0.as_ref()?;
    let key = key(url, size);
    let frame = inner.ctx.cumulative_frame_nr();
    let mut state = inner.state.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(handle) = state.store.get(&key, frame) {
      return Some(handle);
    }
    let backing_off = state
      .failed
      .get(&key)
      .is_some_and(|at| at.elapsed() < RETRY_AFTER);
    if !backing_off && state.inflight.insert(key) {
      let _ = tx.send(Job {
        url: url.to_owned(),
        size,
        key,
        palette: false,
        backdrop: false,
      });
    }
    None
  }

  /// The blurred, darkened copy of the cover at `url` that the lyrics page paints big under its
  /// text, when it is ready. Made once per URL on a worker (decode, shrink to 64 px, desaturate,
  /// dim, blur), so no frame blurs anything; stretched to the page it is smooth by itself.
  pub fn backdrop(&self, url: &str) -> Option<egui::TextureHandle> {
    let (inner, tx) = self.0.as_ref()?;
    let key = backdrop_key(url);
    let frame = inner.ctx.cumulative_frame_nr();
    let mut state = inner.state.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(handle) = state.store.get(&key, frame) {
      return Some(handle);
    }
    let backing_off = state
      .failed
      .get(&key)
      .is_some_and(|at| at.elapsed() < RETRY_AFTER);
    if !backing_off && state.inflight.insert(key) {
      let _ = tx.send(Job {
        url: url.to_owned(),
        size: Size::Thumb,
        key,
        palette: false,
        backdrop: true,
      });
    }
    None
  }

  /// The mean colour of the backdrop of `url`, once the backdrop is made. Computed with it on
  /// the worker, so a frame only looks it up; it asks for nothing (`backdrop` does).
  pub fn backdrop_mean(&self, url: &str) -> Option<Color32> {
    let (inner, _) = self.0.as_ref()?;
    let state = inner.state.lock().unwrap_or_else(PoisonError::into_inner);
    state.means.get(&backdrop_key(url)).copied()
  }

  /// The palette of the cover at `url` when it is extracted. Otherwise `None`, and the work
  /// (fetch, decode to 72x72, extract) starts on a worker; the window is repainted when it is
  /// done. Cached by URL, so a frame never decodes an image.
  pub fn palette(&self, url: &str) -> Option<Palette> {
    let (inner, tx) = self.0.as_ref()?;
    let key = palette_key(url);
    let mut state = inner.state.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(palette) = state.palettes.get(&key) {
      return Some(*palette);
    }
    let backing_off = state
      .failed
      .get(&key)
      .is_some_and(|at| at.elapsed() < RETRY_AFTER);
    if !backing_off && state.inflight.insert(key) {
      let _ = tx.send(Job {
        url: url.to_owned(),
        size: Size::Thumb,
        key,
        palette: true,
        backdrop: false,
      });
    }
    None
  }
}

fn work(inner: &Inner, jobs: &Mutex<Receiver<Job>>) {
  loop {
    // The pool ends when the last `Covers` (the sender) is gone.
    let job = jobs.lock().unwrap_or_else(PoisonError::into_inner).recv();
    let Ok(job) = job else { return };
    if job.palette {
      let loaded = load_palette(inner, &job);
      let mut state = inner.state.lock().unwrap_or_else(PoisonError::into_inner);
      state.inflight.remove(&job.key);
      match loaded {
        Ok(palette) => {
          if state.palettes.len() >= PALETTE_CAP {
            if let Some(victim) = state.palettes.keys().next().copied() {
              state.palettes.remove(&victim);
            }
          }
          state.palettes.insert(job.key, palette);
          drop(state);
          inner.ctx.request_repaint();
        }
        Err(e) => {
          log::debug!("[cache] palette of {} not made: {e}", job.url);
          state.failed.insert(job.key, Instant::now());
        }
      }
      continue;
    }
    let loaded = load(inner, &job);
    let mut state = inner.state.lock().unwrap_or_else(PoisonError::into_inner);
    state.inflight.remove(&job.key);
    match loaded {
      Ok((handle, mean)) => {
        if let Some(mean) = mean {
          if state.means.len() >= PALETTE_CAP {
            if let Some(victim) = state.means.keys().next().copied() {
              state.means.remove(&victim);
            }
          }
          state.means.insert(job.key, mean);
        }
        let bytes = handle.byte_size();
        let frame = inner.ctx.cumulative_frame_nr();
        state.store.insert(job.key, handle, bytes, frame);
        drop(state);
        inner.ctx.request_repaint();
      }
      Err(e) => {
        log::debug!("[cache] cover {} not loaded: {e}", job.url);
        state.failed.insert(job.key, Instant::now());
      }
    }
  }
}

fn load_palette(inner: &Inner, job: &Job) -> Result<Palette, String> {
  let bytes = inner
    .fetcher
    .bytes(&job.url)
    .map_err(|e| format!("{e:?}"))?;
  let image = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
  let sample = image
    .resize_exact(
      theme::SAMPLE,
      theme::SAMPLE,
      image::imageops::FilterType::Triangle,
    )
    .to_rgba8();
  Ok(theme::palette_of(sample.as_raw()))
}

/// The texture, and for a backdrop its mean colour.
fn load(inner: &Inner, job: &Job) -> Result<(egui::TextureHandle, Option<Color32>), String> {
  let bytes = inner
    .fetcher
    .bytes(&job.url)
    .map_err(|e| format!("{e:?}"))?;
  let decoded = if job.backdrop {
    blurred(&bytes)
  } else {
    decode(&bytes, job.size)
  };
  let image = match decoded {
    Ok(image) => image,
    Err(e) => {
      inner.fetcher.reject(&job.url);
      return Err(e);
    }
  };
  let mean = job.backdrop.then(|| mean_colour(&image));
  let texture = inner.ctx.load_texture(
    format!(
      "{}:{}",
      if job.backdrop { "backdrop" } else { "cover" },
      job.url
    ),
    image,
    egui::TextureOptions::LINEAR,
  );
  Ok((texture, mean))
}

/// The average colour of an image (opaque pixels, so a plain mean of the channels).
pub fn mean_colour(image: &egui::ColorImage) -> Color32 {
  let n = image.pixels.len().max(1) as u64;
  let sum = image.pixels.iter().fold([0u64; 3], |sum, px| {
    [
      sum[0] + u64::from(px.r()),
      sum[1] + u64::from(px.g()),
      sum[2] + u64::from(px.b()),
    ]
  });
  Color32::from_rgb((sum[0] / n) as u8, (sum[1] / n) as u8, (sum[2] / n) as u8)
}

/// The side of the square the lyrics backdrop is made at (the mock's `blurUrl` canvas).
pub const BACKDROP_EDGE: u32 = 64;
/// The side of the texture that is uploaded: the blurred 64 px copy, smoothed up.
pub const BACKDROP_UPLOAD: u32 = 192;

/// The mock's `blurUrl`: the cover at 64 by 64 with `saturate(.4) brightness(.6) blur(1.6px)`.
pub fn blurred(bytes: &[u8]) -> Result<egui::ColorImage, String> {
  let image = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
  let mut small = image
    .resize_exact(
      BACKDROP_EDGE,
      BACKDROP_EDGE,
      image::imageops::FilterType::Triangle,
    )
    .to_rgba8();
  for px in small.pixels_mut() {
    let [r, g, b, _] = px.0.map(f32::from);
    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    for (out, c) in px.0.iter_mut().zip([r, g, b]) {
      *out = ((luma + (c - luma) * 0.4) * 0.6).clamp(0.0, 255.0) as u8;
    }
    px.0[3] = 255;
  }
  let blurred = image::imageops::blur(&small, 1.6);
  // Smoothed up with a bicubic filter, so stretching it over the page shows no visible texel kinks.
  let blurred = image::imageops::resize(
    &blurred,
    BACKDROP_UPLOAD,
    BACKDROP_UPLOAD,
    image::imageops::FilterType::CatmullRom,
  );
  Ok(egui::ColorImage::from_rgba_unmultiplied(
    [blurred.width() as usize, blurred.height() as usize],
    blurred.as_raw(),
  ))
}

/// The picture's middle square: a wide one loses its sides, a tall one its top and bottom.
fn centre_square(image: image::DynamicImage) -> image::DynamicImage {
  let (w, h) = (image.width(), image.height());
  if w == h {
    return image;
  }
  let side = w.min(h);
  image.crop_imm((w - side) / 2, (h - side) / 2, side, side)
}

/// Decodes, cuts the middle square out of a picture that is not one (a cover is never stretched)
/// and shrinks to fit the bucket's edge (never enlarges).
pub fn decode(bytes: &[u8], size: Size) -> Result<egui::ColorImage, String> {
  let image = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
  let image = if size == Size::Original {
    image
  } else {
    centre_square(image)
  };
  let edge = size.edge();
  let image = if image.width() > edge || image.height() > edge {
    image.thumbnail(edge, edge)
  } else {
    image
  };
  let rgba = image.to_rgba8();
  let dims = [rgba.width() as usize, rgba.height() as usize];
  Ok(egui::ColorImage::from_rgba_unmultiplied(
    dims,
    rgba.as_raw(),
  ))
}

#[cfg(test)]
mod tests {
  use super::*;

  fn store(cap: usize) -> TextureStore<u32, u32> {
    TextureStore::new(cap)
  }

  #[test]
  fn the_store_never_exceeds_its_cap_and_evicts_the_least_recently_used_first() {
    let mut store = store(300);
    for k in 0..3 {
      store.insert(k, k, 100, 1);
    }
    // Frame 2: key 0 is shown again, so key 1 is now the oldest.
    assert_eq!(store.get(&0, 2), Some(0));
    store.insert(3, 3, 100, 2);
    assert!(store.bytes() <= 300);
    assert_eq!(store.get(&1, 3), None, "the least recently used went");
    assert!(store.get(&0, 3).is_some());
    for k in 10..40 {
      store.insert(k, k, 100, 4);
      store.get(&k, 5);
      assert!(store.bytes() <= 300, "after {k}: {}", store.bytes());
    }
  }

  #[test]
  fn a_texture_used_in_the_current_frame_is_never_evicted() {
    let mut store = store(250);
    store.insert(1, 1, 100, 7);
    store.insert(2, 2, 100, 7);
    // Over the cap, but both belong to frame 7: only an older one may go.
    store.insert(3, 3, 100, 7);
    assert_eq!(store.len(), 3);
    // The next frame, with nothing asked for again, makes room for the new one.
    store.insert(4, 4, 100, 8);
    assert!(store.bytes() <= 250);
    assert!(store.get(&4, 8).is_some());
  }

  #[test]
  fn replacing_a_texture_does_not_double_count_it() {
    let mut store = store(1000);
    store.insert(1, 1, 400, 1);
    store.insert(1, 2, 300, 1);
    assert_eq!(store.bytes(), 300);
    assert_eq!(store.get(&1, 1), Some(2));
  }

  #[test]
  fn the_mean_colour_of_a_backdrop_follows_the_covers_brightness() {
    let png = |value: u8| {
      let mut out = Vec::new();
      let mut flat = image::RgbaImage::new(40, 40);
      for px in flat.pixels_mut() {
        *px = image::Rgba([value, value, value, 255]);
      }
      image::DynamicImage::ImageRgba8(flat)
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .unwrap();
      out
    };
    let bright = mean_colour(&blurred(&png(240)).unwrap());
    let dark = mean_colour(&blurred(&png(30)).unwrap());
    assert!(bright.r() > dark.r() + 80, "{bright:?} vs {dark:?}");
    // The backdrop dims the cover to 60 %.
    assert!(bright.r().abs_diff(144) <= 2, "{bright:?}");
  }

  #[test]
  fn the_backdrop_is_a_small_dim_desaturated_opaque_copy() {
    let mut png = Vec::new();
    let mut red = image::RgbaImage::new(300, 200);
    for px in red.pixels_mut() {
      *px = image::Rgba([250, 20, 20, 255]);
    }
    image::DynamicImage::ImageRgba8(red)
      .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
      .unwrap();
    let out = blurred(&png).unwrap();
    assert_eq!(out.size, [192, 192]);
    let px = out.pixels[96 * 192 + 96];
    assert_eq!(px.a(), 255);
    // Saturation .4 and brightness .6: still reddish, much darker, less pure.
    assert!(px.r() > px.g() && px.r() < 150, "{px:?}");
    assert!(px.g() > 20, "{px:?}");
    assert!(blurred(b"not an image").is_err());
  }

  #[test]
  fn a_cover_is_shrunk_to_its_bucket_and_never_enlarged() {
    let mut png = Vec::new();
    image::DynamicImage::new_rgba8(640, 640)
      .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
      .unwrap();
    assert_eq!(decode(&png, Size::Thumb).unwrap().size, [112, 112]);
    assert_eq!(decode(&png, Size::Large).unwrap().size, [512, 512]);
    let mut small = Vec::new();
    image::DynamicImage::new_rgba8(50, 50)
      .write_to(
        &mut std::io::Cursor::new(&mut small),
        image::ImageFormat::Png,
      )
      .unwrap();
    assert_eq!(decode(&small, Size::Large).unwrap().size, [50, 50]);
    assert!(decode(b"not an image", Size::Card).is_err());
  }

  #[test]
  fn the_big_view_keeps_the_pictures_own_shape() {
    let mut png = Vec::new();
    image::DynamicImage::new_rgba8(300, 100)
      .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
      .unwrap();
    assert_eq!(decode(&png, Size::Original).unwrap().size, [300, 100]);
    assert_eq!(decode(&png, Size::Large).unwrap().size, [100, 100]);
  }

  #[test]
  fn a_wide_or_tall_picture_is_cut_to_its_middle_square_never_stretched() {
    // Left third red, middle green, right third blue: a 300 x 100 picture keeps the green.
    let mut wide = image::RgbaImage::new(300, 100);
    for (x, _, pixel) in wide.enumerate_pixels_mut() {
      *pixel = match x / 100 {
        0 => image::Rgba([255, 0, 0, 255]),
        1 => image::Rgba([0, 255, 0, 255]),
        _ => image::Rgba([0, 0, 255, 255]),
      };
    }
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(wide)
      .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
      .unwrap();
    let cover = decode(&png, Size::Large).unwrap();
    assert_eq!(cover.size, [100, 100]);
    assert!(cover
      .pixels
      .iter()
      .all(|p| *p == Color32::from_rgb(0, 255, 0)));
    let mut tall = Vec::new();
    image::DynamicImage::new_rgba8(60, 200)
      .write_to(
        &mut std::io::Cursor::new(&mut tall),
        image::ImageFormat::Png,
      )
      .unwrap();
    assert_eq!(decode(&tall, Size::Large).unwrap().size, [60, 60]);
  }
}
