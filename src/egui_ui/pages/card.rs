//! Cover cards: the mock's `.tile` (cover, name, one quiet line, a round play button on hover)
//! and `.mcard` (a wide card for the made-for-you shelves), and the grid that lays them out.

use crate::egui_ui::cache::{Covers, Size};
use crate::egui_ui::glyphs::readable;
use crate::egui_ui::model::{Card, CardKind};
use crate::egui_ui::style::{self, mix, Palette};
use crate::egui_ui::widgets::{
  dnd, image_menu, menu_took_click, paint_cover, Icon, IconButton, Tone,
};
use eframe::egui::epaint::Shadow;
use eframe::egui::{
  self, pos2, vec2, Color32, Id, Label, Layout, Rect, RichText, Sense, Shape, Ui, UiBuilder,
};

/// What a card was asked to do this frame.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Out {
  /// The tile's resting rectangle (what a reorder drag measures the pointer against).
  pub rect: Option<Rect>,
  /// A drag of the tile itself began this frame.
  pub drag_started: bool,
  pub open: bool,
  pub play: bool,
  /// Tracks were dropped on the card (the card accepted them: see `tile`'s `takes_tracks`).
  pub dropped: bool,
}

/// The tile's own look: the `.row6` tiles on Home are smaller than the grid's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tile {
  Grid,
  Small,
}

impl Tile {
  /// The narrowest a tile gets (`minmax(150px, 1fr)` and `minmax(112px, 1fr)`) and the gaps.
  pub fn min_width(self) -> f32 {
    match self {
      Tile::Grid => 150.0,
      Tile::Small => 112.0,
    }
  }

  pub fn gap_x(self) -> f32 {
    match self {
      Tile::Grid => 16.0,
      Tile::Small => 14.0,
    }
  }

  pub fn gap_y(self) -> f32 {
    match self {
      Tile::Grid => 22.0,
      Tile::Small => 16.0,
    }
  }

  fn name_size(self) -> f32 {
    match self {
      Tile::Grid => 14.0,
      Tile::Small => 12.9,
    }
  }

  /// A tile's height for a given width: the cover, 9 points, the name and the quiet line.
  pub fn height(self, width: f32) -> f32 {
    width + 9.0 + 20.0 + 18.0
  }
}

/// Rows of equal tiles that fill the width and reflow with it (the mock's
/// `grid-template-columns: repeat(auto-fill, minmax(min, 1fr))`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Grid {
  pub columns: usize,
  pub width: f32,
  pub tile: Tile,
}

impl Grid {
  pub fn new(available: f32, tile: Tile) -> Grid {
    let (min, gap) = (tile.min_width(), tile.gap_x());
    let columns = (((available + gap) / (min + gap)).floor() as usize).max(1);
    let width = ((available - gap * (columns as f32 - 1.0)) / columns as f32).max(1.0);
    Grid {
      columns,
      width,
      tile,
    }
  }

  pub fn rows(&self, len: usize) -> usize {
    len.div_ceil(self.columns)
  }

  /// One row's height with the gap under it.
  pub fn row_height(&self) -> f32 {
    self.tile.height(self.width) + self.tile.gap_y()
  }

  /// Draws row `row` of `len` items: nested layouts, the caller paints each tile.
  pub fn row(&self, ui: &mut Ui, row: usize, len: usize, mut paint: impl FnMut(&mut Ui, usize)) {
    let first = row * self.columns;
    let last = (first + self.columns).min(len);
    ui.horizontal_top(|ui| {
      ui.spacing_mut().item_spacing = vec2(self.tile.gap_x(), 0.0);
      for index in first..last {
        paint(ui, index);
      }
    });
    ui.add_space(self.tile.gap_y());
  }

  /// [`Grid::row`] for a page with several shelves: each tile gets an id scope of its own, so a
  /// card that is in two shelves (or twice in one) is two widgets and both take their clicks.
  pub fn shelf_row(
    &self,
    ui: &mut Ui,
    shelf: &str,
    row: usize,
    len: usize,
    mut paint: impl FnMut(&mut Ui, usize),
  ) {
    self.row(ui, row, len, |ui, index| {
      ui.push_id((shelf, index), |ui| paint(ui, index));
    });
  }
}

/// A tile: cover, name and the quiet line. `round` is the artist's circle. `takes_tracks` makes
/// the tile a drop target for dragged tracks (a playlist the user can edit); a folder tile opens
/// when a drag rests on it. Its ids hang on the surrounding `Ui`: a page that can show one card
/// twice draws it through [`Grid::shelf_row`].
pub fn tile(
  ui: &mut Ui,
  palette: &Palette,
  covers: &Covers,
  card: &Card,
  width: f32,
  look: Tile,
  takes_tracks: bool,
) -> Out {
  let (rect, _) = ui.allocate_exact_size(vec2(width, look.height(width)), Sense::hover());
  if !ui.is_rect_visible(rect) {
    return Out::default();
  }
  let round = card.kind == CardKind::Artist;
  let id = ui.scope_id().with(("tile", &card.uri, &card.name));
  let response = ui.interact(rect, id, Sense::click_and_drag());
  let hovered = ui.rect_contains_pointer(rect);
  let lift = ui
    .ctx()
    .animate_bool_with_time(id.with("lift"), hovered, 0.12);
  let button_t = ui
    .ctx()
    .animate_bool_with_time(id.with("play"), hovered, 0.18);
  let radius = if round { width / 2.0 } else { 12.0 };
  let cover = Rect::from_min_size(rect.min - vec2(0.0, 2.0 * lift), vec2(width, width));
  let painter = ui.painter();
  painter.add(
    Shadow {
      offset: [0, 8],
      blur: 18,
      spread: 0,
      color: Color32::from_black_alpha(120),
    }
    .as_shape(cover, radius),
  );
  // The menu hangs on the resting cover: a lifted rectangle would change its id mid-click.
  let resting = Rect::from_min_size(rect.min, vec2(width, width));
  let managed = card.kind != CardKind::Folder && card.uri.starts_with("spotify:");
  cover_art(
    ui,
    palette,
    covers,
    card,
    cover,
    (resting, !managed),
    radius,
  );
  if managed {
    // A playlist's right-click menu: rename, describe, delete, and "Open image" among them.
    super::card_menu::context_menu(&response, palette, card);
  }
  if card.pinned {
    let inset = if round { 4.0 } else { 8.0 };
    let centre = cover.min + vec2(inset + 12.0, inset + 12.0);
    ui.painter()
      .circle_filled(centre, 12.0, Color32::from_black_alpha(166));
    Icon::Pin.paint(
      ui.painter(),
      Rect::from_center_size(centre, vec2(13.0, 13.0)),
      Color32::WHITE,
    );
  }
  let mut out = Out {
    open: response.clicked() && !menu_took_click(ui.ctx()),
    play: false,
    dropped: false,
    rect: Some(rect),
    drag_started: response.drag_started(),
  };
  // A folder of the music folder is no drop target: a drag resting on it opens nothing.
  if card.kind == CardKind::Folder && crate::egui_ui::local_tree::folder_of(&card.uri).is_none() {
    out.open |= dnd::dwell(ui.ctx(), &response);
  }
  out.dropped = matches!(
    dnd::over(ui, &response, resting, radius, palette, takes_tracks),
    dnd::Over::Drop(_)
  );
  // A Spotify folder has nothing to play; a folder of the music folder has its songs.
  let plays =
    card.kind != CardKind::Folder || crate::egui_ui::local_tree::folder_of(&card.uri).is_some();
  if plays && button_t > 0.01 {
    let (right, bottom) = if round {
      (width * 0.15, width * 0.15)
    } else {
      (10.0, 10.0)
    };
    let button = Rect::from_min_size(
      pos2(
        cover.right() - right - 40.0,
        cover.bottom() - bottom - 40.0 + 4.0 * (1.0 - button_t),
      ),
      vec2(40.0, 40.0),
    );
    out.play = play_button(ui, palette, button, id.with("button"), button_t);
    out.open &= !out.play;
  }
  let text = Rect::from_min_max(
    pos2(rect.left(), cover.bottom() + 9.0 + 2.0 * lift),
    rect.max,
  );
  let mut inner = ui.new_child(
    UiBuilder::new()
      .max_rect(text)
      .layout(Layout::top_down(egui::Align::Min)),
  );
  inner.spacing_mut().item_spacing.y = 0.0;
  inner.add(
    Label::new(
      RichText::new(readable(&card.name))
        .font(style::semibold(look.name_size()))
        .color(palette.text),
    )
    .truncate()
    .selectable(false),
  );
  inner.add(
    Label::new(
      RichText::new(&card.sub)
        .font(style::regular(look.name_size() - 1.6))
        .color(palette.text_2),
    )
    .truncate()
    .selectable(false),
  );
  out
}

/// The card's cover; a folder has none and shows its glyph on the flat fill.
fn cover_art(
  ui: &Ui,
  palette: &Palette,
  covers: &Covers,
  card: &Card,
  rect: Rect,
  (menu_rect, image_menu_on): (Rect, bool),
  radius: f32,
) {
  paint_cover(
    ui,
    palette,
    covers,
    card.image_url.as_deref(),
    Size::Card,
    rect,
    radius,
  );
  // A folder's picture that cannot be shown (broken, too large, still loading) is no picture: the
  // glyph shows and there is nothing to open.
  let drawn = card
    .image_url
    .as_deref()
    .filter(|url| card.kind != CardKind::Folder || covers.get(url, Size::Card).is_some());
  if image_menu_on {
    image_menu(ui, palette, menu_rect, drawn, &card.name);
  }
  if drawn.is_none() {
    let glyph = match card.kind {
      CardKind::Folder => Some(Icon::Folder),
      // The Local files tile: a folder in the accent colour, which tells it from real folders.
      _ if card.uri == super::library::LOCAL_URI => Some(Icon::Folder),
      CardKind::Artist => None,
      // A playlist, album or show whose picture is missing or still not made: a neutral list mark.
      _ => Some(Icon::Lyrics),
    };
    if let Some(icon) = glyph {
      let side = (rect.width() * 0.3).min(48.0);
      icon.paint(
        ui.painter(),
        Rect::from_center_size(rect.center(), vec2(side, side)),
        if card.uri == super::library::LOCAL_URI {
          palette.highlight
        } else {
          palette.text_2
        },
      );
    }
  }
}

/// The round accent play button that fades in on a card.
fn play_button(ui: &mut Ui, palette: &Palette, rect: Rect, id: Id, opacity: f32) -> bool {
  let mut clicked = false;
  let mut inner = ui.new_child(UiBuilder::new().max_rect(rect));
  inner.set_opacity(opacity);
  let response =
    IconButton::new(Icon::Play, rect.width(), 20.0, Tone::Primary).show(&mut inner, palette, id);
  clicked |= response.clicked();
  clicked
}

/// A rounded rectangle filled left to right from `left` to `right` (the mock's 100 degrees is
/// close enough): a mesh of vertical strips, the end strips following the corner arcs.
fn gradient(ui: &Ui, rect: Rect, radius: f32, left: Color32, right: Color32) {
  use eframe::egui::epaint::{Mesh, Vertex, WHITE_UV};
  const STEPS: usize = 24;
  let mut mesh = Mesh::default();
  let top = |x: f32| {
    // How far the rounded corner pulls the edge in at distance `d` from the side.
    let d = x.min(rect.width() - x);
    if d >= radius {
      0.0
    } else {
      radius
        - (radius * radius - (radius - d) * (radius - d))
          .max(0.0)
          .sqrt()
    }
  };
  // Close vertices along the corner arcs, a few coarse ones between.
  let mut xs: Vec<f32> = (0..=6).map(|k| radius * (k as f32 / 6.0).powi(2)).collect();
  xs.extend((1..STEPS).map(|i| radius + (rect.width() - 2.0 * radius) * i as f32 / STEPS as f32));
  xs.extend(
    (0..=6)
      .rev()
      .map(|k| rect.width() - radius * (k as f32 / 6.0).powi(2)),
  );
  xs.sort_by(|a, b| a.total_cmp(b));
  xs.dedup();
  for &x in &xs {
    let colour = mix(left, right, x / rect.width());
    let inset = top(x);
    for y in [rect.top() + inset, rect.bottom() - inset] {
      mesh.vertices.push(Vertex {
        pos: pos2(rect.left() + x, y),
        uv: WHITE_UV,
        color: colour,
      });
    }
  }
  for i in 0..xs.len() as u32 - 1 {
    let a = i * 2;
    mesh.indices.extend([a, a + 1, a + 2, a + 1, a + 3, a + 2]);
  }
  ui.painter().add(eframe::egui::Shape::mesh(mesh));
}

/// A rounded rectangle filled top to bottom from `top` to `bottom`, as a shape to place (the
/// mock's `160deg` drawn straight down): a mesh of horizontal strips whose ends follow the
/// corner arcs.
pub(super) fn gradient_down(rect: Rect, radius: f32, top: Color32, bottom: Color32) -> Shape {
  use eframe::egui::epaint::{Mesh, Vertex, WHITE_UV};
  const STEPS: usize = 24;
  let mut mesh = Mesh::default();
  let inset = |y: f32| {
    let d = y.min(rect.height() - y);
    if d >= radius {
      0.0
    } else {
      radius
        - (radius * radius - (radius - d) * (radius - d))
          .max(0.0)
          .sqrt()
    }
  };
  let mut ys: Vec<f32> = (0..=6).map(|k| radius * (k as f32 / 6.0).powi(2)).collect();
  ys.extend((1..STEPS).map(|i| radius + (rect.height() - 2.0 * radius) * i as f32 / STEPS as f32));
  ys.extend(
    (0..=6)
      .rev()
      .map(|k| rect.height() - radius * (k as f32 / 6.0).powi(2)),
  );
  ys.sort_by(|a, b| a.total_cmp(b));
  ys.dedup();
  for &y in &ys {
    let colour = mix(top, bottom, y / rect.height());
    let side = inset(y);
    for x in [rect.left() + side, rect.right() - side] {
      mesh.vertices.push(Vertex {
        pos: pos2(x, rect.top() + y),
        uv: WHITE_UV,
        color: colour,
      });
    }
  }
  for i in 0..ys.len() as u32 - 1 {
    let a = i * 2;
    mesh.indices.extend([a, a + 1, a + 2, a + 1, a + 3, a + 2]);
  }
  Shape::mesh(mesh)
}

/// The wide card of the made-for-you shelves (`.mcard`): a 72 point cover, name and line, and a
/// play button that shows on hover, on a fill taken from the cover's colours. Its ids hang on the
/// surrounding `Ui`, as a tile's do.
pub fn wide(
  ui: &mut Ui,
  palette: &Palette,
  covers: &Covers,
  card: &Card,
  width: f32,
  glyph: Option<Icon>,
) -> Out {
  const HEIGHT: f32 = 96.0;
  let (rect, _) = ui.allocate_exact_size(vec2(width, HEIGHT), Sense::hover());
  if !ui.is_rect_visible(rect) {
    return Out::default();
  }
  let id = ui.scope_id().with(("wide", &card.uri, &card.name));
  let response = ui.interact(rect, id, Sense::click());
  // The same menu as a tile's. Not on Liked Songs, which is no playlist of the service's.
  let managed = card.uri.starts_with("spotify:") && card.uri != super::library::LIKED_URI;
  if managed {
    super::card_menu::context_menu(&response, palette, card);
  }
  let hovered = ui.rect_contains_pointer(rect);
  let t = ui
    .ctx()
    .animate_bool_with_time(id.with("play"), hovered, 0.12);
  let (left, right) = card
    .image_url
    .as_deref()
    .and_then(|url| covers.palette(url))
    .map_or((palette.raised, palette.raised), |cover| {
      (cover.card_left, cover.card_right)
    });
  gradient(
    ui,
    rect,
    12.0,
    mix(left, Color32::WHITE, 0.04 * t),
    mix(right, Color32::WHITE, 0.04 * t),
  );
  let art = Rect::from_min_size(rect.min + vec2(12.0, 12.0), vec2(72.0, 72.0));
  ui.painter().add(
    Shadow {
      offset: [0, 6],
      blur: 14,
      spread: 0,
      color: Color32::from_black_alpha(140),
    }
    .as_shape(art, 10.0),
  );
  paint_cover(
    ui,
    palette,
    covers,
    card.image_url.as_deref(),
    Size::Thumb,
    art,
    10.0,
  );
  // The card menu lists "Open image" itself.
  if !managed {
    image_menu(ui, palette, art, card.image_url.as_deref(), &card.name);
  }
  if let (None, Some(icon)) = (&card.image_url, glyph) {
    icon.paint(
      ui.painter(),
      Rect::from_center_size(art.center(), vec2(32.0, 32.0)),
      palette.highlight,
    );
  }
  let mut out = Out {
    open: response.clicked() && !menu_took_click(ui.ctx()),
    play: false,
    dropped: false,
    rect: None,
    drag_started: false,
  };
  let button = Rect::from_center_size(
    pos2(rect.right() - 12.0 - 19.0, rect.center().y),
    vec2(38.0, 38.0),
  );
  if t > 0.01 {
    out.play = play_button(ui, palette, button, id.with("button"), t);
    out.open &= !out.play;
  }
  let text = Rect::from_min_max(
    pos2(art.right() + 14.0, rect.top() + 12.0),
    pos2(button.left() - 8.0, rect.bottom() - 12.0),
  );
  let mut inner = ui.new_child(
    UiBuilder::new()
      .max_rect(text)
      .layout(Layout::top_down(egui::Align::Min)),
  );
  inner.spacing_mut().item_spacing.y = 0.0;
  inner.add_space(((text.height() - 40.0) / 2.0).max(0.0));
  inner.add(
    Label::new(
      RichText::new(readable(&card.name))
        .font(style::semibold(14.7))
        .color(palette.text),
    )
    .truncate()
    .selectable(false),
  );
  inner.add(
    Label::new(
      RichText::new(&card.sub)
        .font(style::regular(12.0))
        .color(palette.text_2),
    )
    .truncate()
    .selectable(false),
  );
  out
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_grid_fits_as_many_150_wide_columns_as_the_width_allows_and_stretches_them() {
    // 150 + 16 + 150 = 316 fits two columns; at 315 only one does.
    assert_eq!(Grid::new(316.0, Tile::Grid).columns, 2);
    assert_eq!(Grid::new(315.0, Tile::Grid).columns, 1);
    let grid = Grid::new(900.0, Tile::Grid);
    assert_eq!(grid.columns, 5);
    let used = grid.width * 5.0 + 16.0 * 4.0;
    assert!(
      (used - 900.0).abs() < 0.01,
      "columns fill the width: {used}"
    );
    assert!(grid.width >= 150.0);
  }

  #[test]
  fn a_grid_never_has_zero_columns_and_counts_its_rows() {
    let narrow = Grid::new(40.0, Tile::Grid);
    assert_eq!(narrow.columns, 1);
    assert_eq!(narrow.rows(0), 0);
    let grid = Grid::new(900.0, Tile::Grid);
    assert_eq!(grid.rows(5), 1);
    assert_eq!(grid.rows(6), 2);
  }

  #[test]
  fn the_small_tiles_of_the_recently_played_shelf_are_112_wide_with_14_gaps() {
    let grid = Grid::new(112.0 * 3.0 + 14.0 * 2.0, Tile::Small);
    assert_eq!(grid.columns, 3);
    assert!((grid.width - 112.0).abs() < 0.01);
  }
}
