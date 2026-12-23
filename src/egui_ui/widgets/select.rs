//! Which rows of a track list are selected: one small model every list shares (the collection
//! tables, the Queue and History lists), so a click means the same everywhere.
//!
//! - Click: only that row. Ctrl+click: toggles that row. Shift+click: the rows from the anchor
//!   to that row (just that row when nothing is selected). Ctrl+Shift+click adds the range.
//! - Ctrl+A selects every row the list holds (a long playlist holds the pages loaded so far).
//! - Escape and a click on empty space clear it.
//!
//! A row is keyed by its index in the list plus its URI, so two copies of one track in a
//! playlist stay two rows. When the list changes, a table and the queue move the selection with
//! its songs
//! ([`Selection::remap`]); in the other lists an index whose row now holds another track no
//! longer counts as selected ([`Selection::prune`]). The selection
//! belongs to one list at a time (`owner`): selecting in another list starts it over. It is a
//! single value in egui's memory ([`with`]), so the lists need no plumbing between them, and
//! it holds rows scrolled out of view as the table only draws, never owns, them.

use eframe::egui::{Context, Id, Key, Modifiers, Popup};
use std::collections::BTreeMap;

/// What a click does to the selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
  /// Only the clicked row.
  Replace,
  /// The clicked row joins or leaves.
  Toggle,
  /// The range from the anchor, replacing the selection.
  Range,
  /// The range from the anchor, added to the selection.
  AddRange,
}

impl Mode {
  /// The mode of a click made with `modifiers` (Ctrl, or Cmd on a Mac, is "command").
  pub fn of(modifiers: Modifiers) -> Mode {
    match (modifiers.command, modifiers.shift) {
      (false, false) => Mode::Replace,
      (true, false) => Mode::Toggle,
      (false, true) => Mode::Range,
      (true, true) => Mode::AddRange,
    }
  }
}

#[derive(Debug, Clone, Default)]
pub struct Selection {
  owner: Option<Id>,
  anchor: Option<usize>,
  /// Selected rows: index in the list, and the URI the row held when it was selected.
  rows: BTreeMap<usize, String>,
  /// The last pass the owner's list was drawn in: a selection of a list no longer on screen
  /// must not take Escape.
  seen: u64,
}

impl Selection {
  /// A click on row `at` of the list `owner`. `order` holds the list's row indices in the order
  /// they are shown (a sorted or filtered table differs from index order), `uri` the key text
  /// of a row.
  pub fn apply(
    &mut self,
    owner: Id,
    mode: Mode,
    order: &[usize],
    at: usize,
    uri: impl Fn(usize) -> String,
  ) {
    if self.owner != Some(owner) {
      self.clear();
      self.owner = Some(owner);
    }
    let from = self
      .anchor
      .filter(|_| !self.rows.is_empty())
      .and_then(|anchor| order.iter().position(|&row| row == anchor));
    let to = order.iter().position(|&row| row == at);
    match (mode, from, to) {
      (Mode::Range | Mode::AddRange, Some(from), Some(to)) => {
        if mode == Mode::Range {
          self.rows.clear();
        }
        let (low, high) = (from.min(to), from.max(to));
        for &row in &order[low..=high] {
          self.rows.insert(row, uri(row));
        }
      }
      (Mode::Toggle, ..) => {
        if self.rows.remove(&at).is_none() {
          self.rows.insert(at, uri(at));
        }
        self.anchor = Some(at);
      }
      // A plain click, or a range with nothing to start from.
      _ => {
        self.rows.clear();
        self.rows.insert(at, uri(at));
        self.anchor = Some(at);
      }
    }
  }

  /// Ctrl+A: every row of the list.
  pub fn select_all(&mut self, owner: Id, order: &[usize], uri: impl Fn(usize) -> String) {
    self.clear();
    self.owner = Some(owner);
    self.anchor = order.first().copied();
    self.rows = order.iter().map(|&row| (row, uri(row))).collect();
  }

  pub fn clear(&mut self) {
    *self = Selection::default();
  }

  /// Drops the rows whose index now holds another item (`valid` says whether `(index, uri)`
  /// still names the row). Cheap: it walks the selected rows only.
  pub fn prune(&mut self, owner: Id, valid: impl Fn(usize, &str) -> bool) {
    if self.owner != Some(owner) {
      return;
    }
    self.rows.retain(|&row, uri| valid(row, uri));
    if self.rows.is_empty() {
      self.clear();
    }
  }

  /// The list changed: each selected row moves to where its item is now (`to` gives the new index
  /// for `(index, uri)`), and a row whose item is gone leaves the selection.
  pub fn remap(&mut self, owner: Id, to: impl Fn(usize, &str) -> Option<usize>) {
    if self.owner != Some(owner) {
      return;
    }
    self.anchor = self
      .anchor
      .and_then(|row| to(row, self.rows.get(&row).map_or("", String::as_str)));
    self.rows = std::mem::take(&mut self.rows)
      .into_iter()
      .filter_map(|(row, uri)| Some((to(row, &uri)?, uri)))
      .collect();
    if self.rows.is_empty() {
      self.clear();
    }
  }

  pub fn contains(&self, owner: Id, row: usize, uri: &str) -> bool {
    self.owner == Some(owner) && self.rows.get(&row).is_some_and(|held| held == uri)
  }

  /// How many rows of `owner` are selected.
  pub fn count(&self, owner: Id) -> usize {
    if self.owner == Some(owner) {
      self.rows.len()
    } else {
      0
    }
  }

  pub fn is_empty(&self) -> bool {
    self.rows.is_empty()
  }

  /// The selected rows of `owner`, in the order the list shows them.
  pub fn ordered(&self, owner: Id, order: &[usize]) -> Vec<usize> {
    if self.owner != Some(owner) {
      return Vec::new();
    }
    order
      .iter()
      .copied()
      .filter(|row| self.rows.contains_key(row))
      .collect()
  }
}

/// The rows a middle click on row `index` queues: all `selected` rows when the clicked row is one
/// of several selected, else just that row.
pub fn middle_targets(selected: &[usize], index: usize) -> Vec<usize> {
  if selected.len() > 1 && selected.contains(&index) {
    selected.to_vec()
  } else {
    vec![index]
  }
}

/// Reads or changes the window's one selection.
pub fn with<R>(ctx: &Context, change: impl FnOnce(&mut Selection) -> R) -> R {
  ctx.data_mut(|data| {
    change(data.get_temp_mut_or_insert_with(Id::unique("spotagui-selection"), Selection::default))
  })
}

/// A list calls this each time it draws: the selection learns its list is on screen, and loses
/// the rows that no longer hold what was selected.
pub fn sync(ctx: &Context, owner: Id, valid: impl Fn(usize, &str) -> bool) {
  let pass = ctx.cumulative_pass_nr();
  with(ctx, |selection| {
    if selection.owner == Some(owner) {
      selection.seen = pass;
      selection.prune(owner, valid);
    }
  });
}

/// Escape clears a selection whose list is on screen: true when it did, so Escape does nothing
/// else then (it does not also leave the page).
pub fn clear_for_escape(ctx: &Context) -> bool {
  let pass = ctx.cumulative_pass_nr();
  with(ctx, |selection| {
    let live = !selection.is_empty() && selection.seen + 3 >= pass;
    selection.clear();
    live
  })
}

/// The keys a list reads: whether Ctrl+A went down while `hot` (the pointer is over the list).
/// Ctrl+A in a text field keeps selecting text.
pub fn select_all_pressed(ctx: &Context, hot: bool) -> bool {
  hot
    && !ctx.text_edit_focused()
    && !Popup::is_any_open(ctx)
    && ctx.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::A))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_middle_click_takes_the_whole_selection_only_when_it_lands_inside_it() {
    assert_eq!(middle_targets(&[1, 3, 4], 3), vec![1, 3, 4]);
    assert_eq!(middle_targets(&[1, 3, 4], 2), vec![2]);
    assert_eq!(middle_targets(&[3], 3), vec![3]);
    assert_eq!(middle_targets(&[], 5), vec![5]);
  }

  fn id(name: &str) -> Id {
    Id::unique(name)
  }

  fn key(row: usize) -> String {
    format!("uri:{}", row % 3)
  }

  fn order(n: usize) -> Vec<usize> {
    (0..n).collect()
  }

  fn rows(selection: &Selection, owner: Id, n: usize) -> Vec<usize> {
    selection.ordered(owner, &order(n))
  }

  #[test]
  fn a_plain_click_selects_only_that_row() {
    let mut s = Selection::default();
    let list = id("a");
    s.apply(list, Mode::Replace, &order(6), 1, key);
    s.apply(list, Mode::Toggle, &order(6), 3, key);
    s.apply(list, Mode::Replace, &order(6), 4, key);
    assert_eq!(rows(&s, list, 6), [4]);
  }

  #[test]
  fn ctrl_click_adds_and_removes_a_single_row() {
    let mut s = Selection::default();
    let list = id("a");
    s.apply(list, Mode::Replace, &order(8), 1, key);
    s.apply(list, Mode::Toggle, &order(8), 5, key);
    s.apply(list, Mode::Toggle, &order(8), 3, key);
    assert_eq!(rows(&s, list, 8), [1, 3, 5]);
    s.apply(list, Mode::Toggle, &order(8), 3, key);
    assert_eq!(rows(&s, list, 8), [1, 5]);
  }

  #[test]
  fn shift_click_with_nothing_selected_selects_just_that_row() {
    let mut s = Selection::default();
    let list = id("a");
    s.apply(list, Mode::Range, &order(8), 4, key);
    assert_eq!(rows(&s, list, 8), [4]);
    // The next one ranges from it.
    s.apply(list, Mode::Range, &order(8), 6, key);
    assert_eq!(rows(&s, list, 8), [4, 5, 6]);
  }

  #[test]
  fn shift_click_ranges_from_the_anchor_in_either_direction_and_replaces() {
    let mut s = Selection::default();
    let list = id("a");
    s.apply(list, Mode::Replace, &order(10), 5, key);
    s.apply(list, Mode::Toggle, &order(10), 8, key);
    // The anchor is the last plain or Ctrl click: 8.
    s.apply(list, Mode::Range, &order(10), 6, key);
    assert_eq!(rows(&s, list, 10), [6, 7, 8]);
    s.apply(list, Mode::Range, &order(10), 9, key);
    assert_eq!(
      rows(&s, list, 10),
      [8, 9],
      "the anchor stays, the range moves"
    );
  }

  #[test]
  fn ctrl_shift_click_adds_the_range_to_what_is_selected() {
    let mut s = Selection::default();
    let list = id("a");
    s.apply(list, Mode::Replace, &order(12), 1, key);
    s.apply(list, Mode::Toggle, &order(12), 6, key);
    s.apply(list, Mode::AddRange, &order(12), 9, key);
    assert_eq!(rows(&s, list, 12), [1, 6, 7, 8, 9]);
  }

  #[test]
  fn a_range_follows_the_order_shown_not_the_row_numbers() {
    // A table sorted by title shows rows 3, 0, 2, 1.
    let shown = [3, 0, 2, 1];
    let mut s = Selection::default();
    let list = id("a");
    s.apply(list, Mode::Replace, &shown, 0, key);
    s.apply(list, Mode::Range, &shown, 1, key);
    assert_eq!(s.ordered(list, &shown), [0, 2, 1]);
  }

  #[test]
  fn a_range_whose_anchor_is_filtered_out_selects_just_the_clicked_row() {
    let mut s = Selection::default();
    let list = id("a");
    s.apply(list, Mode::Replace, &order(10), 2, key);
    s.apply(list, Mode::Range, &[4, 5, 6], 5, key);
    assert_eq!(s.ordered(list, &[4, 5, 6]), [5]);
  }

  #[test]
  fn duplicate_tracks_are_distinct_rows() {
    // Rows 0 and 3 hold the same track.
    let mut s = Selection::default();
    let list = id("a");
    s.apply(list, Mode::Replace, &order(5), 0, key);
    assert!(s.contains(list, 0, "uri:0"));
    assert!(!s.contains(list, 3, "uri:0"));
    s.apply(list, Mode::Toggle, &order(5), 3, key);
    assert_eq!(rows(&s, list, 5), [0, 3]);
    s.apply(list, Mode::Toggle, &order(5), 0, key);
    assert_eq!(rows(&s, list, 5), [3]);
  }

  #[test]
  fn select_all_takes_every_row_shown() {
    let mut s = Selection::default();
    let list = id("a");
    s.select_all(list, &[2, 4, 5], key);
    assert_eq!(s.count(list), 3);
    assert_eq!(s.ordered(list, &[5, 4, 2]), [5, 4, 2]);
    // A range then starts from the first row.
    s.apply(list, Mode::Range, &[2, 4, 5], 4, key);
    assert_eq!(s.ordered(list, &[2, 4, 5]), [2, 4]);
  }

  #[test]
  fn selecting_in_another_list_clears_the_first() {
    let mut s = Selection::default();
    let (one, two) = (id("one"), id("two"));
    s.apply(one, Mode::Replace, &order(5), 1, key);
    s.apply(one, Mode::Toggle, &order(5), 2, key);
    s.apply(two, Mode::Toggle, &order(5), 4, key);
    assert_eq!(s.count(one), 0);
    assert_eq!(rows(&s, two, 5), [4]);
  }

  #[test]
  fn a_row_whose_index_now_holds_another_track_drops_out() {
    let mut s = Selection::default();
    let list = id("a");
    s.apply(list, Mode::Replace, &order(5), 1, key);
    s.apply(list, Mode::Toggle, &order(5), 2, key);
    // The list changed: row 2 is another track now, row 1 is the same.
    s.prune(list, |row, uri| row == 1 && uri == "uri:1");
    assert_eq!(rows(&s, list, 5), [1]);
    s.prune(list, |_, _| false);
    assert!(s.is_empty());
  }

  #[test]
  fn toggling_the_last_row_off_makes_the_next_shift_click_a_fresh_start() {
    let mut s = Selection::default();
    let list = id("a");
    s.apply(list, Mode::Replace, &order(9), 2, key);
    s.apply(list, Mode::Toggle, &order(9), 2, key);
    assert!(s.is_empty());
    s.apply(list, Mode::Range, &order(9), 7, key);
    assert_eq!(rows(&s, list, 9), [7]);
  }

  #[test]
  fn the_click_modifiers_pick_the_mode() {
    assert_eq!(Mode::of(Modifiers::NONE), Mode::Replace);
    assert_eq!(Mode::of(Modifiers::COMMAND), Mode::Toggle);
    assert_eq!(Mode::of(Modifiers::SHIFT), Mode::Range);
    assert_eq!(
      Mode::of(Modifiers::COMMAND | Modifiers::SHIFT),
      Mode::AddRange
    );
  }

  #[test]
  fn escape_clears_a_selection_and_says_whether_there_was_one() {
    let ctx = Context::default();
    assert!(!clear_for_escape(&ctx));
    with(&ctx, |s| s.apply(id("a"), Mode::Replace, &[0, 1], 1, key));
    sync(&ctx, id("a"), |_, _| true);
    assert!(clear_for_escape(&ctx));
    assert!(with(&ctx, |s| s.is_empty()));
  }

  #[test]
  fn escape_leaves_alone_a_selection_whose_list_is_gone() {
    let ctx = Context::default();
    with(&ctx, |s| s.apply(id("a"), Mode::Replace, &[0, 1], 1, key));
    // Never drawn since: the page changed.
    for _ in 0..5 {
      ctx
        .run_ui(Default::default(), |_| {})
        .textures_delta
        .clear();
    }
    assert!(!clear_for_escape(&ctx));
    assert!(with(&ctx, |s| s.is_empty()), "it is cleared all the same");
  }
}
