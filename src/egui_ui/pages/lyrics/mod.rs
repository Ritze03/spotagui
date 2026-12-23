//! The lyrics page (the mock's `#v-lyrics`): only the lyrics, over the playing track's blurred
//! cover (the cover and title live in the left column). The active line sits in the middle,
//! larger and brighter, with a soft sweep showing how far along it is; the lines around it fade
//! with their distance. A click on a line seeks to it, scrolling by hand pauses the following
//! until the sync menu, `f`, Escape or a click on a line resumes it.
//!
//! Timing is the playhead the bar shows (interpolated between the engine's updates) minus
//! spotagui's own offset; the engine's lyric nudge is never touched.

pub mod backdrop;
pub mod layout;
pub mod stack;
pub mod sync;
pub mod timing;

use crate::core::action::Action;
use crate::egui_ui::bar::logic::{Head, Seek};
use crate::egui_ui::cache::Covers;
use crate::egui_ui::link::{Call, Command};
use crate::egui_ui::model::{LyricsState, LyricsView, Snapshot};
use crate::egui_ui::style::{self, Palette};
use backdrop::Backdrop;
use eframe::egui::emath::TSTransform;
use eframe::egui::epaint::TextShape;
use eframe::egui::{
  pos2, vec2, Align, Align2, Color32, Frame, Id, Layout as UiLayout, Margin, Rect, RichText, Sense,
  Ui, UiBuilder,
};
use layout::Layout;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What the page needs besides the snapshot.
#[derive(Debug, Clone, Copy)]
pub struct Env {
  /// The playing track's palette: none when the colouring is Off or there is no cover.
  pub track: Option<Palette>,
  /// spotagui's own timing offset, in milliseconds.
  pub offset_ms: i64,
}

/// The mock's transition on the lines' scale and opacity, and its scroll glide.
const FADE_SECONDS: f64 = stack::GLIDE_SECONDS;
const SCROLL_SECONDS: f64 = 0.8;
/// How often a playing page repaints for the sweep and the drift.
const FRAME: Duration = Duration::from_millis(33);
/// `.ly-line:hover{opacity:.8}`.
const HOVER_OPACITY: f32 = 0.8;
/// Plain lyrics: every line the same, a little smaller and quieter than a current one.
const PLAIN_SCALE: f32 = 0.9;
const PLAIN_OPACITY: f32 = 0.85;
/// The room above plain lyrics, as a share of the column's width.
const PLAIN_FLOAT: f32 = 0.06;

/// What the page has to show for the playing track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Situation {
  Nothing,
  Episode,
  Loading,
  NoLyrics,
  /// The lookup failed: there may be some.
  Failed,
  /// The lyrics are switched off.
  Off,
  /// Lyrics without timing: shown as text to read.
  Plain,
  Synced,
}

/// Which of the page's screens applies. Lyrics count only when they were fetched for the track
/// that plays now; until then the page says it is loading, never showing the last track's lines.
pub fn situation(view: &Snapshot) -> Situation {
  let Some(item) = &view.playback.item else {
    return Situation::Nothing;
  };
  if item
    .uri
    .as_deref()
    .is_some_and(|uri| uri.contains(":episode:"))
  {
    return Situation::Episode;
  }
  let lyrics = &view.lyrics;
  let playing = (item.title.clone(), item.artists.join(", "));
  if lyrics.track.as_ref() != Some(&playing) {
    return Situation::Loading;
  }
  match lyrics.state {
    LyricsState::NotStarted | LyricsState::Loading => Situation::Loading,
    LyricsState::NotFound => Situation::NoLyrics,
    LyricsState::Failed => Situation::Failed,
    LyricsState::Off => Situation::Off,
    LyricsState::Found if lyrics.lines.is_empty() => Situation::NoLyrics,
    LyricsState::Found if lyrics.synced => Situation::Synced,
    LyricsState::Found => Situation::Plain,
  }
}

/// How a line looks at `level`: 3 for the current line, 2 and 1 for its neighbours, 0 for the
/// rest. In between, it is in transit. Returns the scale and the opacity. The numbers are the
/// visualizer's ([`stack::emphasis`]), so the zoom of the current line is the same in both.
pub fn level_style(level: f32) -> (f32, f32) {
  stack::emphasis(level)
}

/// The level of line `index` when `active` is the current one (before the first line the
/// "current" line is virtually the one before line 0).
pub fn level_of(index: usize, active: Option<usize>) -> f32 {
  let anchor = active.map_or(-1, |active| active as isize);
  match (index as isize - anchor).abs() {
    0 => 3.0,
    1 => 2.0,
    2 => 1.0,
    _ => 0.0,
  }
}

/// A value on its way from one level to another, eased like the mock's transition.
#[derive(Debug, Clone, Copy)]
struct Tween {
  from: f32,
  to: f32,
  since: f64,
}

impl Tween {
  fn at(level: f32) -> Tween {
    Tween {
      from: level,
      to: level,
      since: 0.0,
    }
  }

  fn value(&self, now: f64) -> f32 {
    let k = ((now - self.since) / FADE_SECONDS).clamp(0.0, 1.0) as f32;
    self.from + (self.to - self.from) * timing::ease(k)
  }

  fn aim(&mut self, to: f32, now: f64) {
    if (to - self.to).abs() > f32::EPSILON {
      *self = Tween {
        from: self.value(now),
        to,
        since: now,
      };
    }
  }

  fn running(&self, now: f64) -> bool {
    now - self.since < FADE_SECONDS && (self.to - self.from).abs() > f32::EPSILON
  }
}

/// A scroll glide to a line.
#[derive(Debug, Clone, Copy)]
struct Glide {
  from: f32,
  to: f32,
  since: f64,
}

/// The lines set for one track at one width.
struct Built {
  /// The view the lines came from (kept so its address names it).
  lyrics: Arc<LyricsView>,
  column: f32,
  float: f32,
  ppp: f32,
  layout: Layout,
}

pub struct State {
  /// The view follows the playing line.
  follow: bool,
  /// The song the page last showed: another one is followed again, from its start.
  song: Option<String>,
  /// The page shows timed lyrics: only those are followed.
  synced: bool,
  scroll: f32,
  glide: Option<Glide>,
  /// The line that was current last frame (outer `None`: not seen yet).
  last_active: Option<Option<usize>>,
  /// Put the view where the following wants it without a glide (the page opened, new lines).
  snap: bool,
  /// Following was just resumed: glide back to the line.
  resumed: bool,
  built: Option<Built>,
  levels: Vec<Tween>,
  backdrop: Backdrop,
  /// The target of a click on a line, shown until the engine's position gets there.
  seek: Seek,
}

impl Default for State {
  fn default() -> Self {
    State {
      follow: true,
      song: None,
      synced: false,
      scroll: 0.0,
      glide: None,
      last_active: None,
      snap: true,
      resumed: false,
      built: None,
      levels: Vec::new(),
      backdrop: Backdrop::default(),
      seek: Seek::default(),
    }
  }
}

impl State {
  /// The page opens: it follows the line and is at it at once (the mock's `go('lyrics')`).
  pub fn enter(&mut self) {
    self.follow = true;
    self.snap = true;
    self.glide = None;
    self.resumed = false;
    self.levels.clear();
    self.last_active = None;
    self.backdrop.enter();
  }

  /// Whether following is paused by the user's scrolling. Never on a page that follows nothing.
  pub fn is_paused(&self) -> bool {
    self.synced && !self.follow
  }

  /// The song that plays, each frame. A new one starts at its top and is followed, whatever the
  /// user did to the one before.
  fn song_plays(&mut self, song: Option<&str>) {
    if self.song.as_deref() != song {
      self.song = song.map(str::to_owned);
      self.follow = true;
      self.snap = true;
      self.glide = None;
      self.scroll = 0.0;
    }
  }

  /// Resume following: the view glides back to the current line.
  pub fn resume(&mut self) {
    self.follow = true;
    self.resumed = true;
  }

  /// The user scrolled by `delta` points (positive moves the content down): following pauses
  /// and the glide stops where it is.
  pub fn scrolled(&mut self, delta: f32, max_scroll: f32) {
    if delta == 0.0 {
      return;
    }
    self.glide = None;
    self.follow = false;
    self.scroll = (self.scroll - delta).clamp(0.0, max_scroll);
  }

  /// A page key: the view goes to `target` (a glide when the lines are synced) and following
  /// pauses, exactly as after a turn of the wheel.
  pub fn page_to(&mut self, target: f32, max_scroll: f32, time: f64, glide: bool) {
    let target = target.clamp(0.0, max_scroll);
    if (target - self.scroll).abs() < 0.5 {
      return;
    }
    self.follow = false;
    self.resumed = false;
    if glide {
      self.glide = Some(Glide {
        from: self.scroll,
        to: target,
        since: time,
      });
    } else {
      self.glide = None;
      self.scroll = target;
    }
  }

  /// A click on a line: seek to it (the command), keep what was asked on screen until the
  /// engine catches up, and follow again.
  fn clicked(
    &mut self,
    line: &crate::egui_ui::model::LyricLine,
    offset_ms: i64,
    head: Head,
    at: Instant,
  ) -> Command {
    let target = timing::seek_target(line, offset_ms);
    self.seek.hold(u64::from(target), head, at);
    self.resume();
    Command::act(Action::SeekTo(target))
  }

  /// Whether something on the page is still moving (it must repaint every frame).
  fn animating(&self, time: f64) -> bool {
    self.glide.is_some()
      || self.backdrop.fading()
      || self.levels.iter().any(|tween| tween.running(time))
  }

  /// One frame of the follow logic: where the view should be and whether it glides there.
  /// `target` is where the current line is centred.
  fn follow_step(&mut self, active: Option<usize>, target: f32, max_scroll: f32, time: f64) {
    if self.follow {
      let changed = self.last_active != Some(active);
      if self.snap {
        self.scroll = target;
        self.glide = None;
      } else if self.resumed || changed {
        self.glide = Some(Glide {
          from: self.scroll,
          to: target,
          since: time,
        });
      } else if self.glide.is_none() && (self.scroll - target).abs() > 0.5 {
        // The window changed size: the line stays centred.
        self.scroll = target;
      }
    }
    self.snap = false;
    self.resumed = false;
    self.last_active = Some(active);
    if let Some(glide) = self.glide {
      let k = ((time - glide.since) / SCROLL_SECONDS).clamp(0.0, 1.0) as f32;
      self.scroll = glide.from + (glide.to - glide.from) * timing::ease_in_out_cubic(k);
      if k >= 1.0 {
        self.glide = None;
      }
    }
    self.scroll = self.scroll.clamp(0.0, max_scroll);
  }
}

#[allow(clippy::too_many_arguments)]
pub fn show(
  ui: &mut Ui,
  view: &Snapshot,
  state: &mut State,
  covers: &Covers,
  palette: &Palette,
  env: &Env,
  at: Instant,
  commands: &mut Vec<Command>,
) {
  let time = ui.input(|input| input.time);
  let (area, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
  match env.track {
    Some(track) => {
      let cover = view
        .playback
        .item
        .as_ref()
        .and_then(|item| item.image_url.as_deref());
      state.backdrop.paint(
        ui,
        area,
        covers,
        cover,
        &track,
        time,
        backdrop::Look::LYRICS,
      );
    }
    None => state.backdrop.clear(),
  }
  let situation = situation(view);
  let item = view.playback.item.as_ref();
  state.song_plays(item.map(|item| item.uri.as_deref().unwrap_or(&item.title)));
  state.synced = situation == Situation::Synced;
  match situation {
    Situation::Synced | Situation::Plain => lines(
      ui,
      area,
      view,
      state,
      palette,
      env,
      at,
      time,
      situation == Situation::Synced,
      commands,
    ),
    other => message(ui, area, palette, other, commands),
  }
  if state.animating(time) {
    ui.ctx().request_repaint();
  } else if view.is_playing() && (env.track.is_some() || matches!(situation, Situation::Synced)) {
    ui.ctx().request_repaint_after(FRAME);
  }
}

/// The title and the line under it, in the middle of the page.
fn message(
  ui: &mut Ui,
  area: Rect,
  palette: &Palette,
  situation: Situation,
  commands: &mut Vec<Command>,
) {
  let (title, sub) = match situation {
    Situation::Nothing => (
      "Nothing is playing",
      "Play a track and its lyrics show up here.",
    ),
    Situation::Episode => (
      "No lyrics for podcasts",
      "Lyrics are for songs; this is an episode.",
    ),
    Situation::Loading => ("Loading lyrics…", "Asking Spotify, then LRCLIB."),
    Situation::Failed => (
      "The lyrics could not be loaded",
      "Spotify or LRCLIB did not answer.",
    ),
    Situation::Off => (
      "Lyrics are switched off",
      "The setting behavior.enable_lyrics in config.yml turns them on.",
    ),
    _ => (
      "No lyrics for this track",
      "Spotify has none yet, and LRCLIB has no match.",
    ),
  };
  let inset = inset_of(ui);
  let mut child = ui.new_child(UiBuilder::new().max_rect(area.shrink2(vec2(inset, 0.0))));
  child.vertical_centered(|ui| {
    ui.add_space((area.height() / 2.0 - 40.0).max(0.0));
    ui.spacing_mut().item_spacing.y = 0.0;
    ui.label(
      RichText::new(title)
        .font(style::serif(2.2 * 14.0))
        .color(palette.text),
    );
    ui.add_space(4.0);
    ui.label(
      RichText::new(sub)
        .font(style::regular(14.0))
        .color(palette.text_2),
    );
    if situation == Situation::Failed {
      ui.add_space(12.0);
      if super::artist::link(ui, palette, "Try again") {
        commands.push(Command::Call(Call::RetryLyrics));
      }
    }
  });
}

/// `--S: clamp(40px, 6cqw, 80px)`: the side room of the page, from the window's width.
fn inset_of(ui: &Ui) -> f32 {
  side_room(ui.ctx().content_rect().width())
}

fn side_room(window_width: f32) -> f32 {
  (0.06 * window_width).clamp(40.0, 80.0)
}

/// Where the lyrics column sits in a page `area_width` wide starting at `area_left`: its left
/// edge and its width. The column is at most 760 wide and centred, so the room on the left and
/// on the right of it are the same.
fn column_box(area_left: f32, area_width: f32, side: f32) -> (f32, f32) {
  let inner = (area_width - 2.0 * side).max(120.0);
  let column = inner.min(layout::MAX_COLUMN);
  (area_left + side + (inner - column) / 2.0, column)
}

#[allow(clippy::too_many_arguments)]
fn lines(
  ui: &mut Ui,
  area: Rect,
  view: &Snapshot,
  state: &mut State,
  palette: &Palette,
  env: &Env,
  at: Instant,
  time: f64,
  synced: bool,
  commands: &mut Vec<Command>,
) {
  let ctx = ui.ctx().clone();
  let inset = inset_of(ui);
  let inner = (area.width() - 2.0 * inset).max(120.0);
  let (left, column) = column_box(area.left(), area.width(), inset);
  let float = inner
    * if synced {
      layout::FLOAT_PAD
    } else {
      PLAIN_FLOAT
    };
  let ppp = ctx.pixels_per_point();
  let fresh = state.built.as_ref().is_none_or(|built| {
    !Arc::ptr_eq(&built.lyrics, &view.lyrics)
      || built.column != column
      || built.float != float
      || built.ppp != ppp
  });
  if fresh {
    let layout = Layout::build(ui.painter(), &view.lyrics.lines, column, float);
    state.built = Some(Built {
      lyrics: Arc::clone(&view.lyrics),
      column,
      float,
      ppp,
      layout,
    });
    // A new set of lines or a new width: the view lands on the line without a glide.
    state.snap = true;
    state.levels.clear();
  }
  // Taken out while the frame runs, so the state can be changed beside it.
  let Some(built) = state.built.take() else {
    return;
  };
  let lyrics = &view.lyrics;
  let duration = view
    .playback
    .item
    .as_ref()
    .map_or(0, |item| u64::from(item.duration_ms));
  let head = Head::of(view, at);
  let position = state.seek.shown(head, at);
  let lyric_time = timing::lyric_time(position, env.offset_ms);
  let active = if synced {
    timing::active_line(&lyrics.lines, lyric_time)
  } else {
    None
  };
  let layout = &built.layout;
  let view_height = area.height();
  let max_scroll = layout.max_scroll(view_height);

  // Scrolling by hand: the wheel over the page, a drag on it.
  let background = ui.interact(area, Id::unique("lyrics-scroll"), Sense::drag());
  let mut by = background.drag_delta().y;
  if ui.rect_contains_pointer(area) {
    by += ui.input(|input| input.smooth_scroll_delta.y);
  }
  state.scrolled(by, max_scroll);
  // PageUp, PageDown, Home and End (about nine tenths of the view a page).
  if let Some(mv) = crate::egui_ui::pagescroll::take_move_for(&ctx, area) {
    let target =
      crate::egui_ui::pagescroll::key_target(mv, state.scroll, max_scroll, view_height, None);
    state.page_to(target, max_scroll, time, synced);
    ctx.request_repaint();
  }
  if synced {
    let target = layout.centred(active.unwrap_or(0), view_height);
    state.follow_step(active, target, max_scroll, time);
  } else {
    state.scroll = state.scroll.clamp(0.0, max_scroll);
  }
  // Each line's level eases toward where it should be.
  if synced {
    if state.levels.len() != lyrics.lines.len() {
      state.levels = (0..lyrics.lines.len())
        .map(|k| Tween::at(level_of(k, active)))
        .collect();
    }
    for (k, tween) in state.levels.iter_mut().enumerate() {
      tween.aim(level_of(k, active), time);
    }
  }

  let painter = ui.painter().with_clip_rect(area.intersect(ui.clip_rect()));
  if !synced {
    painter.text(
      pos2(
        left + column / 2.0,
        area.top() + layout.float / 2.0 - state.scroll,
      ),
      Align2::CENTER_CENTER,
      "Plain lyrics: they are not timed",
      style::regular(12.0),
      palette.text_3,
    );
  }
  let mut asked = None;
  for k in layout.visible(state.scroll, view_height) {
    let line = &layout.lines[k];
    let (scale, mut opacity) = if synced {
      level_style(state.levels[k].value(time))
    } else {
      (PLAIN_SCALE, PLAIN_OPACITY)
    };
    let top = area.top() + layout.tops[k] - state.scroll;
    // Centred like the visualizer's stack, and zoomed about the line's middle.
    let origin = pos2(left + column / 2.0, top + line.height / 2.0);
    let hit = Rect::from_center_size(origin, vec2(column * scale, line.height * scale));
    if synced {
      // Only the part of the line inside the page takes the pointer: a line scrolled up under
      // the top strip must not be clicked (or lit) through the strip's buttons.
      let id = Id::unique(("lyrics-line", k));
      let response = clipped_hit(hit, area).map(|hit| ui.interact(hit, id, Sense::click()));
      let hovered = response.as_ref().is_some_and(|response| response.hovered());
      let hover = ctx.animate_bool_with_time(id.with("hover"), hovered, FADE_SECONDS as f32);
      opacity += (HOVER_OPACITY - opacity) * timing::ease(hover);
      if response.as_ref().is_some_and(|response| response.clicked()) {
        asked = Some(k);
      }
      if hovered {
        ctx.set_cursor_icon(eframe::egui::CursorIcon::PointingHand);
      }
    }
    let sweep = (active == Some(k)).then(|| timing::line_progress(lyrics, k, lyric_time, duration));
    let total: f32 = line.rows.iter().map(|row| row.width).sum::<f32>().max(1.0);
    let mut before = 0.0;
    for (r, row) in line.rows.iter().enumerate() {
      let pos = pos2(
        origin.x - row.width / 2.0,
        top + layout::row_top(r) + (layout::row_height() - row.galley.size().y) / 2.0,
      );
      let mut shape = TextShape::new(pos, Arc::clone(&row.galley), Color32::WHITE);
      match sweep {
        Some((p, by_words)) => {
          let own = ((p * total - before) / row.width.max(1.0)).clamp(0.0, 1.0);
          sweep_colours(
            &mut shape,
            own,
            row.width,
            opacity,
            sweep_font(layout::FONT, by_words),
          );
        }
        None => shape.opacity_factor = opacity,
      }
      before += row.width;
      shape.transform(TSTransform::new(origin.to_vec2() * (1.0 - scale), scale));
      painter.add(shape);
    }
  }
  state.built = Some(built);
  if synced {
    if let Some(k) = asked {
      commands.push(state.clicked(&lyrics.lines[k], env.offset_ms, head, at));
    }
    let by_words = lyrics.words.iter().any(|line| !line.is_empty());
    corner_button(ui, area, inset, palette, state, (env, by_words), commands);
  }
  if let Some(wait) = state.seek.expires_in(at) {
    ctx.request_repaint_after(wait + Duration::from_millis(5));
  }
}

/// The part of a line's hit box that lies inside the page `area`, none when nothing does.
fn clipped_hit(hit: Rect, area: Rect) -> Option<Rect> {
  let inside = hit.intersect(area);
  (inside.width() > 0.0 && inside.height() > 0.0).then_some(inside)
}

/// The size the sweep's feather is taken from: a word-timed line's edge is sharper (a third of
/// the line sweep's feather), so the words read as filled one by one.
pub fn sweep_font(font: f32, by_words: bool) -> f32 {
  if by_words {
    font * 0.3 / layout::FEATHER
  } else {
    font
  }
}

/// The soft sweep over a row: left of the edge the text is full white, right of it 58%, with a
/// feathered edge `.95em` either side (the mock's gradient on `.rw`). `row_progress` (0 to 1)
/// is how far the sweep has got across this row, which is set in `font` points.
pub fn sweep_colours(
  shape: &mut TextShape,
  row_progress: f32,
  row_width: f32,
  opacity: f32,
  font: f32,
) {
  let feather = font * layout::FEATHER;
  let edge = -feather + row_progress * (row_width + 2.0 * feather);
  let galley = Arc::make_mut(&mut shape.galley);
  for placed in &mut galley.rows {
    let row = Arc::make_mut(&mut placed.row);
    let glyphs = row.visuals.glyph_vertex_range.clone();
    for vertex in &mut row.visuals.mesh.vertices[glyphs] {
      let x = vertex.pos.x + placed.pos.x;
      let t = ((x - (edge - feather)) / (2.0 * feather)).clamp(0.0, 1.0);
      vertex.color = Color32::WHITE.gamma_multiply(opacity * (1.0 - 0.42 * t));
    }
  }
}

/// The sync button in the page's bottom right: `right: max(4px, S - 44px); bottom: 12px`.
fn corner_button(
  ui: &mut Ui,
  area: Rect,
  inset: f32,
  palette: &Palette,
  state: &mut State,
  (env, by_words): (&Env, bool),
  commands: &mut Vec<Command>,
) {
  let props = sync::Props {
    follow: state.follow,
    offset_ms: env.offset_ms,
    by_words,
  };
  let mut corner = ui.new_child(
    UiBuilder::new()
      .max_rect(area)
      .layout(UiLayout::bottom_up(Align::Max)),
  );
  let asks = Frame::new()
    .inner_margin(Margin {
      left: 0,
      right: (inset - 44.0).max(4.0) as i8,
      top: 0,
      bottom: 12,
    })
    .show(&mut corner, |ui| sync::show(ui, palette, &props))
    .inner;
  for ask in asks {
    match ask {
      sync::Ask::Follow(true) => state.resume(),
      sync::Ask::Follow(false) => state.follow = false,
      sync::Ask::Offset(ms) => commands.push(Command::LyricsOffset(ms)),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::egui_ui::model::{LyricLine, NowPlaying, PlaybackView};
  use eframe::egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput};

  fn playing(title: &str, artist: &str) -> Snapshot {
    let mut view = Snapshot::default();
    view.playback = Arc::new(PlaybackView {
      item: Some(NowPlaying {
        title: title.into(),
        artists: vec![artist.into()],
        duration_ms: 60_000,
        uri: Some("spotify:track:abc".into()),
        is_playing: false,
        ..NowPlaying::default()
      }),
      ..PlaybackView::default()
    });
    view
  }

  /// The page's state while it shows timed lyrics.
  fn timed() -> State {
    State {
      synced: true,
      ..State::default()
    }
  }

  fn lyrics_for(title: &str, artist: &str, synced: bool) -> Arc<LyricsView> {
    Arc::new(LyricsView {
      track: Some((title.into(), artist.into())),
      state: LyricsState::Found,
      synced,
      lines: [(1000, "one"), (5000, "two"), (9000, "three")]
        .into_iter()
        .map(|(at_ms, text)| LyricLine {
          at_ms,
          text: text.into(),
        })
        .collect(),
      words: Vec::new(),
    })
  }

  #[test]
  fn the_column_leaves_the_same_room_on_the_left_as_on_the_right() {
    for window in [600.0, 900.0, 1000.0, 1200.0, 1600.0, 2400.0] {
      let (area_left, area_width) = (280.0, window - 280.0);
      let (left, width) = column_box(area_left, area_width, side_room(window));
      let right = area_left + area_width - (left + width);
      assert!(
        ((left - area_left) - right).abs() < 1e-3,
        "{window}: {left} {right}"
      );
      assert!(width <= layout::MAX_COLUMN);
    }
    // At 1200 the mock's text starts 80 points from the page edge, 8 of them the centring.
    assert_eq!(column_box(280.0, 920.0, side_room(1200.0)).0, 360.0);
  }

  #[test]
  fn a_line_scrolled_under_the_top_strip_has_no_hit_box_and_a_cut_one_keeps_its_inside() {
    let area = Rect::from_min_size(pos2(280.0, 90.0), vec2(600.0, 400.0));
    let above = Rect::from_min_size(pos2(300.0, 20.0), vec2(500.0, 40.0));
    assert_eq!(clipped_hit(above, area), None);
    let cut = Rect::from_min_size(pos2(300.0, 70.0), vec2(500.0, 40.0));
    assert_eq!(clipped_hit(cut, area).map(|r| r.top()), Some(90.0));
    let inside = Rect::from_min_size(pos2(300.0, 200.0), vec2(500.0, 40.0));
    assert_eq!(clipped_hit(inside, area), Some(inside));
  }

  #[test]
  fn the_lyrics_of_another_track_are_not_shown_under_the_playing_one() {
    let mut view = playing("New song", "Band");
    view.lyrics = lyrics_for("Old song", "Band", true);
    assert_eq!(situation(&view), Situation::Loading);
    view.lyrics = lyrics_for("New song", "Band", true);
    assert_eq!(situation(&view), Situation::Synced);
    view.lyrics = lyrics_for("New song", "Other band", true);
    assert_eq!(situation(&view), Situation::Loading);
  }

  #[test]
  fn each_state_of_the_fetch_and_the_player_has_its_screen() {
    assert_eq!(situation(&Snapshot::default()), Situation::Nothing);
    let mut view = playing("Song", "Band");
    assert_eq!(situation(&view), Situation::Loading, "nothing fetched yet");
    let mut lyrics = (*lyrics_for("Song", "Band", true)).clone();
    lyrics.state = LyricsState::Loading;
    view.lyrics = Arc::new(lyrics.clone());
    assert_eq!(situation(&view), Situation::Loading);
    lyrics.state = LyricsState::NotFound;
    view.lyrics = Arc::new(lyrics.clone());
    assert_eq!(situation(&view), Situation::NoLyrics);
    lyrics.state = LyricsState::Found;
    lyrics.lines.clear();
    view.lyrics = Arc::new(lyrics);
    assert_eq!(situation(&view), Situation::NoLyrics, "found but empty");
    view.lyrics = lyrics_for("Song", "Band", false);
    assert_eq!(situation(&view), Situation::Plain);
    // An episode has none, whatever the engine holds.
    if let Some(item) = Arc::make_mut(&mut view.playback).item.as_mut() {
      item.uri = Some("spotify:episode:xyz".into());
    }
    assert_eq!(situation(&view), Situation::Episode);
  }

  #[test]
  fn a_failed_lookup_and_switched_off_lyrics_are_not_called_none() {
    let mut view = playing("Song", "Band");
    for (state, screen) in [
      (LyricsState::Failed, Situation::Failed),
      (LyricsState::Off, Situation::Off),
    ] {
      view.lyrics = Arc::new(LyricsView {
        track: Some(("Song".into(), "Band".into())),
        state,
        ..LyricsView::default()
      });
      assert_eq!(situation(&view), screen);
    }
  }

  #[test]
  fn the_next_song_is_followed_again_after_a_scroll_by_hand() {
    let mut state = timed();
    state.song_plays(Some("a"));
    state.follow_step(Some(3), 300.0, 900.0, 1.0);
    state.scrolled(40.0, 900.0);
    state.song_plays(Some("a"));
    assert!(
      state.is_paused(),
      "the same song stays where the hand left it"
    );
    state.song_plays(Some("b"));
    assert!(!state.is_paused());
    state.follow_step(Some(0), 80.0, 900.0, 2.0);
    assert_eq!(state.scroll, 80.0);
    // Plain lyrics follow nothing, so Escape has nothing to resume there.
    state.scrolled(40.0, 900.0);
    state.synced = false;
    assert!(!state.is_paused());
  }

  #[test]
  fn lines_fade_and_shrink_with_their_distance_from_the_current_one() {
    assert_eq!(level_style(3.0), (1.0, 1.0));
    // The neighbours are the visualizer stack's: 0.72 at half brightness.
    assert_eq!(
      level_style(2.0),
      (stack::NEAR_SCALE, stack::NEAR_OPACITY),
      "the same zoom as the visualizer"
    );
    let far = level_style(0.0);
    assert!((far.0 - stack::NEAR_SCALE * stack::FAR_SCALE).abs() < 1e-6);
    assert!(far.1 > 0.0 && far.1 < level_style(1.0).1 && level_style(1.0).1 < stack::NEAR_OPACITY);
    let (scale, opacity) = level_style(2.5);
    assert!(scale > stack::NEAR_SCALE && scale < 1.0 && opacity > 0.5 && opacity < 1.0);
    assert_eq!(level_of(4, Some(4)), 3.0);
    assert_eq!(level_of(3, Some(4)), 2.0);
    assert_eq!(level_of(6, Some(4)), 1.0);
    assert_eq!(level_of(9, Some(4)), 0.0);
    // Before the first line the first two lines are the near ones.
    assert_eq!(level_of(0, None), 2.0);
    assert_eq!(level_of(1, None), 1.0);
  }

  #[test]
  fn a_line_changes_its_look_over_the_stacks_glide_time_eased() {
    let mut tween = Tween::at(0.0);
    tween.aim(3.0, 10.0);
    assert!(tween.value(10.0).abs() < 1e-3);
    let mid = tween.value(10.4);
    assert!(mid > 0.5 && mid < 2.5, "{mid}");
    assert!((tween.value(10.0 + stack::GLIDE_SECONDS) - 3.0).abs() < 1e-3);
    assert!(tween.running(10.5) && !tween.running(11.0));
    // A new aim mid-way starts from where it is.
    tween.aim(0.0, 10.4);
    assert!((tween.value(10.4) - mid).abs() < 1e-4);
  }

  #[test]
  fn a_page_key_moves_the_view_nine_tenths_of_a_page_and_pauses_following_like_the_wheel() {
    use crate::egui_ui::pagescroll::{key_target, Move};
    let mut state = timed();
    state.follow_step(Some(3), 300.0, 2000.0, 1.0);
    assert_eq!(state.scroll, 300.0);
    let target = key_target(Move::PageDown, state.scroll, 2000.0, 500.0, None);
    assert_eq!(target, 750.0);
    state.page_to(target, 2000.0, 2.0, true);
    assert!(state.is_paused(), "following pauses");
    state.follow_step(Some(4), 360.0, 2000.0, 2.0 + SCROLL_SECONDS + 0.1);
    assert_eq!(
      state.scroll, 750.0,
      "it got there, and the line changing did not pull it back"
    );
    // Home and End are the ends; a view already there does nothing; an unsynced page jumps.
    state.page_to(
      key_target(Move::Top, 750.0, 2000.0, 500.0, None),
      2000.0,
      5.0,
      false,
    );
    assert_eq!(state.scroll, 0.0);
    state.page_to(
      key_target(Move::Top, 0.0, 2000.0, 500.0, None),
      2000.0,
      6.0,
      true,
    );
    assert!(state.glide.is_none());
    state.page_to(
      key_target(Move::Bottom, 0.0, 2000.0, 500.0, None),
      2000.0,
      7.0,
      false,
    );
    assert_eq!(state.scroll, 2000.0);
  }

  #[test]
  fn scrolling_by_hand_pauses_following_and_resuming_brings_it_back_to_the_line() {
    let mut state = timed();
    assert!(!state.is_paused());
    // The view follows line 3, centred at 300.
    state.follow_step(Some(3), 300.0, 900.0, 1.0);
    assert_eq!(state.scroll, 300.0);
    // A wheel step up: the content moves down by 40, the view is where the hand left it.
    state.scrolled(40.0, 900.0);
    assert!(state.is_paused());
    assert_eq!(state.scroll, 260.0);
    // The song moves on to line 4 but a paused view does not chase it.
    state.follow_step(Some(4), 360.0, 900.0, 2.0);
    assert_eq!(state.scroll, 260.0);
    assert!(state.glide.is_none());
    // Resuming glides back, eased over 0.8 s, and lands on the line.
    state.resume();
    assert!(!state.is_paused());
    state.follow_step(Some(4), 360.0, 900.0, 3.0);
    assert!(state.glide.is_some());
    state.follow_step(Some(4), 360.0, 900.0, 3.4);
    assert!(
      state.scroll > 260.0 && state.scroll < 360.0,
      "{}",
      state.scroll
    );
    state.follow_step(Some(4), 360.0, 900.0, 3.9);
    assert_eq!(state.scroll, 360.0);
    assert!(state.glide.is_none());
    // Scrolling never leaves the content.
    state.scrolled(-5000.0, 900.0);
    assert_eq!(state.scroll, 900.0);
    state.scrolled(5000.0, 900.0);
    assert_eq!(state.scroll, 0.0);
  }

  #[test]
  fn a_new_current_line_glides_the_view_and_the_opening_page_lands_on_it_at_once() {
    let mut state = State::default();
    state.follow_step(Some(1), 200.0, 900.0, 1.0);
    assert_eq!(
      (state.scroll, state.glide.is_none()),
      (200.0, true),
      "first frame snaps"
    );
    state.follow_step(Some(2), 260.0, 900.0, 2.0);
    assert!(state.glide.is_some());
    assert_eq!(state.scroll, 200.0, "the glide starts where the view is");
    state.follow_step(Some(2), 260.0, 900.0, 2.8);
    assert_eq!(state.scroll, 260.0);
    state.scrolled(100.0, 900.0);
    state.enter();
    assert!(!state.is_paused());
    state.follow_step(Some(2), 260.0, 900.0, 9.0);
    assert_eq!(state.scroll, 260.0);
  }

  #[test]
  fn a_click_on_a_line_seeks_to_its_time_under_the_offset_and_resumes_following() {
    let mut state = timed();
    state.scrolled(10.0, 100.0);
    assert!(state.is_paused());
    let line = LyricLine {
      at_ms: 5000,
      text: "two".into(),
    };
    let at = Instant::now();
    let head = |ms| Head {
      ms,
      playing: true,
      track: Some("a"),
    };
    let command = state.clicked(&line, 500, head(1000), at);
    assert_eq!(command, Command::act(Action::SeekTo(5510)));
    assert!(!state.is_paused());
    // The asked-for position is what the page times by until the engine reaches it, and it never
    // comes back once the engine did.
    assert_eq!(state.seek.shown(head(1000), at), 5510);
    let later = at + Duration::from_millis(1000);
    assert_eq!(state.seek.shown(head(5530), at), 5530);
    assert_eq!(state.seek.shown(head(6530), later), 6530);
  }

  // A real context: lay the page out, click the second line, and read the command that comes out.
  #[test]
  fn clicking_a_drawn_line_asks_for_the_seek_through_a_real_frame() {
    let ctx = Context::default();
    style::install(&ctx);
    let mut view = playing("Song", "Band");
    view.lyrics = lyrics_for("Song", "Band", true);
    let mut state = State::default();
    let env = Env {
      track: None,
      offset_ms: 0,
    };
    let covers = Covers::off();
    let at = Instant::now();
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 600.0));
    let frame = |events: Vec<Event>, state: &mut State| {
      let mut commands = Vec::new();
      let input = RawInput {
        screen_rect: Some(screen),
        events,
        ..Default::default()
      };
      let mut output = ctx.run_ui(input, |ui| {
        show(
          ui,
          &view,
          state,
          &covers,
          &Palette::NEUTRAL,
          &env,
          at,
          &mut commands,
        );
      });
      output.textures_delta.clear();
      commands
    };
    frame(Vec::new(), &mut state);
    frame(Vec::new(), &mut state);
    // Line 0 is current (position 0 is before it, so the first line is virtually next), and the
    // second line sits just under the middle: aim at its drawn box.
    let built = state.built.as_ref().expect("laid out");
    let layout = &built.layout;
    let y = layout.tops[1] - state.scroll + layout.lines[1].height / 2.0;
    let x = 500.0;
    let pos = pos2(x, y);
    frame(vec![Event::PointerMoved(pos)], &mut state);
    frame(
      vec![Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
      }],
      &mut state,
    );
    let commands = frame(
      vec![Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
      }],
      &mut state,
    );
    assert!(
      commands.contains(&Command::act(Action::SeekTo(5010))),
      "{commands:?}"
    );
  }
}
