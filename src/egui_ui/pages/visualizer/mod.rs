//! The visualizer page (the mock's `#v-visualizer`): the engine's own audio capture drawn in one
//! of two styles, with the style switch, the cover and lyrics chips and a cover and title block
//! on top. Bars are cava-style rounded bars with a faint reflection, the lyric stack sitting in
//! the reflection; the glow is the user's quickshell ambient wallpaper (a blurred, drifting cover
//! under eight soft tinted lights that follow bass, mids and highs), the lyric stack centred.
//!
//! Levels come from [`VizSlot`] (the engine thread leaves its latest cava frame there at about
//! 30 Hz) and are smoothed here at the window's own frame rate, so motion stays fluid whatever
//! the engine's tick rate is. The page repaints every frame only while sound plays or the bars
//! are still settling; paused and settled it asks for nothing.

pub mod glow;

use super::lyrics::backdrop::{Backdrop, Look};
use super::lyrics::stack::{self, Stack};
use super::lyrics::{situation, Env as LyricsEnv, Situation};
use crate::egui_ui::cache::{Covers, Size};
use crate::egui_ui::link::Command;
use crate::egui_ui::model::Snapshot;
use crate::egui_ui::settings::{GlowStyle, VizSmoothing, VizStyle};
use crate::egui_ui::style::{self, Palette};
use crate::egui_ui::viz::{
  approach, Capture, Gain, Levels, Synthetic, VizSlot, BARS, POINT_TAU_REACTIVE, REACTIVE_GAIN_CAP,
  STALE, TINT_TAU,
};
use crate::egui_ui::widgets::cover;
use eframe::egui::{
  pos2, vec2, Align, Align2, Color32, CornerRadius, Layout, Painter, Rect, RichText, Sense, Stroke,
  StrokeKind, TextureHandle, TextureOptions, Ui, UiBuilder,
};
use std::time::{Duration, Instant};

/// What the page needs besides the snapshot.
pub struct Env<'a> {
  pub slot: &'a VizSlot,
  pub style: VizStyle,
  /// How calmly the bars and the glow follow the levels.
  pub smoothing: VizSmoothing,
  /// How the glow reacts (it applies wherever the glow is drawn, the fullscreen view included).
  pub glow: GlowStyle,
  /// `--offline`: levels from a synthetic source, since no capture runs.
  pub synthetic: Option<Synthetic>,
}

/// How often a playing page with settled levels still repaints for the lyric sweep.
const SWEEP_FRAME: Duration = Duration::from_millis(33);
/// The mock's bars: margin, bar width as a share of the slot, and the reflection.
const SIDE_MARGIN: f32 = 0.06;
const BAR_SHARE: f32 = 0.62;
const REFLECTION_ALPHA: f32 = 0.14;
const REFLECTION_SHARE: f32 = 0.45;
/// How fast the bars make room for the lyrics (the mock's `.35`).
const LAYOUT_TAU: f32 = 0.35;

/// Three colours as 0..255 floats, so they ease without rounding.
type Tint = [[f32; 3]; 3];

fn rgb(colour: Color32) -> [f32; 3] {
  [
    f32::from(colour.r()),
    f32::from(colour.g()),
    f32::from(colour.b()),
  ]
}

fn colour_of(c: [f32; 3]) -> Color32 {
  Color32::from_rgb(c[0].round() as u8, c[1].round() as u8, c[2].round() as u8)
}

/// The colour the bars' gradient has at `t` (0 left to 1 right): three stops.
fn along(stops: &Tint, t: f32) -> [f32; 3] {
  let (a, b, k) = if t < 0.5 {
    (stops[0], stops[1], t * 2.0)
  } else {
    (stops[1], stops[2], (t - 0.5) * 2.0)
  };
  std::array::from_fn(|i| a[i] + (b[i] - a[i]) * k.clamp(0.0, 1.0))
}

#[derive(Default)]
pub struct State {
  levels: Levels,
  /// Divides the playback volume out of the engine's levels.
  gain: Gain,
  /// The once-a-second diagnostics line (`SPOTAGUI_TRACE_VIZ`).
  trace: crate::egui_ui::viztrace::Trace,
  /// The bars' and the glow's colours as they are now, easing towards the palette's.
  tints: Option<(Tint, Tint)>,
  points: glow::Points,
  sprite: Option<TextureHandle>,
  noise: Option<TextureHandle>,
  backdrop: Backdrop,
  stack: Stack,
  last_time: Option<f64>,
  /// 0 to 1: how much the bars have made room for the lyrics.
  room: f32,
  /// The chips; the mock keeps them for the session only.
  hide_cover: bool,
  hide_lyrics: bool,
}

impl State {
  /// The page opens: a cover that is ready shows at once.
  pub fn enter(&mut self) {
    self.backdrop.enter();
    self.stack.reset();
    self.last_time = None;
  }

  /// The smoothed bar levels as drawn now.
  #[cfg(test)]
  pub(crate) fn bars(&self) -> [f32; BARS] {
    self.levels.bars
  }

  /// Another track plays: its lines take their places at once.
  pub fn reset_stack(&mut self) {
    self.stack.reset();
  }
}

/// What the bars and the glow should reach now, and whether it is real sound (to be gained): the
/// engine's frame when sound plays and the frame is fresh, the synthetic source offline (scaled
/// by the volume, as a capture after the player's volume would be), and the idle look otherwise.
fn targets(view: &Snapshot, env: &Env, time: f64, at: Instant) -> ([f32; BARS], bool) {
  let idle = (Levels::idle_targets(), false);
  if !view.is_playing() {
    return idle;
  }
  if let Some(mode) = env.synthetic {
    if mode == Synthetic::Silence {
      return idle;
    }
    let volume = f32::from(view.playback.volume_percent) / 100.0;
    return (mode.targets(time).map(|level| level * volume), true);
  }
  match env.slot.latest() {
    Some((made, frame)) if at.saturating_duration_since(made) < STALE => (frame, true),
    _ => idle,
  }
}

/// What one frame of the scene says about repainting.
pub struct Scene {
  pub playing: bool,
  /// Levels, colours, room, the cover fade or the lyric stack are still moving.
  moving: bool,
  /// Everything settled, yet a playing glow's drift and the lyric sweep need frames.
  ticking: bool,
}

impl Scene {
  /// Every frame while something moves; a playing scene with nothing to hear still ticks the sweep.
  pub fn request_repaint(&self, ctx: &eframe::egui::Context) {
    if self.moving {
      ctx.request_repaint();
    } else if self.ticking {
      ctx.request_repaint_after(SWEEP_FRAME);
    }
  }
}

/// The scene the page and the fullscreen view share: the engine's levels, the background of
/// `style` in `area` (the glow with its drifting cover, lights, vignette and noise, or the bars)
/// and the lyric stack of font size `fs` centred in `host`. It says the view is watched.
#[allow(clippy::too_many_arguments)]
pub fn scene(
  ui: &mut Ui,
  view: &Snapshot,
  state: &mut State,
  covers: &Covers,
  lyrics: &LyricsEnv,
  env: &Env,
  at: Instant,
  area: Rect,
  host: Rect,
  fs: f32,
  lyrics_on: bool,
) -> Scene {
  let time = ui.input(|input| input.time);
  let dt = state.last_time.map_or(0.0, |last| (time - last) as f32);
  state.last_time = Some(time);
  // The glow in its Static style hears nothing: the page is not "watched", so the capture is
  // not asked for (or closes after its linger), and nothing below asks for a repaint.
  let glow_on = env.style == VizStyle::Glow;
  let still = glow_on && env.glow == GlowStyle::Static;
  let reactive = glow_on && env.glow == GlowStyle::Reactive;
  // A minimised window may keep painting on some backends: it is not watching.
  if still {
    env.slot.unwatch();
  } else if ui.input(|input| input.viewport().minimized) != Some(true) {
    env.slot.watch(at);
  }
  env.slot.set_reactive(reactive);
  // The page uses the track's palette in every colouring mode but Off, which is neutral grey.
  let palette = lyrics.track.unwrap_or(Palette::NEUTRAL);
  let playing = view.is_playing();

  // The levels (not for the Static glow: it rests at one fixed picture).
  let smoothing = env.smoothing.scale();
  let settled = if still {
    state.points.rest();
    true
  } else {
    let (raw, real) = targets(view, env, time, at);
    state.gain.note_volume(view.playback.volume_percent);
    let wanted = match (real, reactive) {
      (false, _) => raw,
      (true, false) => state.gain.apply(&raw, dt),
      (true, true) => state.gain.apply_capped(&raw, dt, REACTIVE_GAIN_CAP),
    };
    let fullscreen = ui.input(|input| input.viewport().fullscreen) == Some(true);
    state.trace.note(
      time,
      &raw,
      &wanted,
      &crate::egui_ui::viztrace::Frame {
        scene: if fullscreen { "fullscreen" } else { "page" },
        real,
        gain: if real { state.gain.gain() } else { 1.0 },
        volume: view.playback.volume_percent,
      },
    );
    let before = state.levels.phi;
    let step = dt.min(crate::egui_ui::viz::MAX_STEP);
    let settled = if reactive {
      state.levels.step_reactive(&wanted, playing, dt, smoothing);
      state.points.step_with(
        &state.levels.glow_bands,
        state.levels.phi,
        step,
        smoothing,
        POINT_TAU_REACTIVE,
      );
      state.levels.settled(&wanted) && state.levels.glow_settled(&wanted)
    } else {
      state.levels.step(&wanted, playing, dt, smoothing);
      state
        .points
        .step(&state.levels.bands, state.levels.phi, step, smoothing);
      state.levels.settled(&wanted)
    };
    if settled {
      // Nothing to hear: the tints rest where they are.
      state.levels.phi = before;
    }
    settled
  };

  // The colours ease towards the palette's.
  let target: (Tint, Tint) = (palette.bars.map(rgb), palette.glow.map(rgb));
  let mut colours_moving = false;
  let tints = state.tints.get_or_insert(target);
  for (now, to) in tints
    .0
    .iter_mut()
    .chain(&mut tints.1)
    .zip(target.0.iter().chain(&target.1))
  {
    for c in 0..3 {
      now[c] = approach(
        now[c],
        to[c],
        dt.min(crate::egui_ui::viz::MAX_STEP),
        TINT_TAU,
      );
      colours_moving |= (now[c] - to[c]).abs() > 0.5;
    }
  }
  let (bar_tints, glow_tints) = *tints;

  // Room for the lyrics under the bars.
  let synced = situation(view) == Situation::Synced;
  let want_room = f32::from(u8::from(synced && lyrics_on));
  state.room = approach(
    state.room,
    want_room,
    dt.min(crate::egui_ui::viz::MAX_STEP),
    LAYOUT_TAU,
  );
  let room_moving = (state.room - want_room).abs() > 0.002;

  let narrow = ui.ctx().content_rect().width() <= 1000.0;
  let cover_side = if narrow { 64.0 } else { 96.0 };
  let head_height = 12.0
    + 32.0
    + if state.hide_cover {
      0.0
    } else {
      14.0 + cover_side
    };
  let painter = ui.painter().with_clip_rect(area.intersect(ui.clip_rect()));
  let cover_url = view
    .playback
    .item
    .as_ref()
    .and_then(|item| item.image_url.as_deref());
  let mut moving = false;

  match env.style {
    VizStyle::Bars => {
      style::gradient(&painter, area, palette.window_top, palette.window_bottom);
      paint_bars(
        &painter,
        area,
        &state.levels.bars,
        &bar_tints,
        state.room,
        head_height,
      );
    }
    VizStyle::Glow => {
      state.backdrop.freeze(still);
      match lyrics.track {
        Some(track) => state
          .backdrop
          .paint(ui, area, covers, cover_url, &track, time, Look::GLOW),
        None => {
          state.backdrop.clear();
          state
            .backdrop
            .paint(ui, area, covers, None, &Palette::NEUTRAL, time, Look::GLOW);
        }
      }
      let sprite = state
        .sprite
        .get_or_insert_with(|| {
          ui.ctx().load_texture(
            "viz-glow-sprite",
            glow::sprite_image(),
            TextureOptions::LINEAR,
          )
        })
        .id();
      glow::paint(&painter, area, sprite, &state.points, &glow_tints);
      glow::vignette(&painter, area);
      let noise = state
        .noise
        .get_or_insert_with(|| {
          ui.ctx().load_texture(
            "viz-glow-noise",
            glow::noise_image(),
            TextureOptions::NEAREST_REPEAT,
          )
        })
        .id();
      glow::paint_noise(&painter, area, noise);
      moving |= state.backdrop.fading();
    }
  }

  let position = view.position_now(at);
  moving |= state.stack.show(
    ui,
    host,
    fs,
    view,
    lyrics_on,
    position,
    lyrics.offset_ms,
    time,
    area,
  );
  Scene {
    playing,
    moving: !settled || colours_moving || room_moving || moving,
    ticking: playing && ((glow_on && !still) || state.stack.is_on()),
  }
}

#[allow(clippy::too_many_arguments)]
pub fn show(
  ui: &mut Ui,
  view: &Snapshot,
  state: &mut State,
  covers: &Covers,
  lyrics: &LyricsEnv,
  env: &Env,
  at: Instant,
  commands: &mut Vec<Command>,
) {
  let (area, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
  let palette = lyrics.track.unwrap_or(Palette::NEUTRAL);
  // The lyric stack: in the reflection under the bars, or in the middle of the glow.
  let host = match env.style {
    VizStyle::Bars => {
      let top = area.height() * 0.65 + 8.0;
      Rect::from_min_max(
        pos2(area.left(), area.top() + top),
        pos2(area.right(), area.bottom() - 22.0),
      )
    }
    VizStyle::Glow => area,
  };
  let fs = stack::font_size(area.height(), host);
  let lyrics_on = !state.hide_lyrics;
  let scene = scene(
    ui, view, state, covers, lyrics, env, at, area, host, fs, lyrics_on,
  );
  let narrow = ui.ctx().content_rect().width() <= 1000.0;
  let cover_side = if narrow { 64.0 } else { 96.0 };

  head(
    ui, area, &palette, state, view, covers, env.style, cover_side, commands,
  );

  let hears = !(env.style == VizStyle::Glow && env.glow == GlowStyle::Static);
  if hears && scene.playing && env.synthetic.is_none() && env.slot.capture() == Capture::Unavailable
  {
    ui.painter()
      .with_clip_rect(area.intersect(ui.clip_rect()))
      .text(
        pos2(area.center().x, area.bottom() - 6.0),
        Align2::CENTER_BOTTOM,
        "No audio capture on this system: the bars rest.",
        style::regular(12.0),
        palette.text_3,
      );
  }

  scene.request_repaint(ui.ctx());
}

/// The bars and their reflection (the mock's `drawBars`).
fn paint_bars(
  painter: &Painter,
  area: Rect,
  levels: &[f32; BARS],
  tints: &Tint,
  room: f32,
  head: f32,
) {
  let (w, h) = (area.width(), area.height());
  let margin = w * SIDE_MARGIN;
  let slot = (w - 2.0 * margin) / BARS as f32;
  let width = slot * BAR_SHARE;
  let base = h * (0.72 - 0.07 * room);
  let tallest = (h * (0.5 - 0.15 * room))
    .min(base - head - width - 10.0)
    .max(8.0);
  let radius = CornerRadius::same((width / 2.0).round().clamp(0.0, 255.0) as u8);
  for (i, level) in levels.iter().enumerate() {
    let x = area.left() + margin + i as f32 * slot + (slot - width) / 2.0;
    let colour = colour_of(along(
      tints,
      (x + width / 2.0 - area.left() - margin) / (w - 2.0 * margin),
    ));
    let bar = width + level * tallest;
    painter.rect_filled(
      Rect::from_min_size(pos2(x, area.top() + base - bar), vec2(width, bar)),
      radius,
      colour,
    );
    painter.rect_filled(
      Rect::from_min_size(
        pos2(x, area.top() + base + 8.0),
        vec2(width, bar * REFLECTION_SHARE),
      ),
      radius,
      colour.gamma_multiply(REFLECTION_ALPHA * (1.0 - 0.45 * room)),
    );
  }
}

/// The switch, the two chips and the cover block, in the page's top left (`.vz-head`).
#[allow(clippy::too_many_arguments)]
fn head(
  ui: &mut Ui,
  area: Rect,
  palette: &Palette,
  state: &mut State,
  view: &Snapshot,
  covers: &Covers,
  style_now: VizStyle,
  cover_side: f32,
  commands: &mut Vec<Command>,
) {
  let rect = Rect::from_min_max(
    area.min + vec2(16.0, 12.0),
    pos2(area.right() - 16.0, area.bottom()),
  );
  let mut head = ui.new_child(UiBuilder::new().max_rect(rect));
  head.spacing_mut().item_spacing = vec2(8.0, 0.0);
  head.vertical(|ui| {
    ui.horizontal(|ui| {
      ui.spacing_mut().item_spacing.x = 8.0;
      if let Some(picked) = switch(ui, palette, style_now) {
        commands.push(Command::VizStyle(picked));
      }
      state.hide_cover ^= chip(
        ui,
        palette,
        "Show cover",
        !state.hide_cover,
        "viz-chip-cover",
      );
      state.hide_lyrics ^= chip(
        ui,
        palette,
        "Show lyrics",
        !state.hide_lyrics,
        "viz-chip-lyrics",
      );
    });
    if state.hide_cover {
      return;
    }
    ui.add_space(14.0);
    // `align-items: center`: a row exactly as tall as the cover, its text centred on it.
    let row = vec2(ui.available_width(), cover_side);
    ui.allocate_ui_with_layout(row, Layout::left_to_right(Align::Center), |ui| {
      ui.spacing_mut().item_spacing.x = 0.0;
      // `margin: 14px 0 0 12px`, and no left margin on a small window.
      ui.add_space(if cover_side < 96.0 { 0.0 } else { 12.0 });
      let url = view
        .playback
        .item
        .as_ref()
        .and_then(|item| item.image_url.as_deref());
      cover(ui, palette, covers, url, Size::Card, cover_side, 18.0, true);
      ui.add_space(14.0);
      if let Some(item) = &view.playback.item {
        let text = vec2(ui.available_width(), cover_side);
        ui.allocate_ui_with_layout(text, Layout::top_down(Align::Min), |ui| {
          ui.spacing_mut().item_spacing.y = 0.0;
          // Centred on the cover by hand (two lines of about 1.2 x their font size).
          ui.add_space(((cover_side - (16.8 + 14.0) * 1.2) / 2.0).max(0.0));
          ui.label(
            RichText::new(&item.title)
              .font(style::semibold(16.8))
              .color(palette.text),
          );
          let sub = if item.album.is_empty() {
            item.artists.join(", ")
          } else {
            format!("{} \u{b7} {}", item.artists.join(", "), item.album)
          };
          ui.label(
            RichText::new(sub)
              .font(style::regular(14.0))
              .color(palette.text_2),
          );
        });
      }
    });
  });
}

/// `.vz-top .seg`: the style switch, on the dark `#000000a0` the page's controls have.
fn switch(ui: &mut Ui, palette: &Palette, current: VizStyle) -> Option<VizStyle> {
  let font = style::medium(12.9);
  let options = [(VizStyle::Bars, "Bars"), (VizStyle::Glow, "Glow")];
  let galleys: Vec<_> = options
    .iter()
    .map(|(_, label)| {
      ui.painter()
        .layout_no_wrap((*label).to_owned(), font.clone(), palette.text_2)
    })
    .collect();
  let widths: Vec<f32> = galleys.iter().map(|g| g.size().x + 28.0).collect();
  let (rect, _) =
    ui.allocate_exact_size(vec2(widths.iter().sum::<f32>() + 8.0, 38.0), Sense::hover());
  ui.painter().rect(
    rect,
    CornerRadius::same(99),
    Color32::from_black_alpha(0xa0),
    Stroke::new(1.0, palette.hairline),
    StrokeKind::Inside,
  );
  let mut picked = None;
  let mut x = rect.left() + 4.0;
  for (k, (style_of, label)) in options.iter().enumerate() {
    let cell = Rect::from_min_size(pos2(x, rect.top() + 4.0), vec2(widths[k], 30.0));
    x += widths[k];
    let response = ui.interact(cell, ui.scope_id().with(("viz-style", k)), Sense::click());
    let chosen = *style_of == current;
    if chosen {
      ui.painter()
        .rect_filled(cell, CornerRadius::same(99), palette.text);
    }
    let colour = if chosen {
      Color32::BLACK
    } else if response.hovered() {
      palette.text
    } else {
      palette.text_2
    };
    ui.painter().text(
      cell.center(),
      Align2::CENTER_CENTER,
      label,
      font.clone(),
      colour,
    );
    if response.clicked() && !chosen {
      picked = Some(*style_of);
    }
  }
  picked
}

/// `.chipb`: a dark pill that rings in the highlight while it is on. Returns whether it was clicked.
fn chip(ui: &mut Ui, palette: &Palette, label: &str, on: bool, id: &str) -> bool {
  let font = style::medium(12.6);
  let galley = ui
    .painter()
    .layout_no_wrap(label.to_owned(), font.clone(), palette.text_2);
  let (rect, _) = ui.allocate_exact_size(vec2(galley.size().x + 26.0, 32.0), Sense::hover());
  let response = ui.interact(rect, ui.scope_id().with(id), Sense::click());
  let painter = ui.painter();
  painter.rect_filled(
    rect,
    CornerRadius::same(99),
    Color32::from_black_alpha(0xa0),
  );
  if on {
    painter.rect_stroke(
      rect,
      CornerRadius::same(99),
      Stroke::new(1.5, palette.highlight),
      StrokeKind::Inside,
    );
  }
  let colour = if on || response.hovered() {
    palette.text
  } else {
    palette.text_2
  };
  painter.text(rect.center(), Align2::CENTER_CENTER, label, font, colour);
  response.clicked()
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::egui_ui::model::{NowPlaying, PlaybackView};
  use eframe::egui::{Context, RawInput};
  use std::sync::Arc;

  fn playing_view(playing: bool) -> Snapshot {
    let mut view = Snapshot::default();
    view.playback = Arc::new(PlaybackView {
      item: Some(NowPlaying {
        title: "Song".into(),
        artists: vec!["Band".into()],
        duration_ms: 60_000,
        is_playing: playing,
        ..NowPlaying::default()
      }),
      volume_percent: 100,
      ..PlaybackView::default()
    });
    view
  }

  /// `view` with synced lyrics that begin half a minute in.
  fn in_an_intro(mut view: Snapshot) -> Snapshot {
    use crate::egui_ui::model::{LyricLine, LyricsState, LyricsView};
    view.lyrics = Arc::new(LyricsView {
      track: Some(("Song".into(), "Band".into())),
      state: LyricsState::Found,
      synced: true,
      lines: vec![LyricLine {
        at_ms: 30_000,
        text: "First".into(),
      }],
      ..LyricsView::default()
    });
    view
  }

  fn frame_of(level: f32) -> [f32; BARS] {
    [level; BARS]
  }

  #[test]
  fn the_bars_follow_the_engines_fresh_frame_while_playing_and_rest_otherwise() {
    let slot = VizSlot::default();
    let env = Env {
      slot: &slot,
      style: VizStyle::Bars,
      synthetic: None,
      smoothing: crate::egui_ui::settings::VizSmoothing::Medium,
      glow: crate::egui_ui::settings::GlowStyle::Smooth,
    };
    let now = Instant::now();
    slot.publish(&[0.9; BARS], now);
    assert_eq!(
      targets(&playing_view(true), &env, 0.0, now),
      (frame_of(0.9), true)
    );
    // A frame the capture stopped bringing is not heard any more.
    let late = now + STALE + Duration::from_millis(10);
    assert_eq!(
      targets(&playing_view(true), &env, 0.0, late),
      (Levels::idle_targets(), false)
    );
    // A paused player shows the idle look whatever the capture hears (it hears the whole computer).
    assert_eq!(
      targets(&playing_view(false), &env, 0.0, now),
      (Levels::idle_targets(), false)
    );
  }

  #[test]
  fn a_synthetic_source_moves_the_bars_offline_only_while_playing() {
    let slot = VizSlot::default();
    let env = Env {
      slot: &slot,
      style: VizStyle::Bars,
      synthetic: Some(Synthetic::Loud),
      smoothing: crate::egui_ui::settings::VizSmoothing::Medium,
      glow: crate::egui_ui::settings::GlowStyle::Smooth,
    };
    let mut loud = playing_view(true);
    Arc::make_mut(&mut loud.playback).volume_percent = 100;
    assert!(targets(&loud, &env, 1.0, Instant::now()).0[0] > 0.5);
    // The synthetic capture is after the volume, as the engine's is.
    Arc::make_mut(&mut loud.playback).volume_percent = 10;
    assert!(targets(&loud, &env, 1.0, Instant::now()).0[0] < 0.15);
    assert_eq!(
      targets(&playing_view(false), &env, 1.0, Instant::now()),
      (Levels::idle_targets(), false)
    );
  }

  #[test]
  fn the_gradient_runs_from_the_first_tint_through_the_second_to_the_third() {
    let stops = [[255.0, 0.0, 0.0], [0.0, 255.0, 0.0], [0.0, 0.0, 255.0]];
    assert_eq!(along(&stops, 0.0), [255.0, 0.0, 0.0]);
    assert_eq!(along(&stops, 0.5), [0.0, 255.0, 0.0]);
    assert_eq!(along(&stops, 1.0), [0.0, 0.0, 255.0]);
    assert_eq!(along(&stops, 0.25), [127.5, 127.5, 0.0]);
  }

  /// A frame of the page in a real context: returns the commands and whether it asked to repaint.
  fn frame(
    ctx: &Context,
    view: &Snapshot,
    state: &mut State,
    env: &Env,
    time: f64,
  ) -> (Vec<Command>, bool) {
    let mut commands = Vec::new();
    let input = RawInput {
      screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 600.0))),
      time: Some(time),
      ..Default::default()
    };
    let covers = Covers::off();
    let lyrics = LyricsEnv {
      track: None,
      offset_ms: 0,
    };
    let mut output = ctx.run_ui(input, |ui| {
      show(
        ui,
        view,
        state,
        &covers,
        &lyrics,
        env,
        Instant::now(),
        &mut commands,
      );
    });
    output.textures_delta.clear();
    let repaint = output
      .viewport_output
      .values()
      .any(|v| v.repaint_delay < Duration::from_secs(1));
    (commands, repaint)
  }

  #[test]
  fn a_paused_page_with_settled_bars_asks_for_no_repaint_and_a_playing_one_does() {
    let ctx = Context::default();
    style::install(&ctx);
    let slot = VizSlot::default();
    let env = Env {
      slot: &slot,
      style: VizStyle::Bars,
      synthetic: None,
      smoothing: crate::egui_ui::settings::VizSmoothing::Medium,
      glow: crate::egui_ui::settings::GlowStyle::Smooth,
    };
    let mut state = State::default();
    let paused = playing_view(false);
    // The bars start at the idle look: nothing moves.
    let mut quiet = true;
    for k in 0..4 {
      let (_, repaint) = frame(&ctx, &paused, &mut state, &env, 1.0 + f64::from(k) * 0.016);
      quiet = !repaint;
    }
    assert!(quiet, "a paused, settled page must not repaint");
    let synthetic = Env {
      slot: &slot,
      style: VizStyle::Bars,
      synthetic: Some(Synthetic::Beat),
      smoothing: crate::egui_ui::settings::VizSmoothing::Medium,
      glow: crate::egui_ui::settings::GlowStyle::Smooth,
    };
    let (_, repaint) = frame(&ctx, &playing_view(true), &mut state, &synthetic, 2.0);
    assert!(repaint, "a playing page repaints");
  }

  #[test]
  fn the_waiting_dots_stand_still_while_paused_and_breathe_while_playing() {
    let ctx = Context::default();
    style::install(&ctx);
    let slot = VizSlot::default();
    let env = Env {
      slot: &slot,
      style: VizStyle::Bars,
      synthetic: None,
      smoothing: crate::egui_ui::settings::VizSmoothing::Medium,
      glow: crate::egui_ui::settings::GlowStyle::Smooth,
    };
    let mut state = State::default();
    let mut time = 1.0;
    let mut run = |playing: bool, seconds: f64, state: &mut State| {
      let mut view = in_an_intro(playing_view(playing));
      view.position = crate::egui_ui::model::Position::new(1_000, Instant::now());
      let end = time + seconds;
      let mut repaint = true;
      while time < end {
        repaint = frame(&ctx, &view, state, &env, time).1;
        time += 0.016;
      }
      repaint
    };
    // The lines and dots fade in while paused; then nothing moves.
    assert!(run(false, 0.1, &mut state), "the fade-in runs");
    assert!(!run(false, 3.0, &mut state), "paused in an intro is still");
    assert!(run(true, 1.0, &mut state), "playing, the dots breathe");
    assert!(!run(false, 3.0, &mut state), "and stop with the music");
  }

  #[test]
  fn the_page_says_it_is_watched_and_the_glow_draws_in_a_real_frame() {
    let ctx = Context::default();
    style::install(&ctx);
    let slot = VizSlot::default();
    let env = Env {
      slot: &slot,
      style: VizStyle::Glow,
      synthetic: Some(Synthetic::Beat),
      smoothing: crate::egui_ui::settings::VizSmoothing::Medium,
      glow: crate::egui_ui::settings::GlowStyle::Smooth,
    };
    let mut state = State::default();
    assert!(!slot.watched(Instant::now()));
    frame(&ctx, &playing_view(true), &mut state, &env, 1.0);
    assert!(slot.watched(Instant::now()));
    assert!(state.sprite.is_some());
  }

  fn glow_env(slot: &VizSlot, glow: GlowStyle) -> Env<'_> {
    Env {
      slot,
      style: VizStyle::Glow,
      synthetic: Some(Synthetic::Beat),
      smoothing: crate::egui_ui::settings::VizSmoothing::Medium,
      glow,
    }
  }

  #[test]
  fn the_static_glow_is_one_picture_that_wants_no_capture_and_no_repaints() {
    let ctx = Context::default();
    style::install(&ctx);
    let slot = VizSlot::default();
    let env = glow_env(&slot, GlowStyle::Static);
    let mut state = State::default();
    let view = playing_view(true);
    let mut rest = glow::Points::default();
    rest.rest();
    let mut repaints = 0;
    for k in 0..12 {
      let (_, repaint) = frame(&ctx, &view, &mut state, &env, 1.0 + f64::from(k) * 0.37);
      repaints += u32::from(repaint && k >= 4);
      assert_eq!(
        state.points, rest,
        "frame {k}: the same picture whatever the sound does"
      );
    }
    assert_eq!(
      repaints, 0,
      "a settled static page asks for no repaint, even while playing"
    );
    let now = Instant::now();
    assert!(
      !slot.watched(now),
      "the page is not watched, so no capture is wanted"
    );
    let mut feed = crate::egui_ui::viz::Feed::default();
    feed.note(slot.watched(now), true, false, now);
    assert!(!feed.wants_capture(true, now));
    assert!(!slot.wants_fast_filter(now));
  }

  #[test]
  fn the_reactive_glow_is_watched_and_asks_for_the_light_filter_and_the_smooth_one_does_not() {
    let ctx = Context::default();
    style::install(&ctx);
    let view = playing_view(true);
    for (glow, fast) in [(GlowStyle::Reactive, true), (GlowStyle::Smooth, false)] {
      let slot = VizSlot::default();
      let env = glow_env(&slot, glow);
      let mut state = State::default();
      let (_, repaint) = frame(&ctx, &view, &mut state, &env, 1.0);
      let (_, _) = frame(&ctx, &view, &mut state, &env, 1.1);
      let now = Instant::now();
      assert!(slot.watched(now), "{glow:?}");
      assert_eq!(slot.wants_fast_filter(now), fast, "{glow:?}");
      assert!(repaint, "{glow:?} repaints while sound plays");
    }
    // The Bars never ask for the light filter, whatever the glow setting.
    let slot = VizSlot::default();
    let env = Env {
      style: VizStyle::Bars,
      ..glow_env(&slot, GlowStyle::Reactive)
    };
    frame(&ctx, &view, &mut State::default(), &env, 1.0);
    assert!(!slot.wants_fast_filter(Instant::now()));
  }

  #[test]
  fn the_reactive_glow_moves_its_points_while_the_static_one_does_not() {
    let ctx = Context::default();
    style::install(&ctx);
    let view = playing_view(true);
    let slot = VizSlot::default();
    let mut state = State::default();
    let env = glow_env(&slot, GlowStyle::Reactive);
    let mut seen = Vec::new();
    for k in 0..20 {
      frame(&ctx, &view, &mut state, &env, 1.0 + f64::from(k) * 0.033);
      seen.push(state.points.clone());
    }
    assert!(seen.windows(2).any(|w| w[0] != w[1]));
  }
}
