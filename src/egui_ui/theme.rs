//! Colours from covers. `extract` and `derive` port the mock's `extractPalette` / `derive`
//! (itself the quickshell widget's `buildPalette`): a 72x72 sample, 12 hue bins of 30 degrees,
//! the most frequent hues at least 45 degrees apart, the most saturated real pixel of each bin.
//! [`decide`] picks which cover colours the window and the open page take; [`Themer`] fades
//! from one palette to the next per frame, 0.6 s for navigation and 2 s for playback (the
//! mock's `.tt` and `.app` transitions, CSS `ease`).

use super::cache::Covers;
use super::settings::{ColourAmount, Colouring};
use super::style::{self, contrast_ratio, mix, Palette, MIN_TEXT_CONTRAST};
use super::widgets::PATIENCE;
use eframe::egui::{self, Color32};
use std::time::{Duration, Instant};

/// The side of the square a cover is sampled at.
pub const SAMPLE: u32 = 72;
const BINS: usize = 12;
const MIN_HUE_GAP: f32 = 45.0;
/// A change caused by navigation (a page opens or closes, the mode changes).
pub const NAVIGATION_FADE: Duration = Duration::from_millis(600);
/// A change caused by playback (a new track or playing context).
pub const PLAYBACK_FADE: Duration = Duration::from_millis(2000);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hsl {
  /// Degrees, 0 to 360.
  h: f32,
  s: f32,
  l: f32,
  /// The stand-in for a cover without colour: kept as it is, never tinted.
  grey: bool,
}

fn rgb_to_hsl(r: u8, g: u8, b: u8) -> Hsl {
  let (r, g, b) = (
    f32::from(r) / 255.0,
    f32::from(g) / 255.0,
    f32::from(b) / 255.0,
  );
  let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
  let (d, l) = (mx - mn, (mx + mn) / 2.0);
  let (mut h, mut s) = (0.0, 0.0);
  if d > 0.0 {
    s = if l > 0.5 {
      d / (2.0 - mx - mn)
    } else {
      d / (mx + mn)
    };
    h = if mx == r {
      (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if mx == g {
      (b - r) / d + 2.0
    } else {
      (r - g) / d + 4.0
    } * 60.0;
  }
  Hsl {
    h,
    s,
    l,
    grey: false,
  }
}

fn hsl_to_color(c: Hsl) -> Color32 {
  let k = (1.0 - (2.0 * c.l - 1.0).abs()) * c.s;
  let x = k * (1.0 - ((c.h / 60.0) % 2.0 - 1.0).abs());
  let m = c.l - k / 2.0;
  let (r, g, b) = match (c.h / 60.0) as u32 {
    0 => (k, x, 0.0),
    1 => (x, k, 0.0),
    2 => (0.0, k, x),
    3 => (0.0, x, k),
    4 => (x, 0.0, k),
    _ => (k, 0.0, x),
  };
  let byte = |v: f32| ((v + m) * 255.0).clamp(0.0, 255.0) as u8;
  Color32::from_rgb(byte(r), byte(g), byte(b))
}

fn hue_gap(a: f32, b: f32) -> f32 {
  let d = (a - b).abs() % 360.0;
  d.min(360.0 - d)
}

/// The cover's colours, most frequent hue first. `rgba` is the 72x72 sample. A cover with no
/// colour gives one grey: dark for a light cover and light for a dark one.
pub fn extract(rgba: &[u8]) -> Vec<Hsl> {
  #[derive(Clone, Copy)]
  struct Bin {
    n: u32,
    best: f32,
    c: Option<Hsl>,
  }
  let mut bins = [Bin {
    n: 0,
    best: -1.0,
    c: None,
  }; BINS];
  let (mut total, mut light) = (0u32, 0.0f32);
  for px in rgba.as_chunks::<4>().0.iter().filter(|px| px[3] >= 128) {
    let c = rgb_to_hsl(px[0], px[1], px[2]);
    total += 1;
    light += c.l;
    if c.s < 0.18 || c.l < 0.08 || c.l > 0.92 {
      continue;
    }
    let bin = &mut bins[(c.h / 30.0) as usize % BINS];
    bin.n += 1;
    if c.s > bin.best {
      bin.best = c.s;
      bin.c = Some(c);
    }
  }
  let mut sorted: Vec<Bin> = bins.into_iter().filter(|b| b.n > 0).collect();
  sorted.sort_by_key(|b| std::cmp::Reverse(b.n));
  let mut pal: Vec<Hsl> = Vec::new();
  for c in sorted.iter().filter_map(|b| b.c) {
    if pal.iter().all(|p| hue_gap(p.h, c.h) >= MIN_HUE_GAP) {
      pal.push(c);
    }
  }
  for c in sorted.iter().filter_map(|b| b.c) {
    if !pal.contains(&c) {
      pal.push(c);
    }
  }
  if pal.is_empty() {
    let l = if total > 0 && light / total as f32 > 0.5 {
      0.08
    } else {
      0.92
    };
    pal.push(Hsl {
      h: 0.0,
      s: 0.0,
      l,
      grey: true,
    });
  }
  pal
}

/// Raises `fg` (white at some alpha, or an opaque colour) until it has the guard's contrast
/// on every background in `backgrounds`. Raising only ever helps, so one pass per background
/// keeps the earlier ones met.
fn legible(mut fg: Color32, backgrounds: &[Color32]) -> Color32 {
  for bg in backgrounds {
    for _ in 0..64 {
      if contrast_ratio(fg, *bg) >= MIN_TEXT_CONTRAST {
        break;
      }
      fg = if fg.a() < 255 {
        Color32::from_white_alpha(fg.a().saturating_add(6))
      } else {
        mix(fg, Color32::WHITE, 0.1)
      };
    }
  }
  fg
}

/// The window's palette from a cover's colours (the mock's `derive`). Text keeps 4.5:1 on the
/// lightest surface it can sit on (the window's top and bottom under a raised fill).
pub fn derive(colours: &[Hsl]) -> Palette {
  let first = colours[0];
  let at = |i: usize| {
    let c = colours[i % colours.len()];
    if c.grey {
      c
    } else {
      Hsl {
        l: c.l.clamp(0.4, 0.72),
        ..c
      }
    }
  };
  let dim = |c: Hsl, l: f32| {
    if c.grey {
      Hsl { l, ..c }
    } else {
      Hsl {
        s: c.s.clamp(0.35, 0.6),
        l,
        ..c
      }
    }
  };
  let accent = at(0);
  let accent = if accent.grey {
    Hsl {
      l: accent.l.max(0.62),
      ..accent
    }
  } else {
    accent
  };
  let mut hl = if first.grey {
    Hsl {
      l: first.l.max(0.62),
      ..first
    }
  } else {
    Hsl { l: 0.6, ..first }
  };
  let top = hsl_to_color(dim(at(1), 0.17));
  let bottom = hsl_to_color(dim(at(0), 0.11));
  let highlight = hsl_to_color(hl);
  while contrast_ratio(hsl_to_color(hl), top) < 5.0 && hl.l < 0.97 {
    hl.l += 0.02;
  }
  let accent = hsl_to_color(accent);
  let on_accent = if contrast_ratio(accent, Color32::BLACK) > contrast_ratio(accent, Color32::WHITE)
  {
    Color32::BLACK
  } else {
    Color32::WHITE
  };
  let neutral = Palette::NEUTRAL;
  let worst = [
    style::over(style::FILL_2, top),
    style::over(style::FILL_2, bottom),
  ];
  Palette {
    window_top: top,
    window_bottom: bottom,
    header: Color32::from_rgb(
      (f32::from(bottom.r()) * 0.65) as u8,
      (f32::from(bottom.g()) * 0.65) as u8,
      (f32::from(bottom.b()) * 0.65) as u8,
    ),
    text_2: legible(neutral.text_2, &worst),
    text_3: legible(neutral.text_3, &worst),
    accent,
    on_accent,
    highlight,
    highlight_text: legible(hsl_to_color(hl), &worst),
    card_left: hsl_to_color(dim(at(1), 0.27)),
    card_right: hsl_to_color(dim(at(0), 0.16)),
    error: legible(neutral.error, &worst),
    bars: std::array::from_fn(|i| hsl_to_color(at(i))),
    glow: std::array::from_fn(|i| {
      let c = at(i);
      hsl_to_color(Hsl {
        l: if c.grey { 0.35 } else { c.l.min(0.5) },
        ..c
      })
    }),
    ..neutral
  }
}

/// A cover's palette from its 72x72 RGBA sample.
pub fn palette_of(rgba: &[u8]) -> Palette {
  derive(&extract(rgba))
}

/// Which palettes the window and the open page take. Plain data in and out: each input is the
/// palette of that source's cover, `None` when there is none (or it has no cover).
/// Returns `(app, page)`; a page of `None` has no palette of its own and takes the app's.
///
/// - Playlist + Track: the app takes the track; an opened page takes its own.
/// - Playlist first: the whole window takes the opened page, else the playing context, else the track.
/// - Track: the whole window takes the track.
/// - Off: neutral.
///
/// Whatever the mode finds nothing for is neutral.
pub fn decide(
  mode: Colouring,
  opened: Option<Palette>,
  context: Option<Palette>,
  track: Option<Palette>,
) -> (Palette, Option<Palette>) {
  let pick = |source| match source {
    Source::Opened => opened,
    Source::Context => context,
    Source::Track => track,
    Source::Neutral | Source::Lyrics => None,
  };
  let (app, page) = choose(mode, opened.is_some(), context.is_some(), track.is_some());
  (pick(app).unwrap_or(Palette::NEUTRAL), page.and_then(pick))
}

/// Whose cover colours something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
  /// The opened playlist, album or artist page.
  Opened,
  /// The playing playlist or album.
  Context,
  /// The playing track.
  Track,
  /// No cover: the neutral dark theme.
  Neutral,
  /// The Lyrics page's own dark backdrop tone (surfaces only; the accent stays the app's).
  Lyrics,
}

/// The source of the surfaces round the page (the top strip, the left column, the bar): the
/// Lyrics page's own tone while that page is the visible one and has a backdrop (a playing
/// track's palette), else whatever colours the window.
pub fn choose_surround(app: Source, lyrics_visible: bool, has_backdrop: bool) -> Source {
  if lyrics_visible && has_backdrop {
    Source::Lyrics
  } else {
    app
  }
}

/// The rule behind [`decide`] and the Preferences status line, on which sources have a cover:
/// the source the whole window takes, and the source the opened page takes for itself (only in
/// Playlist + Track mode). A source the mode wants but has no cover for is neutral.
pub fn choose(
  mode: Colouring,
  opened: bool,
  context: bool,
  track: bool,
) -> (Source, Option<Source>) {
  let or_neutral = |has: bool, source| if has { source } else { Source::Neutral };
  match mode {
    Colouring::Off => (Source::Neutral, None),
    Colouring::Track => (or_neutral(track, Source::Track), None),
    Colouring::PlaylistAndTrack => (
      or_neutral(track, Source::Track),
      opened.then_some(Source::Opened),
    ),
    Colouring::PlaylistFirst => (
      if opened {
        Source::Opened
      } else if context {
        Source::Context
      } else {
        or_neutral(track, Source::Track)
      },
      None,
    ),
  }
}

/// CSS `ease`, `cubic-bezier(.25, .1, .25, 1)`: the eased progress for `t` (0 to 1).
pub fn ease(t: f32) -> f32 {
  let t = t.clamp(0.0, 1.0);
  let bez = |a: f32, b: f32, u: f32| {
    3.0 * a * u * (1.0 - u).powi(2) + 3.0 * b * u * u * (1.0 - u) + u.powi(3)
  };
  let (mut lo, mut hi) = (0.0f32, 1.0f32);
  for _ in 0..24 {
    let mid = (lo + hi) / 2.0;
    if bez(0.25, 0.25, mid) < t {
      lo = mid;
    } else {
      hi = mid;
    }
  }
  bez(0.1, 1.0, (lo + hi) / 2.0)
}

/// The length of a fade that follows the playing track: none when its change happened while the
/// window was hidden (`link::snapping`), so the colours are simply the new ones, however late
/// their palette arrives.
fn playback_fade(ctx: &egui::Context) -> Duration {
  if super::link::snapping(ctx) {
    Duration::ZERO
  } else {
    PLAYBACK_FADE
  }
}

/// `from` faded `t` (0 to 1) of the way to `to`, eased.
pub fn fade(from: &Palette, to: &Palette, t: f32) -> Palette {
  Palette::lerp(from, to, ease(t))
}

/// What a [`Fader`] can move between: eased by the progress (0 to 1) of a fade.
trait Blend: Copy + PartialEq {
  fn blend(from: &Self, to: &Self, t: f32) -> Self;
}

impl Blend for Palette {
  fn blend(from: &Palette, to: &Palette, t: f32) -> Palette {
    fade(from, to, t)
  }
}

/// One value that moves to its next target over a duration.
struct Fader<T: Blend> {
  from: T,
  to: T,
  since: Instant,
  length: Duration,
}

impl<T: Blend> Fader<T> {
  fn new(value: T, now: Instant) -> Fader<T> {
    Fader {
      from: value,
      to: value,
      since: now,
      length: Duration::ZERO,
    }
  }

  fn progress(&self, now: Instant) -> f32 {
    if self.length.is_zero() {
      return 1.0;
    }
    (now.saturating_duration_since(self.since).as_secs_f32() / self.length.as_secs_f32()).min(1.0)
  }

  /// What is on screen: exactly the target once the fade is over.
  fn shown(&self, now: Instant) -> T {
    let progress = self.progress(now);
    if progress >= 1.0 {
      self.to
    } else {
      T::blend(&self.from, &self.to, progress)
    }
  }

  fn running(&self, now: Instant) -> bool {
    self.progress(now) < 1.0
  }

  /// A new target starts a fade from what is on screen now; the same one changes nothing.
  fn retarget(&mut self, to: T, length: Duration, now: Instant) {
    if to != self.to {
      self.from = self.shown(now);
      self.to = to;
      self.since = now;
      self.length = length;
    }
  }
}

/// The palettes the regions draw with this frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
  /// The bar, the left column and the chrome.
  pub app: Palette,
  /// The open collection page: its own palette in Playlist + Track mode, else the app's.
  pub page: Palette,
  /// The playing track's palette, faded like the others whatever the colour source is: the
  /// fullscreen view's player bar always uses it.
  pub fullscreen: Palette,
  /// The playing track's palette, whatever the mode but Off: what the lyrics and the visualizer
  /// backgrounds use. Not faded.
  pub track: Option<Palette>,
  /// Which sources had a palette to decide on this frame: what Preferences says the colours come
  /// from is [`choose`] on exactly these.
  pub resolved: Resolved,
  /// How much of the colour the surfaces take ([`subtle`] applies the toned-down one).
  pub amount: ColourAmount,
}

/// Which of the three sources had a palette when the theme was decided.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Resolved {
  pub opened: bool,
  pub context: bool,
  pub track: bool,
}

/// The cover URLs the palettes come from.
#[derive(Debug, Clone, Copy)]
pub struct Sources<'a> {
  pub mode: Colouring,
  pub amount: ColourAmount,
  /// The cover of the opened album, artist or playlist page. The page screens fill it in.
  pub opened: Option<&'a str>,
  /// The cover of the playing playlist or album.
  pub context: Option<&'a str>,
  /// The playing track's cover.
  pub track: Option<&'a str>,
}

/// A source's palette: the cover's once it is extracted, the previous one while it is, none
/// when there is no cover. Holding keeps a new track from flashing neutral on its way in, but not
/// for ever: a cover that failed or does not come within the cover's own patience ([`PATIENCE`])
/// leaves the neutral colours of its placeholder, not another song's.
#[derive(Default)]
struct Held {
  palette: Option<Palette>,
  /// The cover waited for, and since when.
  waiting: Option<(String, Instant)>,
}

impl Held {
  /// The palette to use for `url` at `now`, and how long an old one is still held (the window
  /// wakes then).
  fn get(
    &mut self,
    covers: &Covers,
    url: Option<&str>,
    now: Instant,
  ) -> (Option<Palette>, Option<Duration>) {
    let found = url.and_then(|url| covers.palette(url));
    let failed = url.is_some_and(|url| found.is_none() && covers.palette_failed(url));
    self.step(url, found, failed, now)
  }

  fn step(
    &mut self,
    url: Option<&str>,
    found: Option<Palette>,
    failed: bool,
    now: Instant,
  ) -> (Option<Palette>, Option<Duration>) {
    let Some(url) = url.filter(|_| found.is_none()) else {
      *self = Held {
        palette: found,
        waiting: None,
      };
      return (found, None);
    };
    let since = match &self.waiting {
      Some((waited, since)) if waited == url => *since,
      _ => {
        self.waiting = Some((url.to_owned(), now));
        now
      }
    };
    let waited = now.saturating_duration_since(since);
    let left = Duration::from_secs_f64(PATIENCE).saturating_sub(waited);
    if failed || left.is_zero() {
      self.palette = None;
    }
    (self.palette, self.palette.map(|_| left))
  }
}

/// What counts as navigation: the mode, the opened page's cover and that cover's palette. A
/// change in any of them fades fast (the palette arrives a frame or more after the page opens);
/// a new context or track never does.
#[derive(Debug, Clone, PartialEq)]
struct Nav {
  mode: Colouring,
  opened_url: Option<String>,
  opened_palette: Option<Palette>,
}

/// Decides and fades the window's palettes, once per frame.
pub struct Themer {
  app: Fader<Palette>,
  page: Fader<Palette>,
  /// The playing track's colours for the fullscreen bar, whatever the source says.
  fullscreen: Fader<Palette>,
  opened: Held,
  context: Held,
  track: Held,
  /// What the last frame's navigation looked like.
  nav: Option<Nav>,
  /// A cover palette has been shown at least once: the first one snaps instead of fading in
  /// from the neutral palette the window starts with.
  settled: bool,
}

impl Themer {
  pub fn new(now: Instant) -> Themer {
    Themer {
      app: Fader::new(Palette::NEUTRAL, now),
      page: Fader::new(Palette::NEUTRAL, now),
      fullscreen: Fader::new(Palette::NEUTRAL, now),
      opened: Held::default(),
      context: Held::default(),
      track: Held::default(),
      nav: None,
      settled: false,
    }
  }

  /// The theme for this frame; wakes the window while a fade runs and not otherwise.
  pub fn frame(
    &mut self,
    ctx: &egui::Context,
    covers: &Covers,
    sources: Sources,
    now: Instant,
  ) -> Theme {
    let (opened, a) = self.opened.get(covers, sources.opened, now);
    let (context, b) = self.context.get(covers, sources.context, now);
    let (track, c) = self.track.get(covers, sources.track, now);
    if let Some(left) = [a, b, c].into_iter().flatten().min() {
      ctx.request_repaint_after(left);
    }
    let nav = Nav {
      mode: sources.mode,
      opened_url: sources.opened.map(str::to_owned),
      opened_palette: opened,
    };
    let theme = self.fade(ctx, nav, [opened, context, track], now);
    Theme {
      amount: sources.amount,
      ..theme
    }
  }

  /// Decides from the resolved palettes (`[opened, context, track]`) and retargets the faders.
  fn fade(
    &mut self,
    ctx: &egui::Context,
    nav: Nav,
    [opened, context, track]: [Option<Palette>; 3],
    now: Instant,
  ) -> Theme {
    let mode = nav.mode;
    let (app, page) = decide(mode, opened, context, track);
    let navigated = self.nav.as_ref() != Some(&nav);
    if navigated {
      self.nav = Some(nav);
    }
    let length = if app != Palette::NEUTRAL && !self.settled {
      self.settled = true;
      Duration::ZERO
    } else if navigated {
      NAVIGATION_FADE
    } else {
      playback_fade(ctx)
    };
    self.app.retarget(app, length, now);
    self.page.retarget(page.unwrap_or(app), length, now);
    self
      .fullscreen
      .retarget(track.unwrap_or(Palette::NEUTRAL), length, now);
    if self.app.running(now) || self.page.running(now) || self.fullscreen.running(now) {
      ctx.request_repaint();
    }
    Theme {
      app: self.app.shown(now),
      page: self.page.shown(now),
      fullscreen: self.fullscreen.shown(now),
      track: (mode != Colouring::Off).then_some(track).flatten(),
      resolved: Resolved {
        opened: opened.is_some(),
        context: context.is_some(),
        track: track.is_some(),
      },
      amount: ColourAmount::Colorful,
    }
  }
}

/// The black veil the Lyrics page lays over its backdrop (`backdrop::Look::LYRICS`): the share
/// of black at the top, in the middle and at the bottom, as alphas.
const LYRICS_VEIL: (u8, u8, u8) = (0xa6, 0xb3, 0xcc);

/// `palette` toned down by `weight` (0 to 1): its surfaces move that far toward the cover's
/// gradient under the Lyrics page's veil, the accent, text and glyph colours stay. This is the
/// "Subtle" amount of the colour setting: the look the Lyrics page's surround had alone, for any
/// palette, so a page's own palette (a playlist's) is toned down the same way as the app's.
pub fn subtle(palette: &Palette, weight: f32) -> Palette {
  if weight <= 0.0 {
    return *palette;
  }
  Tone {
    weight: weight.min(1.0),
    ..Tone::of_lyrics(palette)
  }
  .apply(palette)
}

/// The surfaces of a palette that the Lyrics page's tone replaces, and how far it does (0 to 1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tone {
  top: Color32,
  bottom: Color32,
  header: Color32,
  card_left: Color32,
  card_right: Color32,
  weight: f32,
}

impl Tone {
  /// No tone at all: what a window not on the Lyrics page has.
  const NONE: Tone = Tone {
    top: Color32::BLACK,
    bottom: Color32::BLACK,
    header: Color32::BLACK,
    card_left: Color32::BLACK,
    card_right: Color32::BLACK,
    weight: 0.0,
  };

  /// What the Lyrics page shows of the track's palette: its gradient under the page's veil,
  /// which is all that is left of it under the blurred, dimmed cover.
  pub fn of_lyrics(track: &Palette) -> Tone {
    let veil = |alpha: u8, colour: Color32| style::over(Color32::from_black_alpha(alpha), colour);
    Tone {
      top: veil(LYRICS_VEIL.0, track.window_top),
      bottom: veil(LYRICS_VEIL.2, track.window_bottom),
      header: veil(LYRICS_VEIL.2, track.header),
      card_left: veil(LYRICS_VEIL.1, track.card_left),
      card_right: veil(LYRICS_VEIL.1, track.card_right),
      weight: 1.0,
    }
  }

  /// What the Lyrics page really shows: the mean colour of its blurred backdrop image under the
  /// page's veil. The palette only knows the cover's hues; the mean has its brightness too, so a
  /// bright cover gives a lighter surround and the window reads as one surface.
  pub fn of_backdrop(mean: Color32) -> Tone {
    let veil = |alpha: u8| style::over(Color32::from_black_alpha(alpha), mean);
    Tone {
      top: veil(LYRICS_VEIL.0),
      bottom: veil(LYRICS_VEIL.2),
      header: veil(LYRICS_VEIL.2),
      card_left: veil(LYRICS_VEIL.1),
      card_right: veil(LYRICS_VEIL.1),
      weight: 1.0,
    }
  }

  /// `palette` with its surfaces moved `weight` of the way to the tone. The accent, the text and
  /// the glyph colours are the palette's own.
  pub fn apply(&self, palette: &Palette) -> Palette {
    let w = self.weight;
    if w <= 0.0 {
      return *palette;
    }
    Palette {
      window_top: mix(palette.window_top, self.top, w),
      window_bottom: mix(palette.window_bottom, self.bottom, w),
      header: mix(palette.header, self.header, w),
      card_left: mix(palette.card_left, self.card_left, w),
      card_right: mix(palette.card_right, self.card_right, w),
      ..*palette
    }
  }
}

impl Blend for Tone {
  fn blend(from: &Tone, to: &Tone, t: f32) -> Tone {
    let e = ease(t);
    Tone {
      top: mix(from.top, to.top, e),
      bottom: mix(from.bottom, to.bottom, e),
      header: mix(from.header, to.header, e),
      card_left: mix(from.card_left, to.card_left, e),
      card_right: mix(from.card_right, to.card_right, e),
      weight: from.weight + (to.weight - from.weight) * e,
    }
  }
}

/// The surround's own fade: the Lyrics tone comes in and goes out with the navigation fade, and
/// follows a new track's palette with the playback one. Its target moves only when the page or
/// the track's palette does, so it settles exactly and then asks for no frame.
pub struct Surround {
  tone: Fader<Tone>,
  lyrics: bool,
}

impl Surround {
  pub fn new(now: Instant) -> Surround {
    Surround {
      tone: Fader::new(Tone::NONE, now),
      lyrics: false,
    }
  }

  /// This frame's tone. `track` is the palette the Lyrics backdrop is made from (none when it
  /// has no cover or the colouring is Off); `mean` is the mean colour of the backdrop image once
  /// it is made (`Covers::backdrop_mean`), which the tone follows instead of the palette. Wakes
  /// the window while the fade runs.
  pub fn frame(
    &mut self,
    ctx: &egui::Context,
    lyrics_visible: bool,
    track: Option<&Palette>,
    mean: Option<Color32>,
    now: Instant,
  ) -> Tone {
    let wanted = choose_surround(Source::Track, lyrics_visible, track.is_some()) == Source::Lyrics;
    let target = match (wanted, track) {
      (true, Some(track)) => mean.map_or_else(|| Tone::of_lyrics(track), Tone::of_backdrop),
      // Leaving keeps the colours and only lets go of them, so they do not move on the way out.
      _ => Tone {
        weight: 0.0,
        ..self.tone.to
      },
    };
    let length = if wanted != self.lyrics {
      NAVIGATION_FADE
    } else {
      playback_fade(ctx)
    };
    self.lyrics = wanted;
    // Coming in for the first time from nothing: the colours of the tone it fades in from are
    // the ones it fades to, so only the weight moves.
    if wanted && self.tone.to.weight == 0.0 && self.tone.to == Tone::NONE {
      self.tone.from = Tone {
        weight: 0.0,
        ..target
      };
      self.tone.to = self.tone.from;
    }
    self.tone.retarget(target, length, now);
    if self.tone.running(now) {
      ctx.request_repaint();
    }
    self.tone.shown(now)
  }

  #[cfg(test)]
  fn running(&self, now: Instant) -> bool {
    self.tone.running(now)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// A 72x72 sample of one flat colour.
  fn flat(r: u8, g: u8, b: u8) -> Vec<u8> {
    [r, g, b, 255].repeat((SAMPLE * SAMPLE) as usize)
  }

  /// Every text tone of the palette on every surface it is drawn on.
  fn assert_legible(p: &Palette, what: &str) {
    let mut surfaces = Vec::new();
    for end in [p.window_top, p.window_bottom] {
      surfaces.push(("window", end));
      surfaces.push(("side", style::over(p.side, end)));
      surfaces.push(("bar", style::over(p.bar, end)));
      surfaces.push(("raised", style::over(p.raised, end)));
      surfaces.push(("raised_hover", style::over(p.raised_hover, end)));
    }
    surfaces.push(("header", p.header));
    surfaces.push(("popup", p.popup));
    for (surface, bg) in surfaces {
      for (tone, fg) in [
        ("text", p.text),
        ("text_2", p.text_2),
        ("text_3", p.text_3),
        ("highlight_text", p.highlight_text),
        ("error", p.error),
      ] {
        let ratio = contrast_ratio(fg, bg);
        assert!(
          ratio >= MIN_TEXT_CONTRAST,
          "{what}: {tone} on {surface} is {ratio:.2}:1"
        );
      }
    }
    for (tone, fg, bg) in [("on_accent", p.on_accent, p.accent)] {
      let ratio = contrast_ratio(fg, bg);
      assert!(ratio >= MIN_TEXT_CONTRAST, "{what}: {tone} is {ratio:.2}:1");
    }
  }

  #[test]
  fn an_all_grey_cover_gives_a_grey_palette_with_readable_text() {
    for level in [0, 40, 128, 200, 255] {
      let colours = extract(&flat(level, level, level));
      assert_eq!(colours.len(), 1);
      assert!(colours[0].grey);
      // A light cover gets a dark background and the other way round.
      assert_eq!(colours[0].l < 0.5, level > 127);
      assert_legible(&derive(&colours), &format!("grey {level}"));
    }
  }

  #[test]
  fn a_bright_yellow_cover_keeps_text_readable() {
    for rgb in [(255, 255, 0), (255, 230, 0), (240, 240, 60), (255, 200, 0)] {
      let colours = extract(&flat(rgb.0, rgb.1, rgb.2));
      assert!(!colours[0].grey);
      let p = derive(&colours);
      assert_legible(&p, &format!("yellow {rgb:?}"));
      assert!(contrast_ratio(p.on_accent, p.accent) >= MIN_TEXT_CONTRAST);
    }
  }

  #[test]
  fn every_hue_at_every_lightness_keeps_text_readable() {
    for hue in (0..360).step_by(10) {
      for l in [0.1, 0.3, 0.5, 0.7, 0.9] {
        for s in [0.2, 0.6, 1.0] {
          let c = hsl_to_color(Hsl {
            h: hue as f32,
            s,
            l,
            grey: false,
          });
          assert_legible(
            &derive(&extract(&flat(c.r(), c.g(), c.b()))),
            &format!("{c:?}"),
          );
        }
      }
    }
  }

  #[test]
  fn the_most_frequent_hues_that_are_45_degrees_apart_come_first() {
    // Half red, a quarter orange (30 degrees from red), a quarter blue.
    let mut rgba = Vec::new();
    for i in 0..(SAMPLE * SAMPLE) {
      let px = match i % 4 {
        0 | 1 => [230, 20, 20, 255],
        2 => [230, 130, 20, 255],
        _ => [20, 60, 230, 255],
      };
      rgba.extend_from_slice(&px);
    }
    let pal = extract(&rgba);
    assert_eq!(pal.len(), 3);
    assert!(hue_gap(pal[0].h, 0.0) < 5.0, "red leads");
    assert!(
      hue_gap(pal[1].h, 225.0) < 10.0,
      "blue is the next one 45 degrees away"
    );
    assert!(
      hue_gap(pal[2].h, 30.0) < 10.0,
      "orange is only filled in after"
    );
  }

  #[test]
  fn transparent_pixels_do_not_count() {
    let mut rgba = [20u8, 60, 230, 255].repeat(100);
    rgba.extend([230, 20, 20, 0].repeat(900));
    let pal = extract(&rgba);
    assert_eq!(pal.len(), 1);
    assert!(hue_gap(pal[0].h, 225.0) < 10.0);
  }

  fn marker(r: u8) -> Palette {
    Palette {
      accent: Color32::from_rgb(r, 0, 0),
      ..Palette::NEUTRAL
    }
  }

  #[test]
  fn every_mode_picks_the_right_palette_for_every_combination_of_inputs() {
    let (o, c, t) = (marker(1), marker(2), marker(3));
    let n = Palette::NEUTRAL;
    for opened in [None, Some(o)] {
      for context in [None, Some(c)] {
        for track in [None, Some(t)] {
          let got = |mode| decide(mode, opened, context, track);
          assert_eq!(got(Colouring::Off), (n, None));
          assert_eq!(got(Colouring::Track), (track.unwrap_or(n), None));
          assert_eq!(
            got(Colouring::PlaylistAndTrack),
            (track.unwrap_or(n), opened)
          );
          assert_eq!(
            got(Colouring::PlaylistFirst),
            (opened.or(context).or(track).unwrap_or(n), None)
          );
        }
      }
    }
  }

  #[test]
  fn playlist_first_goes_opened_page_then_playing_playlist_then_track() {
    let (o, c, t) = (marker(1), marker(2), marker(3));
    let first = |o, c, t| decide(Colouring::PlaylistFirst, o, c, t).0;
    assert_eq!(first(Some(o), Some(c), Some(t)), o);
    assert_eq!(first(None, Some(c), Some(t)), c);
    assert_eq!(first(None, None, Some(t)), t);
    assert_eq!(first(None, None, None), Palette::NEUTRAL);
  }

  #[test]
  fn the_default_mode_is_playlist_first() {
    assert_eq!(
      super::super::settings::Settings::default().colouring,
      Colouring::PlaylistFirst
    );
  }

  #[test]
  fn a_fade_starts_at_the_old_palette_ends_at_the_new_one_and_moves_steadily_between() {
    let (a, b) = (marker(0), marker(200));
    assert_eq!(fade(&a, &b, 0.0), a);
    assert_eq!(fade(&a, &b, 1.0), b);
    assert_eq!(fade(&a, &b, 7.0), b, "past the end stays at the end");
    assert_eq!(fade(&a, &b, -1.0), a);
    let mut last = 0;
    for step in 0..=20 {
      let r = fade(&a, &b, step as f32 / 20.0).accent.r();
      assert!(r >= last, "not monotone at {step}");
      last = r;
    }
    let mid = fade(&a, &b, 0.5).accent.r();
    assert!(
      mid > 100 && mid < 200,
      "ease is past the middle at half time: {mid}"
    );
  }

  #[test]
  fn the_ease_matches_css_ease() {
    assert!((ease(0.0)).abs() < 1e-3);
    assert!((ease(1.0) - 1.0).abs() < 1e-3);
    // cubic-bezier(.25,.1,.25,1) at t = 0.5 is about 0.8.
    assert!((ease(0.5) - 0.8).abs() < 0.03, "{}", ease(0.5));
  }

  #[test]
  fn a_fader_runs_for_its_length_restarts_from_what_is_shown_and_ignores_the_same_target() {
    let t0 = Instant::now();
    let mut f = Fader::new(marker(0), t0);
    assert!(!f.running(t0));
    f.retarget(marker(200), PLAYBACK_FADE, t0);
    assert!(f.running(t0 + Duration::from_millis(1999)));
    assert!(!f.running(t0 + PLAYBACK_FADE));
    assert_eq!(f.shown(t0 + PLAYBACK_FADE), marker(200));
    // The same target mid-fade changes nothing.
    let half = t0 + Duration::from_millis(1000);
    let before = f.shown(half);
    f.retarget(marker(200), NAVIGATION_FADE, half);
    assert_eq!(f.shown(half), before);
    assert!(f.running(half + Duration::from_millis(900)));
    // A new target starts from the colour on screen, with the new length.
    f.retarget(marker(50), NAVIGATION_FADE, half);
    assert_eq!(f.shown(half), before);
    assert!(!f.running(half + NAVIGATION_FADE));
    assert_eq!(f.shown(half + NAVIGATION_FADE), marker(50));
  }

  #[test]
  fn a_cover_palette_is_not_the_neutral_one_and_the_neutral_fade_ends_are_exact() {
    let p = palette_of(&flat(200, 40, 40));
    assert_ne!(p.window_top, Palette::NEUTRAL.window_top);
    assert!(p.window_top.r() > p.window_top.g());
    assert_eq!(Palette::lerp(&p, &Palette::NEUTRAL, 0.0), p);
    assert_eq!(Palette::lerp(&p, &Palette::NEUTRAL, 1.0), Palette::NEUTRAL);
  }

  #[test]
  fn the_neutral_palette_is_the_mocks_own_derived_from_a_light_grey() {
    let derived = derive(&[Hsl {
      h: 0.0,
      s: 0.0,
      l: 0.92,
      grey: true,
    }]);
    assert_eq!(derived, Palette::NEUTRAL);
    assert_legible(&Palette::NEUTRAL, "neutral");
    let n = Palette::NEUTRAL;
    // No orange anywhere: every colour is grey.
    for c in [
      n.window_top,
      n.window_bottom,
      n.accent,
      n.highlight,
      n.highlight_text,
    ] {
      assert!(c.r() == c.g() && c.g() == c.b(), "{c:?}");
    }
    assert_eq!(n.window_top, Color32::from_rgb(0x2b, 0x2b, 0x2b));
    assert_eq!(n.window_bottom, Color32::from_rgb(0x1c, 0x1c, 0x1c));
    assert_eq!(n.on_accent, Color32::BLACK);
  }

  fn nav(url: Option<&str>, palette: Option<Palette>) -> Nav {
    Nav {
      mode: Colouring::PlaylistFirst,
      opened_url: url.map(str::to_owned),
      opened_palette: palette,
    }
  }

  /// One frame at `t0 + ms` with `[opened, context, track]` palettes.
  fn frame_at(themer: &mut Themer, t0: Instant, ms: u64, nav: Nav, palettes: [Option<Palette>; 3]) {
    let ctx = egui::Context::default();
    themer.fade(&ctx, nav, palettes, t0 + Duration::from_millis(ms));
  }

  #[test]
  fn the_first_cover_palette_snaps_in_instead_of_fading_from_the_neutral_one() {
    let t0 = Instant::now();
    let mut themer = Themer::new(t0);
    let track = marker(90);
    let ctx = egui::Context::default();
    let theme = themer.fade(&ctx, nav(None, None), [None, None, Some(track)], t0);
    assert_eq!(theme.app, track);
    assert!(!themer.app.running(t0));
  }

  #[test]
  fn a_late_arriving_page_palette_fades_with_the_navigation_length_but_a_new_track_does_not() {
    let t0 = Instant::now();
    let mut themer = Themer::new(t0);
    let (track, other_track, page) = (marker(90), marker(140), marker(30));
    frame_at(
      &mut themer,
      t0,
      0,
      nav(None, None),
      [None, None, Some(track)],
    );
    // The page opens first and its palette follows 100 ms later: that is navigation.
    frame_at(
      &mut themer,
      t0,
      5000,
      nav(Some("page"), None),
      [None, None, Some(track)],
    );
    let opened = [Some(page), None, Some(track)];
    frame_at(&mut themer, t0, 5100, nav(Some("page"), Some(page)), opened);
    assert_eq!(themer.app.length, NAVIGATION_FADE);
    // Leaving the page is navigation too.
    frame_at(
      &mut themer,
      t0,
      12_000,
      nav(None, None),
      [None, None, Some(track)],
    );
    assert_eq!(themer.app.length, NAVIGATION_FADE);
    // A new track is playback.
    frame_at(
      &mut themer,
      t0,
      20_000,
      nav(None, None),
      [None, None, Some(other_track)],
    );
    assert_eq!(themer.app.length, PLAYBACK_FADE);
  }

  fn lum(c: Color32) -> u32 {
    u32::from(c.r()) + u32::from(c.g()) + u32::from(c.b())
  }

  #[test]
  fn the_lyrics_tone_is_the_surround_source_only_while_lyrics_is_visible_and_has_a_backdrop() {
    for app in [
      Source::Opened,
      Source::Context,
      Source::Track,
      Source::Neutral,
    ] {
      assert_eq!(choose_surround(app, true, true), Source::Lyrics);
      assert_eq!(
        choose_surround(app, false, true),
        app,
        "leaving restores it"
      );
      assert_eq!(
        choose_surround(app, true, false),
        app,
        "no backdrop, no tone"
      );
    }
  }

  #[test]
  fn on_lyrics_the_surfaces_are_the_dark_backdrop_tone_and_the_accent_stays() {
    let green = palette_of(&flat(40, 160, 90));
    let t0 = Instant::now();
    let ctx = egui::Context::default();
    let mut surround = Surround::new(t0);
    let off = surround.frame(&ctx, false, Some(&green), None, t0);
    assert_eq!(off.apply(&green), green);
    let settled = t0 + Duration::from_secs(1);
    surround.frame(&ctx, true, Some(&green), None, t0);
    let on = surround
      .frame(&ctx, true, Some(&green), None, settled)
      .apply(&green);
    assert!(
      lum(on.window_top) < lum(green.window_top) / 2,
      "{:?}",
      on.window_top
    );
    assert!(lum(on.window_bottom) < lum(green.window_bottom));
    assert!(
      lum(on.window_top) < 3 * 24,
      "almost black: {:?}",
      on.window_top
    );
    // A faint tint of the cover, not a hard-coded black.
    assert!(on.window_top.g() > on.window_top.r());
    assert_eq!(Tone::of_lyrics(&green).apply(&green), on);
    assert_eq!(
      (on.accent, on.highlight, on.text),
      (green.accent, green.highlight, green.text)
    );
    assert_legible(&on, "lyrics surround");
  }

  #[test]
  fn subtle_tones_any_palettes_surfaces_down_by_its_weight_and_keeps_accent_and_legibility() {
    for palette in [
      palette_of(&flat(40, 160, 90)),
      palette_of(&flat(240, 230, 60)),
      palette_of(&flat(250, 250, 250)),
      Palette::NEUTRAL,
    ] {
      assert_eq!(subtle(&palette, 0.0), palette, "weight 0 changes nothing");
      let full = subtle(&palette, 1.0);
      assert_eq!(full, Tone::of_lyrics(&palette).apply(&palette));
      assert!(lum(full.window_top) <= lum(palette.window_top));
      assert_eq!(
        (full.accent, full.highlight, full.text),
        (palette.accent, palette.highlight, palette.text)
      );
      assert_legible(&full, "subtle");
      let half = subtle(&palette, 0.5);
      assert!(lum(half.window_top) <= lum(palette.window_top));
      assert!(lum(half.window_top) >= lum(full.window_top));
    }
  }

  #[test]
  fn a_brighter_cover_palette_gives_a_brighter_tone() {
    let dim = palette_of(&flat(20, 60, 35));
    let bright = palette_of(&flat(120, 255, 170));
    assert!(lum(Tone::of_lyrics(&bright).top) >= lum(Tone::of_lyrics(&dim).top));
  }

  /// The mean `Covers` reports for a backdrop that is one flat colour.
  fn mean_of(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
  }

  #[test]
  fn the_tone_is_the_backdrops_mean_under_the_page_veil_and_a_bright_cover_gives_a_brighter_one() {
    let mean = mean_of(150, 120, 60);
    let tone = Tone::of_backdrop(mean);
    let under = |alpha: u8| style::over(Color32::from_black_alpha(alpha), mean);
    let close = |a: Color32, b: Color32| {
      [
        a.r().abs_diff(b.r()),
        a.g().abs_diff(b.g()),
        a.b().abs_diff(b.b()),
      ]
      .into_iter()
      .all(|d| d <= 2)
    };
    assert!(close(tone.top, under(0xa6)) && close(tone.bottom, under(0xcc)));
    assert!(close(tone.card_left, under(0xb3)));
    let dark = Tone::of_backdrop(mean_of(40, 30, 20));
    assert!(lum(tone.top) > lum(dark.top) && lum(tone.bottom) > lum(dark.bottom));
  }

  #[test]
  fn the_palette_tone_is_used_until_the_backdrop_mean_is_there_and_then_fades_to_it_and_settles() {
    let green = palette_of(&flat(40, 160, 90));
    let mean = mean_of(200, 190, 180);
    let t0 = Instant::now();
    let ctx = egui::Context::default();
    let mut surround = Surround::new(t0);
    surround.frame(&ctx, true, Some(&green), None, t0);
    let t1 = t0 + NAVIGATION_FADE;
    let before = surround.frame(&ctx, true, Some(&green), None, t1);
    assert_eq!(before.apply(&green), Tone::of_lyrics(&green).apply(&green));
    // The mean arrives: the tone moves to it with the playback fade, then asks for no frame.
    surround.frame(&ctx, true, Some(&green), Some(mean), t1);
    assert!(surround.running(t1 + Duration::from_millis(1999)));
    assert!(!surround.running(t1 + PLAYBACK_FADE));
    let done = surround.frame(&ctx, true, Some(&green), Some(mean), t1 + PLAYBACK_FADE);
    assert_eq!(done.apply(&green), Tone::of_backdrop(mean).apply(&green));
    // Frames after that change nothing and request nothing.
    let later = t1 + PLAYBACK_FADE * 3;
    assert_eq!(
      surround.frame(&ctx, true, Some(&green), Some(mean), later),
      done
    );
    assert!(!surround.running(later));
  }

  #[test]
  fn the_tone_fades_in_and_out_with_the_navigation_fade_and_ends_exactly_at_its_target() {
    let green = palette_of(&flat(40, 160, 90));
    let t0 = Instant::now();
    let ctx = egui::Context::default();
    let mut surround = Surround::new(t0);
    surround.frame(&ctx, false, Some(&green), None, t0);
    surround.frame(&ctx, true, Some(&green), None, t0);
    assert!(surround.running(t0));
    let mid = surround
      .frame(&ctx, true, Some(&green), None, t0 + NAVIGATION_FADE / 2)
      .apply(&green);
    assert!(
      mid.window_top != green.window_top
        && mid.window_top != Tone::of_lyrics(&green).apply(&green).window_top
    );
    let end = t0 + NAVIGATION_FADE;
    assert!(
      !surround.running(end),
      "no repaint is asked for once it arrived"
    );
    assert_eq!(
      surround
        .frame(&ctx, true, Some(&green), None, end)
        .apply(&green),
      Tone::of_lyrics(&green).apply(&green)
    );
    // Leaving restores the previous colours exactly.
    surround.frame(&ctx, false, Some(&green), None, end);
    assert!(surround.running(end));
    let back = end + NAVIGATION_FADE;
    assert!(!surround.running(back));
    assert_eq!(
      surround
        .frame(&ctx, false, Some(&green), None, back)
        .apply(&green),
      green
    );
  }

  #[test]
  fn a_new_track_on_lyrics_fades_the_tone_with_the_playback_fade_and_settles() {
    let (a, b) = (
      palette_of(&flat(40, 160, 90)),
      palette_of(&flat(200, 60, 40)),
    );
    let t0 = Instant::now();
    let ctx = egui::Context::default();
    let mut surround = Surround::new(t0);
    surround.frame(&ctx, true, Some(&a), None, t0);
    let t1 = t0 + NAVIGATION_FADE;
    surround.frame(&ctx, true, Some(&a), None, t1);
    assert!(!surround.running(t1));
    surround.frame(&ctx, true, Some(&b), None, t1);
    assert!(surround.running(t1 + Duration::from_millis(1999)));
    assert!(!surround.running(t1 + PLAYBACK_FADE));
    let done = surround
      .frame(&ctx, true, Some(&b), None, t1 + PLAYBACK_FADE)
      .apply(&b);
    assert_eq!(done, Tone::of_lyrics(&b).apply(&b));
  }

  #[test]
  fn a_page_without_a_backdrop_or_never_visited_lyrics_changes_nothing_and_never_wakes_the_window()
  {
    let p = palette_of(&flat(40, 160, 90));
    let t0 = Instant::now();
    let ctx = egui::Context::default();
    let mut surround = Surround::new(t0);
    for ms in [0, 100, 5000] {
      let tone = surround.frame(&ctx, true, None, None, t0 + Duration::from_millis(ms));
      assert_eq!(tone.apply(&p), p);
      assert!(!surround.running(t0 + Duration::from_millis(ms)));
    }
  }

  #[test]
  fn a_track_change_the_window_was_hidden_for_takes_its_colours_at_once_even_when_they_come_late() {
    let t0 = Instant::now();
    let mut themer = Themer::new(t0);
    let ctx = egui::Context::default();
    let (old, new) = (marker(90), marker(140));
    themer.fade(&ctx, nav(None, None), [None, None, Some(old)], t0);
    crate::egui_ui::link::set_snapping(&ctx, true);
    // The new track's palette is not there yet: the old one is held, then the new one arrives.
    let later = t0 + Duration::from_secs(600);
    themer.fade(&ctx, nav(None, None), [None, None, Some(old)], later);
    let theme = themer.fade(&ctx, nav(None, None), [None, None, Some(new)], later);
    assert_eq!(theme.app, new);
    assert_eq!(theme.fullscreen, new);
    assert!(!themer.app.running(later));
  }

  #[test]
  fn a_live_track_change_after_a_long_idle_still_fades() {
    let t0 = Instant::now();
    let mut themer = Themer::new(t0);
    let ctx = egui::Context::default();
    themer.fade(&ctx, nav(None, None), [None, None, Some(marker(90))], t0);
    let later = t0 + Duration::from_secs(600);
    themer.fade(
      &ctx,
      nav(None, None),
      [None, None, Some(marker(140))],
      later,
    );
    assert!(themer.app.running(later));
  }

  #[test]
  fn a_fade_running_when_the_window_was_hidden_is_over_on_return() {
    let t0 = Instant::now();
    let mut themer = Themer::new(t0);
    let ctx = egui::Context::default();
    themer.fade(&ctx, nav(None, None), [None, None, Some(marker(90))], t0);
    let live = t0 + Duration::from_secs(10);
    themer.fade(&ctx, nav(None, None), [None, None, Some(marker(140))], live);
    let back = live + Duration::from_secs(300);
    let theme = themer.fade(&ctx, nav(None, None), [None, None, Some(marker(140))], back);
    assert_eq!(theme.app, marker(140));
    assert!(!themer.app.running(back));
  }

  #[test]
  fn an_old_palette_is_held_for_two_seconds_or_until_the_new_cover_fails() {
    let old = Palette {
      window_top: Color32::RED,
      ..Palette::NEUTRAL
    };
    let t0 = Instant::now();
    let at = |secs: f32| t0 + Duration::from_secs_f32(secs);
    let mut held = Held::default();
    assert_eq!(
      held.step(Some("a"), Some(old), false, t0),
      (Some(old), None)
    );
    let two = Duration::from_secs(2);
    assert_eq!(
      held.step(Some("b"), None, false, at(5.0)),
      (Some(old), Some(two)),
      "a new track does not flash neutral, and the window wakes when the hold ends"
    );
    assert_eq!(held.step(Some("b"), None, false, at(7.0)), (None, None));
    // It comes after all, and the next one fails at once.
    held.step(Some("b"), Some(old), false, at(9.0));
    assert_eq!(held.step(Some("c"), None, true, at(9.1)), (None, None));
  }
}
