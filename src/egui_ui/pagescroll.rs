//! Page keys and row alignment for scroll areas.
//!
//! PageUp / PageDown / Home / End move the scroll area under the pointer (the content page when
//! the pointer is anywhere right of the page's left edge). A scroll area that lists rows also
//! settles onto its row grid once it comes to rest, so a clamped end (the remainder of the last
//! page) does not leave every row cut by the same amount for good. Both ride on one tween per
//! area. Offsets are written back with `ScrollArea::vertical_scroll_offset` the next frame:
//! egui 0.37 has no setter after `show`. The wheel's region gate lives in [`super::scroll`].

use eframe::egui::scroll_area::ScrollAreaOutput;
use eframe::egui::{Context, Id, Key, LayerId, Modifiers, Popup, Pos2, Rect, ScrollArea};

/// A page key, as the window sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
  PageUp,
  PageDown,
  Top,
  Bottom,
}

/// Which way the last movement went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Dir {
  Up,
  #[default]
  Down,
}

/// How much of the visible height a page key moves.
pub const PAGE_FRACTION: f32 = 0.9;
/// How long an area must have been still before it settles onto its grid.
const REST: f64 = 0.18;
/// Rate of the glide (per second): the distance left shrinks by `1 - e^(-RATE * dt)` a frame.
const RATE: f32 = 16.0;

/// The row boundary an offset settles on: the grid is `phase + k * row`. Going up it takes the
/// boundary at or above the offset (smaller), going down the one below; the very top and the very
/// bottom (`max`) are never moved off, and a result past either end becomes that end.
pub fn snap(offset: f32, max: f32, row: f32, phase: f32, dir: Dir) -> f32 {
  if max <= 0.0 || row <= 0.0 || offset <= 0.5 || offset >= max - 0.5 {
    return offset;
  }
  let steps = (offset - phase) / row;
  let k = match dir {
    Dir::Up => steps.floor(),
    Dir::Down => steps.ceil(),
  };
  let at = phase + k * row;
  if at <= 0.0 {
    0.0
  } else if at >= max {
    max
  } else if (at - offset).abs() < 0.5 {
    offset
  } else {
    at
  }
}

/// Where a key sends an area: a page is `PAGE_FRACTION` of the viewport, put on the grid when
/// there is one; Home and End are the ends.
pub fn key_target(mv: Move, offset: f32, max: f32, viewport: f32, grid: Option<(f32, f32)>) -> f32 {
  let max = max.max(0.0);
  let (raw, dir) = match mv {
    Move::Top => return 0.0,
    Move::Bottom => return max,
    Move::PageUp => ((offset - PAGE_FRACTION * viewport).max(0.0), Dir::Up),
    Move::PageDown => ((offset + PAGE_FRACTION * viewport).min(max), Dir::Down),
  };
  match grid {
    Some((row, phase)) => snap(raw, max, row, phase, dir),
    None => raw,
  }
}

/// Whether a page key may act: not while a text field has the keyboard, a menu is open or a
/// modal sits over the window (the same guard as `widgets::clip::pressed`).
pub fn keys_allowed(typing: bool, popup: bool, modal: bool) -> bool {
  !typing && !popup && !modal
}

fn pending_id() -> Id {
  Id::unique("scroll-key-request")
}

/// Once a frame, before the pages draw: takes the page keys out of the input (when the guard
/// allows them) and leaves the request for the area they belong to. A request nobody owned in the
/// last frame ends here: it must not move a list the pointer reaches later.
pub fn take_keys(ctx: &Context) {
  ctx.data_mut(|data| data.remove::<Move>(pending_id()));
  let allowed = keys_allowed(
    ctx.text_edit_focused(),
    Popup::is_any_open(ctx),
    ctx.memory(|memory| memory.top_modal_layer().is_some()),
  );
  if allowed {
    request(ctx);
  }
}

/// The same for the one scroll area of a sheet that lies over the window as the modal layer
/// `sheet`, just before it draws: the page keys are the sheet's wherever the pointer is.
pub fn take_sheet_keys(ctx: &Context, sheet: LayerId) {
  let on_top = ctx.memory(|memory| memory.top_modal_layer()) == Some(sheet);
  if on_top && keys_allowed(ctx.text_edit_focused(), Popup::is_any_open(ctx), false) {
    request(ctx);
  }
}

fn request(ctx: &Context) {
  let found = ctx.input_mut(|input| {
    [
      (Key::PageUp, Move::PageUp),
      (Key::PageDown, Move::PageDown),
      (Key::Home, Move::Top),
      (Key::End, Move::Bottom),
    ]
    .into_iter()
    .find_map(|(key, mv)| input.consume_key(Modifiers::NONE, key).then_some(mv))
  });
  if let Some(mv) = found {
    ctx.data_mut(|data| data.insert_temp(pending_id(), mv));
  }
}

/// A page that scrolls itself (the Lyrics page) takes the pending key, when the pointer is not
/// over another part of the window than the page's side of it (the left column's lists have
/// their own keys). The page puts the result through [`key_target`].
pub fn take_move_for(ctx: &Context, area: Rect) -> Option<Move> {
  let pointer = ctx.input(|input| input.pointer.hover_pos());
  if pointer.is_some_and(|at| at.x < area.left() || at.y < area.top()) {
    return None;
  }
  ctx.data_mut(|data| {
    let found = data.get_temp::<Move>(pending_id());
    data.remove::<Move>(pending_id());
    found
  })
}

/// What the window remembers of one scroll area.
#[derive(Debug, Clone, Copy, Default)]
struct Tween {
  last: f32,
  still_since: f64,
  dir: Dir,
  target: Option<f32>,
  /// The offset this tween wrote for the frame being drawn.
  forced: Option<f32>,
}

/// How an area takes part: the page (content area) or a list in the left column.
#[derive(Debug, Clone, Copy)]
pub struct Spec {
  pub key: Id,
  /// The content page: it also takes a key while the pointer is anywhere right of its left edge.
  pub page: bool,
  /// `(row height, phase)` when the area's rows sit on a grid `phase + k * row` of offsets.
  pub grid: Option<(f32, f32)>,
}

/// Before `ScrollArea::show`: the area with the tween's offset set while one is running.
pub fn pre(ctx: &Context, key: Id, area: ScrollArea) -> ScrollArea {
  let forced = ctx
    .data(|data| data.get_temp::<Tween>(key))
    .and_then(|tween| tween.forced);
  match forced {
    Some(y) => area.vertical_scroll_offset(y),
    None => area,
  }
}

/// Whether the pending key belongs to an area at `rect` for a pointer at `pointer`.
pub fn owns_key(spec: &Spec, rect: Rect, pointer: Option<Pos2>) -> bool {
  match pointer {
    Some(at) => rect.contains(at) || (spec.page && at.x >= rect.left() && at.y >= rect.top()),
    None => spec.page,
  }
}

/// After `ScrollArea::show`: `offset` and `max` are what the area ended the frame with, `rect`
/// its viewport. Takes a pending key, settles a resting area onto its grid, and steps the glide.
pub fn after(ctx: &Context, spec: Spec, rect: Rect, offset: f32, max: f32) {
  let (now, dt, down, scrolling, pointer) = ctx.input(|input| {
    (
      input.time,
      input.stable_dt.min(0.05),
      input.pointer.any_down(),
      input.smooth_scroll_delta.y != 0.0 || input.is_scrolling(),
      input.pointer.hover_pos(),
    )
  });
  let mut tween = ctx
    .data(|data| data.get_temp::<Tween>(spec.key))
    .unwrap_or(Tween {
      last: offset,
      still_since: now,
      ..Tween::default()
    });
  let ours = tween.forced.is_some_and(|f| (offset - f).abs() < 1.0);
  if (offset - tween.last).abs() > 0.01 && !ours {
    tween.dir = if offset < tween.last {
      Dir::Up
    } else {
      Dir::Down
    };
    tween.still_since = now;
    tween.target = None;
  }
  if scrolling || down {
    tween.still_since = now;
    if scrolling && pointer.is_some_and(|at| rect.contains(at)) {
      tween.target = None;
    }
  }
  tween.last = offset;
  let wants = ctx.data(|data| data.get_temp::<Move>(pending_id()));
  // Under a modal layer `take_keys` leaves no request, so one that is there is the sheet's own.
  let sheet = ctx.memory(|memory| memory.top_modal_layer().is_some());
  if let Some(mv) = wants.filter(|_| sheet || owns_key(&spec, rect, pointer)) {
    ctx.data_mut(|data| data.remove::<Move>(pending_id()));
    let target = key_target(mv, offset, max, rect.height(), spec.grid);
    tween.dir = if target < offset { Dir::Up } else { Dir::Down };
    tween.target = ((target - offset).abs() > 0.5).then_some(target);
  }
  if tween.target.is_none() && now - tween.still_since > REST {
    if let Some((row, phase)) = spec.grid {
      let at = snap(offset, max, row, phase, tween.dir);
      tween.target = ((at - offset).abs() > 0.5).then_some(at);
    }
  }
  tween.forced = None;
  if let Some(target) = tween.target {
    let left = target - offset;
    let next = if left.abs() < 0.5 {
      tween.target = None;
      target
    } else {
      offset + left * (1.0 - (-RATE * dt).exp())
    };
    tween.forced = Some(next);
    tween.still_since = now;
    ctx.request_repaint();
  }
  ctx.data_mut(|data| data.insert_temp(spec.key, tween));
}

/// The geometry of the track table drawn this frame, for the page scroll to align to: where its
/// first row starts on screen (as drawn), the row height and the sticky header's.
#[derive(Debug, Clone, Copy)]
pub struct TableGrid {
  pub rows_top: f32,
  pub row: f32,
  pub head: f32,
}

fn table_id() -> Id {
  Id::unique("scroll-table-grid")
}

/// The table says where its rows are.
pub fn note_table(ctx: &Context, grid: TableGrid) {
  ctx.data_mut(|data| data.insert_temp(table_id(), grid));
}

/// The table drawn inside the page this frame, if any (read once after the page's `show`).
pub fn take_table(ctx: &Context) -> Option<TableGrid> {
  ctx.data_mut(|data| {
    let found = data.get_temp::<TableGrid>(table_id());
    data.remove::<TableGrid>(table_id());
    found
  })
}

/// The grid of a page scroll from the table's geometry: the first visible row sits exactly under
/// the sticky header at offsets `phase + k * row`.
pub fn page_grid(table: TableGrid, viewport_top: f32, offset_now: f32) -> (f32, f32) {
  let first = table.rows_top - viewport_top + offset_now - table.head;
  (table.row, first.rem_euclid(table.row))
}

/// Wraps one `ScrollArea::show`: the offset forced by the tween goes in first, the area runs
/// (`show` returns its output), then the tween is stepped. `table` reads the table's geometry
/// for the grid (a page); otherwise `grid` is the fixed one.
pub fn run<R>(
  ctx: &Context,
  key: Id,
  page: bool,
  grid: Option<(f32, f32)>,
  table: bool,
  area: ScrollArea,
  show: impl FnOnce(ScrollArea) -> ScrollAreaOutput<R>,
) -> ScrollAreaOutput<R> {
  let out = show(pre(ctx, key, area));
  let offset = out.state.clamped_offset().y;
  let max = (out.content_size.y - out.inner_rect.height()).max(0.0);
  let grid = if table {
    take_table(ctx).map(|t| page_grid(t, out.inner_rect.top(), offset))
  } else {
    grid
  };
  after(ctx, Spec { key, page, grid }, out.inner_rect, offset, max);
  out
}

#[cfg(test)]
mod tests {
  use super::*;
  use eframe::egui::{Pos2, Vec2};

  #[test]
  fn a_step_up_from_a_clamped_bottom_lands_on_a_row_boundary_and_the_ends_stay_reachable() {
    let (max, row) = (1000.0, 54.0);
    assert_ne!(max % row, 0.0, "the bottom is not on the grid");
    let up = snap(max - 108.0, max, row, 0.0, Dir::Up);
    assert_eq!(up % row, 0.0);
    assert!(up <= max - 108.0);
    // From an aligned offset a step stays aligned.
    assert_eq!(snap(540.0, max, row, 0.0, Dir::Down), 540.0);
    // Top and bottom are not pulled onto the grid.
    assert_eq!(snap(0.0, max, row, 0.0, Dir::Up), 0.0);
    assert_eq!(snap(max, max, row, 0.0, Dir::Down), max);
    // Going down past the last boundary ends at the bottom.
    assert_eq!(snap(max - 10.0, max, row, 0.0, Dir::Down), max);
  }

  #[test]
  fn a_grid_with_a_phase_snaps_to_its_own_boundaries() {
    let at = snap(300.0, 2000.0, 54.0, 20.0, Dir::Down);
    let steps = (at - 20.0) / 54.0;
    assert!((steps - steps.round()).abs() < 1e-4);
    assert!((300.0..354.0).contains(&at));
  }

  #[test]
  fn page_keys_move_nine_tenths_of_the_view_and_land_on_the_grid() {
    let grid = Some((54.0, 0.0));
    assert_eq!(key_target(Move::PageDown, 0.0, 5000.0, 600.0, None), 540.0);
    let down = key_target(Move::PageDown, 0.0, 5000.0, 600.0, grid);
    assert_eq!(down % 54.0, 0.0);
    assert_eq!(key_target(Move::PageUp, 100.0, 5000.0, 600.0, grid), 0.0);
    assert_eq!(
      key_target(Move::PageDown, 4900.0, 5000.0, 600.0, grid),
      5000.0
    );
    assert_eq!(key_target(Move::Top, 900.0, 5000.0, 600.0, grid), 0.0);
    assert_eq!(key_target(Move::Bottom, 900.0, 5000.0, 600.0, grid), 5000.0);
  }

  #[test]
  fn the_keys_wait_while_typing_or_a_menu_or_modal_is_open() {
    assert!(keys_allowed(false, false, false));
    assert!(!keys_allowed(true, false, false));
    assert!(!keys_allowed(false, true, false));
    assert!(!keys_allowed(false, false, true));
  }

  #[test]
  fn a_key_belongs_to_the_area_under_the_pointer_and_else_to_the_page() {
    let page = Spec {
      key: Id::NULL,
      page: true,
      grid: None,
    };
    let list = Spec {
      page: false,
      ..page
    };
    let column = Rect::from_min_size(Pos2::new(0.0, 100.0), Vec2::new(280.0, 400.0));
    let content = Rect::from_min_size(Pos2::new(280.0, 0.0), Vec2::new(900.0, 700.0));
    assert!(owns_key(&list, column, Some(Pos2::new(50.0, 200.0))));
    assert!(!owns_key(&page, content, Some(Pos2::new(50.0, 200.0))));
    assert!(owns_key(&page, content, Some(Pos2::new(600.0, 720.0))));
    assert!(owns_key(&page, content, None));
    assert!(!owns_key(&list, column, None));
  }

  #[test]
  fn a_table_page_aligns_the_first_visible_row_under_the_sticky_header() {
    let table = TableGrid {
      rows_top: 300.0,
      row: 54.0,
      head: 34.0,
    };
    let (row, phase) = page_grid(table, 0.0, 0.0);
    assert_eq!(row, 54.0);
    assert!((phase - 266.0 % 54.0).abs() < 1e-3);
    // The same grid is found whatever the current offset.
    let moved = TableGrid {
      rows_top: 200.0,
      ..table
    };
    let (_, again) = page_grid(moved, 0.0, 100.0);
    assert!((again - phase).abs() < 1e-3);
  }

  #[test]
  fn a_page_key_no_area_owned_is_gone_the_next_frame() {
    let ctx = Context::default();
    ctx.data_mut(|data| data.insert_temp(pending_id(), Move::PageDown));
    take_keys(&ctx);
    assert_eq!(ctx.data(|data| data.get_temp::<Move>(pending_id())), None);
  }
}
