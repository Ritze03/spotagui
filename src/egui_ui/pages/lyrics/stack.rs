//! The three-line lyric stack (the mock's `makeStack`, `stackApply`, `stackTick`): the previous,
//! the current and the next line around a middle, the neighbours smaller and half as bright, the
//! current one with the same soft sweep as the lyrics page. The visualizer shows it under the
//! bars and over the glow; the fullscreen view takes the same piece. Lines glide between their
//! places in 0.85 s (the mock's transition).
//!
//! `Stack::show` paints into a host rectangle and returns whether it is still moving.
//!
//! This file also holds the lyric typography both lyric views share: the line height, the zoom
//! and fade of the lines around the current one ([`emphasis`]) and the glide time. The Lyrics
//! page takes them from here, so the two cannot drift apart (round 4, N9).

use super::layout::{Measure, Row};
use super::timing;
use crate::egui_ui::model::{LyricsView, Snapshot};
use crate::egui_ui::style;
use eframe::egui::emath::TSTransform;
use eframe::egui::epaint::TextShape;
use eframe::egui::{pos2, vec2, Color32, Rect, Ui};
use std::collections::HashMap;
use std::sync::Arc;

/// The stack's transition on a line's size, opacity and place (`.85s var(--ease)`).
pub const GLIDE_SECONDS: f64 = 0.85;
/// The whole stack comes and goes in this long (`.stackhost` opacity `.6s`).
const HOST_FADE: f32 = 0.6;
/// The most one frame moves the waiting dots: a pause or a hidden window is no jump.
const MAX_DOTS_STEP: f64 = 0.1;
/// `.sl{line-height:1.2}`.
pub const LINE_HEIGHT: f32 = 1.2;
/// The neighbours: `fp = fs * .72`, at half opacity; the gap between lines is `fs * .28`.
pub const NEAR_SCALE: f32 = 0.72;
pub const NEAR_OPACITY: f32 = 0.5;
const GAP: f32 = 0.28;
/// Lines further out go on shrinking a little and (in the stack) stay invisible.
pub const FAR_SCALE: f32 = 0.85;

/// The zoom and the opacity of a line at `level` of a scrolling list of lyrics: 3 for the
/// current line (full size, full brightness), 2 for its neighbours (the stack's `NEAR_SCALE` at
/// `NEAR_OPACITY`), 1 and 0 for the lines further out (`NEAR_SCALE * FAR_SCALE`, the stack's
/// parked size, but still faintly visible because a list shows them). Levels in between are in
/// transit. Returns `(scale, opacity)`.
pub fn emphasis(level: f32) -> (f32, f32) {
  const SCALE: [f32; 4] = [
    NEAR_SCALE * FAR_SCALE,
    NEAR_SCALE * FAR_SCALE,
    NEAR_SCALE,
    1.0,
  ];
  const OPACITY: [f32; 4] = [0.2, 0.32, NEAR_OPACITY, 1.0];
  let level = level.clamp(0.0, 3.0);
  let low = (level.floor() as usize).min(2);
  let t = level - low as f32;
  (
    SCALE[low] + (SCALE[low + 1] - SCALE[low]) * t,
    OPACITY[low] + (OPACITY[low + 1] - OPACITY[low]) * t,
  )
}
/// A line has the host's width times this (`.sl{width:80%}`).
const WIDTH: f32 = 0.8;
/// A gap between lines longer than this shows the dots (the mock's `gap>9`), once the line has
/// had its sweep and a second more.
const LONG_GAP_MS: u64 = 9_000;

/// Which lines the stack shows at a moment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quad {
  /// The line shown large; none in an instrumental gap and before the first line.
  pub cur: Option<usize>,
  pub prev: Option<usize>,
  pub next: Option<usize>,
  /// The three dots breathe in the middle (waiting for the next line).
  pub dots: bool,
  /// How far along the current line the song is, 0 to 1.
  pub progress: f32,
  /// The progress comes from the line's words (so the sweep's edge is sharper).
  pub by_words: bool,
}

/// The mock's `lyState`: the current line from the playhead `time_ms` (offset already taken
/// out), its neighbours, and whether a long pause shows the dots instead.
pub fn quad(lyrics: &LyricsView, time_ms: i64, duration_ms: u64) -> Quad {
  let lines = &lyrics.lines;
  let Some(started) = timing::active_line(lines, time_ms) else {
    return Quad {
      cur: None,
      prev: None,
      next: (!lines.is_empty()).then_some(0),
      dots: true,
      progress: 0.0,
      by_words: false,
    };
  };
  let next = (started + 1 < lines.len()).then_some(started + 1);
  let (progress, by_words) = timing::line_progress(lyrics, started, time_ms, duration_ms);
  let begins = lines[started].at_ms;
  let gap = next.map_or(u64::MAX, |n| lines[n].at_ms.saturating_sub(begins));
  let sweep_ms = timing::sweep_span_ms(lines, started, duration_ms);
  let over = time_ms - i64::try_from(begins + sweep_ms + 1_000).unwrap_or(i64::MAX);
  if gap > LONG_GAP_MS && over > 0 {
    return Quad {
      cur: None,
      prev: Some(started),
      next,
      dots: next.is_some(),
      progress: 1.0,
      by_words: false,
    };
  }
  Quad {
    cur: Some(started),
    prev: started.checked_sub(1),
    next,
    dots: false,
    progress,
    by_words,
  }
}

/// How the lines look at rest: the font size, the opacity and the middle's offset from the
/// host's middle, for the line at `index`. `rows` says how many rows a line has.
fn pose(fs: f32, q: &Quad, index: usize, rows: &dyn Fn(usize) -> usize) -> Pose {
  let h = |size: f32| size * LINE_HEIGHT;
  let (gap, near) = (fs * GAP, fs * NEAR_SCALE);
  let rows_of = |line: Option<usize>| line.map_or(1, rows) as f32;
  let (hc, hp, hn) = (
    rows_of(q.cur) * h(fs),
    rows_of(q.prev) * h(near),
    rows_of(q.next) * h(near),
  );
  let up = -(hc / 2.0 + gap + hp / 2.0);
  let down = hc / 2.0 + gap + hn / 2.0;
  // The line the others are counted from: the current one, else between the neighbours.
  let pivot = match (q.cur, q.prev) {
    (Some(cur), _) => cur as f32,
    (None, Some(prev)) => prev as f32 + 0.5,
    (None, None) => -0.5,
  };
  let step = h(near) + gap;
  if Some(index) == q.cur {
    Pose {
      scale: 1.0,
      opacity: 1.0,
      y: 0.0,
    }
  } else if Some(index) == q.prev {
    Pose {
      scale: NEAR_SCALE,
      opacity: NEAR_OPACITY,
      y: up,
    }
  } else if Some(index) == q.next {
    Pose {
      scale: NEAR_SCALE,
      opacity: NEAR_OPACITY,
      y: down,
    }
  } else if (index as f32) < pivot {
    let from = q.prev.map_or(pivot.ceil(), |p| p as f32);
    Pose {
      scale: NEAR_SCALE * FAR_SCALE,
      opacity: 0.0,
      y: up - (from - index as f32).max(1.0) * step,
    }
  } else {
    let from = q.next.map_or(pivot.floor(), |n| n as f32);
    Pose {
      scale: NEAR_SCALE * FAR_SCALE,
      opacity: 0.0,
      y: down + (index as f32 - from).max(1.0) * step,
    }
  }
}

/// A line's size (as a share of the stack's font size), opacity and place.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Pose {
  scale: f32,
  opacity: f32,
  y: f32,
}

impl Pose {
  fn mix(self, to: Pose, k: f32) -> Pose {
    let at = |a: f32, b: f32| a + (b - a) * k;
    Pose {
      scale: at(self.scale, to.scale),
      opacity: at(self.opacity, to.opacity),
      y: at(self.y, to.y),
    }
  }
}

/// One line on its way between two poses.
struct Node {
  from: Pose,
  to: Pose,
  since: f64,
}

impl Node {
  fn value(&self, time: f64) -> Pose {
    let k = ((time - self.since) / GLIDE_SECONDS).clamp(0.0, 1.0) as f32;
    self.from.mix(self.to, timing::ease(k))
  }

  fn running(&self, time: f64) -> bool {
    time - self.since < GLIDE_SECONDS && self.from != self.to
  }
}

/// The font size the stack's lines have: `clamp(min(H * .062, hh / 4.2, w * .07), 16, 56)` for a
/// page `page_height` tall and a host `host` of it.
pub fn font_size(page_height: f32, host: Rect) -> f32 {
  (page_height * 0.062)
    .min(host.height() / 4.2)
    .min(host.width() * 0.07)
    .clamp(16.0, 56.0)
}

/// The lines set for one track at one size, built when a line is first needed.
struct Built {
  lines: Arc<crate::egui_ui::model::LyricsView>,
  fs: f32,
  width: f32,
  ppp: f32,
  rows: HashMap<usize, Arc<Vec<Row>>>,
}

#[derive(Default)]
pub struct Stack {
  built: Option<Built>,
  nodes: HashMap<usize, Node>,
  last_quad: Option<Quad>,
  /// The stack is wanted and the lyrics are synced (it fades with this).
  shown: bool,
  /// The clock the waiting dots breathe on: it stands while the music is paused.
  dots_clock: f64,
  last_time: Option<f64>,
}

impl Stack {
  /// Forgets where the lines were: the next frame takes its poses at once (the page was left and
  /// is shown again).
  pub fn reset(&mut self) {
    self.nodes.clear();
    self.last_quad = None;
  }

  /// The stack is wanted and its lyrics are synced.
  pub fn is_on(&self) -> bool {
    self.shown
  }

  /// Paints the stack in `host`. `time` is the frame's clock in seconds, `position_ms` the
  /// playhead and `offset_ms` the user's lyric nudge. Shows nothing unless the playing track's
  /// lyrics are synced. Lines centre on `host` but may run past it: only `clip` cuts them (the
  /// mock's stack has no `overflow:hidden`). Returns true while something moves.
  #[allow(clippy::too_many_arguments)]
  pub fn show(
    &mut self,
    ui: &Ui,
    host: Rect,
    fs: f32,
    view: &Snapshot,
    wanted: bool,
    position_ms: u64,
    offset_ms: i64,
    time: f64,
    clip: Rect,
  ) -> bool {
    let synced = super::situation(view) == super::Situation::Synced;
    let on = wanted && synced;
    let fade =
      ui.ctx()
        .animate_bool_with_time(ui.scope_id().with("lyric-stack-host"), on, HOST_FADE);
    if on != self.shown {
      self.shown = on;
    }
    if fade <= 0.0 || host.width() < 80.0 || host.height() < 60.0 {
      return fade > 0.0 && fade < 1.0;
    }
    let ppp = ui.ctx().pixels_per_point();
    let width = host.width() * WIDTH;
    let fresh = self.built.as_ref().is_none_or(|b| {
      !Arc::ptr_eq(&b.lines, &view.lyrics) || b.fs != fs || b.width != width || b.ppp != ppp
    });
    if fresh {
      self.built = Some(Built {
        lines: Arc::clone(&view.lyrics),
        fs,
        width,
        ppp,
        rows: HashMap::new(),
      });
      // New lines or a new size: the poses are taken at once, no glide from the old ones.
      self.nodes.clear();
      self.last_quad = None;
    }
    let Some(built) = self.built.as_mut() else {
      return false;
    };
    let lines = &view.lyrics.lines;
    let duration = view
      .playback
      .item
      .as_ref()
      .map_or(0, |item| u64::from(item.duration_ms));
    let q = quad(
      &view.lyrics,
      timing::lyric_time(position_ms, offset_ms),
      duration,
    );
    let painter = ui.painter().with_clip_rect(clip.intersect(ui.clip_rect()));
    let measure = Measure::new(&painter, style::serif(fs));
    // Everything the stack could draw this frame: the three lines and the ones still gliding.
    let mut wanted_lines: Vec<usize> = [q.prev, q.cur, q.next].into_iter().flatten().collect();
    wanted_lines.extend(self.nodes.keys().copied());
    wanted_lines.sort_unstable();
    wanted_lines.dedup();
    for &index in &wanted_lines {
      built.rows.entry(index).or_insert_with(|| {
        let text = lines.get(index).map_or("", |line| line.text.as_str());
        Arc::new(measure.rows(text, width))
      });
    }
    let rows = |index: usize| built.rows.get(&index).map_or(1, |rows| rows.len());
    let first = self.last_quad.is_none();
    // The poses move when the lines around the middle change, not with the sweep's progress.
    let places_changed = self.last_quad.is_none_or(|last| {
      (last.cur, last.prev, last.next, last.dots) != (q.cur, q.prev, q.next, q.dots)
    });
    for &index in &wanted_lines {
      let to = pose(fs, &q, index, &rows);
      match self.nodes.get_mut(&index) {
        Some(node) => {
          if places_changed && node.to != to {
            *node = Node {
              from: node.value(time),
              to,
              since: time,
            };
          }
        }
        None => {
          // A line that comes into view glides in from just outside it (the mock's lines are
          // all there, parked beyond the neighbours); the very first frame has them in place.
          let outside = Pose {
            scale: to.scale * FAR_SCALE,
            opacity: 0.0,
            y: to.y
              + if Some(index) > q.cur.or(q.prev) {
                1.0
              } else {
                -1.0
              } * fs,
          };
          self.nodes.insert(
            index,
            Node {
              from: if first { to } else { outside },
              to,
              since: time,
            },
          );
        }
      }
    }
    self.last_quad = Some(q);
    let mut moving = fade < 1.0;
    let centre = host.center();
    for (&index, node) in &self.nodes {
      let Some(row_set) = built.rows.get(&index) else {
        continue;
      };
      let at = node.value(time);
      moving |= node.running(time);
      let opacity = at.opacity * fade;
      if opacity <= 0.003 {
        continue;
      }
      paint_line(
        &painter,
        row_set,
        centre,
        fs,
        at,
        opacity,
        (q.cur == Some(index)).then_some((q.progress, q.by_words)),
      );
    }
    self
      .nodes
      .retain(|_, node| node.running(time) || node.to.opacity > 0.0);
    // The dots of a wait, breathing in the middle.
    let dots = ui.ctx().animate_bool_with_time(
      ui.scope_id().with("lyric-stack-dots"),
      q.dots,
      GLIDE_SECONDS as f32,
    );
    let playing = view.is_playing();
    if let Some(last) = self.last_time.replace(time).filter(|_| playing) {
      self.dots_clock += (time - last).clamp(0.0, MAX_DOTS_STEP);
    }
    if dots > 0.0 {
      for k in 0..3 {
        let phase = (self.dots_clock - 0.4 * k as f64) / 3.2;
        let breath = 0.18 + 0.52 * (0.5 - 0.5 * (phase * std::f64::consts::TAU).cos()) as f32;
        painter.circle_filled(
          centre + vec2((k as f32 - 1.0) * 21.0, 0.0),
          4.5,
          Color32::WHITE.gamma_multiply(breath * dots * fade),
        );
      }
      // Paused means still: the dots hold, and only a fade that is under way finishes.
      moving |= playing || dots < 1.0;
    }
    moving
  }
}

/// One line at a pose: its rows centred on the host's middle, scaled about the line's middle.
fn paint_line(
  painter: &eframe::egui::Painter,
  rows: &[Row],
  centre: eframe::egui::Pos2,
  fs: f32,
  at: Pose,
  opacity: f32,
  sweep: Option<(f32, bool)>,
) {
  let row_height = fs * LINE_HEIGHT;
  let height = rows.len() as f32 * row_height;
  let middle = pos2(centre.x, centre.y + at.y);
  let total: f32 = rows.iter().map(|row| row.width).sum::<f32>().max(1.0);
  let mut before = 0.0;
  for (k, row) in rows.iter().enumerate() {
    let top =
      middle.y - height / 2.0 + k as f32 * row_height + (row_height - row.galley.size().y) / 2.0;
    let pos = pos2(middle.x - row.width / 2.0, top);
    let mut shape = TextShape::new(pos, Arc::clone(&row.galley), Color32::WHITE);
    match sweep {
      Some((p, by_words)) => {
        let own = ((p * total - before) / row.width.max(1.0)).clamp(0.0, 1.0);
        super::sweep_colours(
          &mut shape,
          own,
          row.width,
          opacity,
          super::sweep_font(fs, by_words),
        );
      }
      None => shape.opacity_factor = opacity,
    }
    before += row.width;
    shape.transform(TSTransform::new(
      middle.to_vec2() * (1.0 - at.scale),
      at.scale,
    ));
    painter.add(shape);
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::egui_ui::model::LyricLine;

  fn lines(times: &[u64]) -> LyricsView {
    LyricsView {
      lines: times
        .iter()
        .map(|at_ms| LyricLine {
          at_ms: *at_ms,
          text: format!("line {at_ms}"),
        })
        .collect(),
      ..LyricsView::default()
    }
  }

  fn one_row(_: usize) -> usize {
    1
  }

  #[test]
  fn before_the_first_line_the_stack_waits_with_the_dots_and_the_first_line_next() {
    let q = quad(&lines(&[2000, 6000]), 500, 60_000);
    assert_eq!(
      q,
      Quad {
        cur: None,
        prev: None,
        next: Some(0),
        dots: true,
        progress: 0.0,
        by_words: false
      }
    );
  }

  #[test]
  fn in_a_song_the_current_line_has_its_neighbours_and_a_progress() {
    let l = lines(&[1000, 5000, 9000]);
    let q = quad(&l, 3000, 60_000);
    assert_eq!(
      (q.cur, q.prev, q.next, q.dots),
      (Some(0), None, Some(1), false)
    );
    assert!((q.progress - 0.5).abs() < 1e-3);
    let q = quad(&l, 5500, 60_000);
    assert_eq!((q.cur, q.prev, q.next), (Some(1), Some(0), Some(2)));
    // The last line has no next one.
    let q = quad(&l, 10_000, 60_000);
    assert_eq!((q.cur, q.next), (Some(2), None));
  }

  #[test]
  fn a_long_pause_between_lines_shows_the_dots_after_the_sweep_and_a_second() {
    let l = lines(&[1000, 20_000]);
    // 8 s of sweep and 1 s more after the line began at 1 s.
    assert_eq!(quad(&l, 9_500, 60_000).cur, Some(0));
    let q = quad(&l, 10_500, 60_000);
    assert_eq!(
      (q.cur, q.prev, q.next, q.dots, q.progress),
      (None, Some(0), Some(1), true, 1.0)
    );
    // Short gaps never do.
    assert_eq!(quad(&lines(&[1000, 8000]), 9_000, 60_000).cur, Some(1));
  }

  #[test]
  fn the_middle_line_is_full_size_and_the_neighbours_smaller_dimmer_and_either_side() {
    let q = quad(&lines(&[1000, 5000, 9000]), 6000, 60_000);
    let (cur, prev, next) = (
      pose(40.0, &q, 1, &one_row),
      pose(40.0, &q, 0, &one_row),
      pose(40.0, &q, 2, &one_row),
    );
    assert_eq!((cur.scale, cur.opacity, cur.y), (1.0, 1.0, 0.0));
    assert_eq!((prev.scale, prev.opacity), (0.72, 0.5));
    assert_eq!((next.scale, next.opacity), (0.72, 0.5));
    // 40 * 1.2 / 2 + 11.2 + 28.8 * 1.2 / 2 above and below.
    assert!(
      (prev.y + 52.48).abs() < 1e-3 && (next.y - 52.48).abs() < 1e-3,
      "{prev:?} {next:?}"
    );
  }

  #[test]
  fn a_line_with_two_rows_pushes_its_neighbours_further_out() {
    let q = quad(&lines(&[1000, 5000, 9000]), 6000, 60_000);
    let two = |i: usize| if i == 1 { 2 } else { 1 };
    assert!(pose(40.0, &q, 2, &two).y > pose(40.0, &q, 2, &one_row).y + 20.0);
  }

  #[test]
  fn lines_further_away_are_invisible_and_keep_going_outwards() {
    let q = quad(&lines(&[1000, 5000, 9000, 13_000, 17_000]), 6000, 60_000);
    let (n2, n3) = (pose(40.0, &q, 3, &one_row), pose(40.0, &q, 4, &one_row));
    assert_eq!(n2.opacity, 0.0);
    assert!(n3.y > n2.y && n2.y > pose(40.0, &q, 2, &one_row).y);
  }

  #[test]
  fn the_font_follows_the_page_and_stays_between_16_and_56() {
    let host = Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 200.0));
    assert_eq!(font_size(800.0, host), 200.0 / 4.2);
    assert_eq!(
      font_size(
        558.0,
        Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 400.0))
      ),
      558.0 * 0.062
    );
    let tiny = Rect::from_min_size(pos2(0.0, 0.0), vec2(300.0, 60.0));
    assert_eq!(font_size(300.0, tiny), 16.0);
    let huge = Rect::from_min_size(pos2(0.0, 0.0), vec2(3000.0, 3000.0));
    assert_eq!(font_size(3000.0, huge), 56.0);
  }
}
