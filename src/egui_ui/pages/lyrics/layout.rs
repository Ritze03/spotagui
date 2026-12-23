//! The lyric lines laid out: each line broken into balanced rows (the mock's `text-wrap:
//! balance`, which egui lacks), set as one galley per row, and stacked with the mock's metrics.
//! The sizes are in em, so the lines follow the font size. The galleys are made once per set of
//! lines and column width; a frame only places and tints them.

use crate::egui_ui::model::LyricLine;
use crate::egui_ui::style;
use eframe::egui::{Color32, FontId, Painter};
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

/// `.ly-line` font size, as 2.9em of the page's 14 px.
pub const FONT: f32 = 2.9 * 14.0;
/// The line height of the lyric stack (1.2), shared so the page and the visualizer set a line
/// the same way.
const LINE_HEIGHT: f32 = super::stack::LINE_HEIGHT;
/// `padding: .05em 0` and `margin: .2em 0`; the margins of neighbours collapse into one.
const PAD: f32 = 0.05;
const MARGIN: f32 = 0.2;
/// The sweep's feathered edge is `.95em` either side of its centre.
pub const FEATHER: f32 = 0.95;
/// `.ly-lines` pads its top and bottom by 38% of the scroll area's inner width.
pub const FLOAT_PAD: f32 = 0.38;
/// `.ly-lines{max-width:760px}`.
pub const MAX_COLUMN: f32 = 760.0;

/// The words of one line split into rows no wider than `max_width`, as balanced as a break
/// between words allows: the rows a greedy fill needs, with the breaks chosen so the rows are
/// as even as can be (the least sum of squared widths). Returns how many words each row holds. A word wider than the
/// column gets a row of its own.
pub fn balanced_rows(words: &[f32], space: f32, max_width: f32) -> Vec<usize> {
  let n = words.len();
  if n == 0 {
    return Vec::new();
  }
  let span = |from: usize, to: usize| -> f32 {
    words[from..to].iter().sum::<f32>() + space * (to - from - 1) as f32
  };
  if span(0, n) <= max_width {
    return vec![n];
  }
  // How many rows a greedy fill needs.
  let (mut rows, mut start) = (1, 0);
  for i in 1..n {
    if span(start, i + 1) > max_width {
      rows += 1;
      start = i;
    }
  }
  // The split into that many rows with the most even widths.
  let fits = |from: usize, to: usize| to - from == 1 || span(from, to) <= max_width;
  let mut best = vec![vec![f32::INFINITY; n + 1]; rows + 1];
  let mut cut = vec![vec![0_usize; n + 1]; rows + 1];
  best[0][0] = 0.0;
  for k in 1..=rows {
    for j in k..=n {
      for i in (k - 1)..j {
        if !fits(i, j) || best[k - 1][i].is_infinite() {
          continue;
        }
        let cost = best[k - 1][i] + span(i, j).powi(2);
        if cost <= best[k][j] {
          best[k][j] = cost;
          cut[k][j] = i;
        }
      }
    }
  }
  if best[rows][n].is_infinite() {
    return vec![n];
  }
  let mut out = Vec::with_capacity(rows);
  let mut end = n;
  for k in (1..=rows).rev() {
    let from = cut[k][end];
    out.push(end - from);
    end = from;
  }
  out.reverse();
  out
}

/// The texts of the rows `text` takes in a column (see [`balanced_rows`]). `width` measures a text.
/// The rows hold every character of `text` in order, so the share of the line that is sung (by
/// words or by time) falls on the same characters however it is broken.
///
/// Why between characters: Japanese, Chinese and Thai lines have no spaces, so the whole line was
/// one word and both its ends were cut off. A character is a grapheme cluster: a letter with its
/// combining marks and a joined emoji stay whole.
fn broken(text: &str, space: f32, column: f32, width: impl Fn(&str) -> f32) -> Vec<String> {
  // The pieces that stay whole, their widths, and whether a space stands before each.
  let mut pieces: Vec<(&str, bool)> = Vec::new();
  let mut widths = Vec::new();
  for (n, word) in text.split(' ').enumerate() {
    let whole = width(word);
    if whole <= column {
      pieces.push((word, n > 0));
      widths.push(whole);
      continue;
    }
    let characters: Vec<&str> = word.graphemes(true).collect();
    let each: Vec<f32> = characters.iter().map(|c| width(c)).collect();
    let (mut from, mut at) = (0, 0);
    for count in balanced_rows(&each, 0.0, column) {
      let bytes: usize = characters[from..from + count].iter().map(|c| c.len()).sum();
      pieces.push((&word[at..at + bytes], n > 0 && from == 0));
      widths.push(each[from..from + count].iter().sum());
      from += count;
      at += bytes;
    }
  }
  let mut rows = Vec::new();
  let mut from = 0;
  for count in balanced_rows(&widths, space, column) {
    let mut row = String::new();
    for (n, (piece, spaced)) in pieces[from..from + count].iter().enumerate() {
      if *spaced && n > 0 {
        row.push(' ');
      }
      row.push_str(piece);
    }
    rows.push(row);
    from += count;
  }
  rows
}

/// One row of a line: its text set at the full size, in white (the page tints it).
pub struct Row {
  pub galley: Arc<eframe::egui::Galley>,
  pub width: f32,
}

pub struct Line {
  pub rows: Vec<Row>,
  /// The line's box: its rows, and the padding above and below.
  pub height: f32,
}

/// All lines of one track at one column width.
pub struct Layout {
  pub lines: Vec<Line>,
  /// The top of each line's box, from the top of the scrolled content.
  pub tops: Vec<f32>,
  /// The content's height, with the padding above the first line and below the last.
  pub total: f32,
  /// The room above the first line and below the last one.
  pub float: f32,
}

/// The height of a line of `rows` rows (the padding included).
pub fn line_height(rows: usize) -> f32 {
  FONT * (rows as f32 * LINE_HEIGHT + 2.0 * PAD)
}

/// The height of one row of text inside the line's box.
pub fn row_height() -> f32 {
  FONT * LINE_HEIGHT
}

/// Where the text of row `k` starts below the line's top edge.
pub fn row_top(k: usize) -> f32 {
  FONT * (PAD + k as f32 * LINE_HEIGHT)
}

/// Text set at one font size, in white: the lines of the lyrics page and of the lyric stack.
pub struct Measure<'a> {
  painter: &'a Painter,
  font: FontId,
  /// The width of a space.
  space: f32,
}

impl<'a> Measure<'a> {
  pub fn new(painter: &'a Painter, font: FontId) -> Self {
    let mut measure = Measure {
      painter,
      font,
      space: 0.0,
    };
    measure.space = measure.galley("a b").size().x - measure.galley("ab").size().x;
    measure
  }

  fn galley(&self, text: &str) -> Arc<eframe::egui::Galley> {
    self
      .painter
      .layout_no_wrap(text.to_owned(), self.font.clone(), Color32::WHITE)
  }

  /// `text` broken into balanced rows no wider than `column` (see [`balanced_rows`]). An empty
  /// text (an instrumental gap) is one blank row, so it keeps its height. A word wider than the
  /// column is broken between its characters.
  pub fn rows(&self, text: &str, column: f32) -> Vec<Row> {
    let mut rows = Vec::new();
    for text in broken(text, self.space, column, |text| self.galley(text).size().x) {
      let galley = self.galley(&text);
      let width = galley.size().x;
      rows.push(Row { galley, width });
    }
    if rows.is_empty() {
      rows.push(Row {
        galley: self.galley(" "),
        width: 0.0,
      });
    }
    rows
  }
}

impl Layout {
  /// Sets every line. `column` is the lines' box width (at most 760) and `float` the room
  /// above the first line and below the last.
  pub fn build(painter: &Painter, lines: &[LyricLine], column: f32, float: f32) -> Layout {
    let measure = Measure::new(painter, style::serif(FONT));
    let margin = FONT * MARGIN;
    let mut set = Vec::with_capacity(lines.len());
    let mut tops = Vec::with_capacity(lines.len());
    let mut y = float + margin;
    for line in lines {
      let rows = measure.rows(&line.text, column);
      let height = line_height(rows.len());
      tops.push(y);
      y += height + margin;
      set.push(Line { rows, height });
    }
    Layout {
      lines: set,
      tops,
      total: y + float,
      float,
    }
  }

  /// The scroll offset that puts line `index` in the middle of a view `view_height` tall,
  /// within what can be scrolled.
  pub fn centred(&self, index: usize, view_height: f32) -> f32 {
    let (Some(top), Some(line)) = (self.tops.get(index), self.lines.get(index)) else {
      return 0.0;
    };
    (top + line.height / 2.0 - view_height / 2.0).clamp(0.0, self.max_scroll(view_height))
  }

  pub fn max_scroll(&self, view_height: f32) -> f32 {
    (self.total - view_height).max(0.0)
  }

  /// The lines whose boxes meet the view between `scroll` and `scroll + view_height`.
  pub fn visible(&self, scroll: f32, view_height: f32) -> std::ops::Range<usize> {
    let first = self
      .tops
      .partition_point(|top| *top < scroll - FONT * 2.0)
      .saturating_sub(1);
    let last = self
      .tops
      .partition_point(|top| *top < scroll + view_height + FONT * 2.0);
    first..last
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_line_that_fits_stays_on_one_row() {
    assert_eq!(balanced_rows(&[10.0, 10.0, 10.0], 2.0, 100.0), vec![3]);
    assert_eq!(balanced_rows(&[], 2.0, 100.0), Vec::<usize>::new());
  }

  #[test]
  fn a_line_that_needs_two_rows_breaks_at_the_word_boundary_nearest_the_middle() {
    // Six equal words, room for four: a greedy fill makes 4 + 2, balancing makes 3 + 3.
    assert_eq!(balanced_rows(&[10.0; 6], 0.0, 45.0), vec![3, 3]);
    // Seven words: 4 + 3 (the longer row first when it is a tie) is the closest to the middle.
    assert_eq!(balanced_rows(&[10.0; 7], 0.0, 45.0), vec![4, 3]);
    // Uneven words: the break lands where the two halves are closest in width.
    // 30 + 5 + 5 + 5 + 5 + 30 = 80: after the third word the rows are 40 and 40.
    assert_eq!(
      balanced_rows(&[30.0, 5.0, 5.0, 5.0, 5.0, 30.0], 0.0, 60.0),
      vec![3, 3]
    );
  }

  #[test]
  fn the_row_count_is_what_a_greedy_fill_needs_and_no_row_is_wider_than_the_column() {
    let words = [20.0; 10];
    let rows = balanced_rows(&words, 4.0, 100.0);
    assert_eq!(rows.iter().sum::<usize>(), 10);
    assert_eq!(rows.len(), 3);
    let mut from = 0;
    for count in &rows {
      let width = words[from..from + count].iter().sum::<f32>() + 4.0 * (*count - 1) as f32;
      assert!(width <= 100.0, "{rows:?}");
      from += count;
    }
    // Balanced: the rows differ by at most one word.
    assert!(
      rows.iter().max().unwrap() - rows.iter().min().unwrap() <= 1,
      "{rows:?}"
    );
  }

  #[test]
  fn a_word_wider_than_the_column_gets_a_row_of_its_own() {
    assert_eq!(
      balanced_rows(&[10.0, 200.0, 10.0], 2.0, 100.0),
      vec![1, 1, 1]
    );
  }

  #[test]
  fn a_line_without_spaces_breaks_between_characters_and_loses_none() {
    // Every character is 10 wide, whatever it is made of.
    let width = |text: &str| text.graphemes(true).count() as f32 * 10.0;
    let rows = |text: &str| broken(text, 10.0, 60.0, width);
    assert_eq!(rows("夜の街を歩きながら"), ["夜の街を歩", "きながら"]);
    assert_eq!(rows("one two"), ["one", "two"]);
    // A long word beside short ones: no space is made up inside it.
    let mixed = rows("ah 君のことをずっと考えていた oh");
    assert!(mixed.iter().all(|row| width(row) <= 60.0), "{mixed:?}");
    assert_eq!(
      mixed.concat().replace(' ', ""),
      "ah君のことをずっと考えていたoh"
    );
    assert_eq!(mixed.concat().matches(' ').count(), 0, "{mixed:?}");
    // Marks stay on their letter and a joined emoji stays one.
    let family = "👩‍👩‍👧‍👦";
    for (character, times) in [(family, 9), ("e\u{301}", 13), ("ที่", 8)] {
      let text = character.repeat(times);
      let rows = rows(&text);
      assert!(rows.len() > 1);
      assert_eq!(rows.concat(), text);
      for row in rows {
        assert_eq!(row.replace(character, ""), "", "split: {row:?}");
      }
    }
  }

  #[test]
  fn the_line_boxes_follow_the_mocks_metrics() {
    // Two rows: 2 x 1.2 em of text (the stack's line height) and .05 em of padding above and
    // below.
    assert!((line_height(1) - FONT * 1.3).abs() < 1e-3);
    assert!((line_height(2) - FONT * 2.5).abs() < 1e-3);
    assert!((row_top(1) - FONT * 1.25).abs() < 1e-3);
  }

  #[test]
  fn centring_clamps_to_what_can_be_scrolled() {
    let line = |height: f32| Line {
      rows: Vec::new(),
      height,
    };
    let layout = Layout {
      lines: vec![line(50.0), line(50.0), line(50.0)],
      tops: vec![100.0, 170.0, 240.0],
      total: 400.0,
      float: 100.0,
    };
    assert_eq!(layout.max_scroll(300.0), 100.0);
    // Line 1's middle is at 195: centred in 300 that is 45, but it is clamped to 0..=100.
    assert_eq!(layout.centred(1, 300.0), 45.0);
    assert_eq!(layout.centred(0, 300.0), 0.0);
    assert_eq!(layout.centred(2, 300.0), 100.0);
    assert_eq!(layout.centred(9, 300.0), 0.0);
    // A view taller than the content never scrolls.
    assert_eq!(layout.max_scroll(900.0), 0.0);
  }
}
