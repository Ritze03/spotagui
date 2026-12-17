//! The chrome of the Preferences modal: its tabs, its size on a given window and the tab list.
//! The rows themselves are in `mod.rs`; nothing here knows a setting.

use crate::egui_ui::layout::{SMALL_BELOW_HEIGHT, SMALL_BELOW_WIDTH};
use crate::egui_ui::style::{self, Palette};
use eframe::egui::{
  self, vec2, Align, Color32, CornerRadius, CursorIcon, Layout, Rect, ScrollArea, Sense, Stroke, Ui,
};

/// The modal on a normal window: as wide and tall as this when the window has the room.
pub const WIDTH: f32 = 1000.0;
pub const HEIGHT: f32 = 720.0;
/// The room kept round the modal on a window too small for its full size.
pub const MARGIN: f32 = 24.0;
/// The title bar: "Preferences" and the close button.
pub const HEADER: f32 = 56.0;
/// The category list's width on the full size, and on a narrower modal (so rows do not stack).
pub const COLUMN: f32 = 208.0;
pub const COLUMN_NARROW: f32 = 176.0;
/// A modal at least this wide gets the wide column and the full pane padding.
const ROOMY_FROM: f32 = 900.0;
/// Below this width the categories are a scrolling row under the title instead of a list at the left.
const SIDE_TABS_FROM: f32 = 640.0;
/// The category row of the narrow form.
pub const TAB_ROW: f32 = 52.0;
const TAB_HEIGHT: f32 = 40.0;
/// The page row (sub-tabs) at the top of the pane, and the gap between its tabs.
pub const LEAF_ROW: f32 = 46.0;
const LEAF_GAP: f32 = 22.0;

/// The categories the settings are sorted into, in the order of the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Section {
  #[default]
  Playback,
  Library,
  Appearance,
  Controls,
  System,
}

/// One page of a category: the sub-tab it is shown under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Leaf {
  #[default]
  Engine,
  Sound,
  Sidebar,
  LibraryPage,
  LocalFiles,
  Colours,
  Visualizer,
  Lyrics,
  Keys,
  Storage,
  Sharing,
}

impl Section {
  pub const ALL: [Section; 5] = [
    Section::Playback,
    Section::Library,
    Section::Appearance,
    Section::Controls,
    Section::System,
  ];

  pub fn name(self) -> &'static str {
    match self {
      Section::Playback => "Playback",
      Section::Library => "Library",
      Section::Appearance => "Appearance",
      Section::Controls => "Controls",
      Section::System => "System",
    }
  }

  /// The category's pages in sub-tab order. Adding a page: one `Leaf` entry, one arm here, one
  /// arm in `Leaf::section`/`name` and one in `prefs::leaf_content`.
  pub fn leaves(self) -> &'static [Leaf] {
    match self {
      Section::Playback => &[Leaf::Engine, Leaf::Sound],
      Section::Library => &[Leaf::Sidebar, Leaf::LibraryPage, Leaf::LocalFiles],
      Section::Appearance => &[Leaf::Colours, Leaf::Visualizer, Leaf::Lyrics],
      Section::Controls => &[Leaf::Keys],
      Section::System => &[Leaf::Storage, Leaf::Sharing],
    }
  }
}

impl Leaf {
  pub fn section(self) -> Section {
    match self {
      Leaf::Engine | Leaf::Sound => Section::Playback,
      Leaf::Sidebar | Leaf::LibraryPage | Leaf::LocalFiles => Section::Library,
      Leaf::Colours | Leaf::Visualizer | Leaf::Lyrics => Section::Appearance,
      Leaf::Keys => Section::Controls,
      Leaf::Storage | Leaf::Sharing => Section::System,
    }
  }

  pub fn name(self) -> &'static str {
    match self {
      Leaf::Engine => "Engine",
      Leaf::Sound => "Sound",
      Leaf::Sidebar => "Sidebar",
      Leaf::LibraryPage => "Library page",
      Leaf::LocalFiles => "Local files",
      Leaf::Colours => "Colours",
      Leaf::Visualizer => "Visualizer",
      Leaf::Lyrics => "Lyrics",
      Leaf::Keys => "Keys and scrolling",
      Leaf::Storage => "Storage",
      Leaf::Sharing => "Sharing and about",
    }
  }

  /// Every page, category by category (the tests walk it).
  #[cfg(test)]
  pub fn all() -> impl Iterator<Item = Leaf> {
    Section::ALL
      .into_iter()
      .flat_map(|s| s.leaves().iter().copied())
  }
}

/// Where the modal sits and how its parts are arranged.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Geometry {
  pub rect: Rect,
  /// The small layout: the modal is the whole window, without rounded corners.
  pub full: bool,
  /// The tabs are a list at the left (else a row under the title).
  pub side_tabs: bool,
  /// The category list's width.
  pub column: f32,
  /// The pane's padding from its edge.
  pub pad: f32,
}

/// The modal on a window of `screen`: 1000 x 720 centred, shrinking with a margin on a smaller
/// window, the whole window on the small layout.
pub fn geometry(screen: Rect) -> Geometry {
  let full = screen.width() < SMALL_BELOW_WIDTH || screen.height() < SMALL_BELOW_HEIGHT;
  let rect = if full {
    screen
  } else {
    let size = vec2(
      WIDTH.min(screen.width() - 2.0 * MARGIN),
      HEIGHT.min(screen.height() - 2.0 * MARGIN),
    );
    Rect::from_center_size(screen.center(), size)
  };
  let side_tabs = rect.width() >= SIDE_TABS_FROM;
  let roomy = rect.width() >= ROOMY_FROM;
  Geometry {
    rect,
    full,
    side_tabs,
    column: if roomy { COLUMN } else { COLUMN_NARROW },
    pad: if roomy {
      32.0
    } else if side_tabs {
      24.0
    } else {
      16.0
    },
  }
}

impl Geometry {
  /// The height of the part below the title (and the narrow form's tab row).
  pub fn body_height(&self) -> f32 {
    let row = if self.side_tabs { 0.0 } else { TAB_ROW + 1.0 };
    self.rect.height() - HEADER - 1.0 - row
  }
}

/// One tab's button: `width` wide, picked or not. True when clicked.
fn tab_button(
  ui: &mut Ui,
  palette: &Palette,
  name: &str,
  picked: bool,
  width: f32,
  height: f32,
) -> bool {
  let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
  let response = response.on_hover_cursor(CursorIcon::PointingHand);
  let fill = if picked {
    palette.raised_hover
  } else if response.hovered() {
    palette.raised
  } else {
    Color32::TRANSPARENT
  };
  ui.painter().rect_filled(rect, CornerRadius::same(8), fill);
  ui.painter().text(
    egui::pos2(rect.left() + 14.0, rect.center().y),
    egui::Align2::LEFT_CENTER,
    name,
    if picked {
      style::semibold(14.0)
    } else {
      style::medium(14.0)
    },
    if picked { palette.text } else { palette.text_2 },
  );
  response.clicked()
}

/// The tabs as a list (the wide form). Returns the one clicked.
pub fn tab_list(ui: &mut Ui, palette: &Palette, current: Section, column: f32) -> Option<Section> {
  let mut clicked = None;
  ui.spacing_mut().item_spacing.y = 2.0;
  ui.add_space(12.0);
  for tab in Section::ALL {
    ui.horizontal(|ui| {
      ui.add_space(10.0);
      if tab_button(
        ui,
        palette,
        tab.name(),
        tab == current,
        column - 20.0,
        TAB_HEIGHT,
      ) {
        clicked = Some(tab);
      }
    });
  }
  clicked
}

/// The tabs as a row that scrolls sideways (the narrow form). Returns the one clicked.
pub fn tab_row(ui: &mut Ui, palette: &Palette, current: Section, width: f32) -> Option<Section> {
  let mut clicked = None;
  ui.allocate_ui_with_layout(
    vec2(width, TAB_ROW),
    Layout::left_to_right(Align::Center),
    |ui| {
      ScrollArea::horizontal()
        .id_salt("prefs-tab-row")
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .auto_shrink([false, false])
        .show(ui, |ui| {
          ui.horizontal_centered(|ui| {
            ui.add_space(12.0);
            for tab in Section::ALL {
              let text_width = ui
                .painter()
                .layout_no_wrap(tab.name().to_owned(), style::semibold(14.0), Color32::WHITE)
                .size()
                .x;
              if tab_button(
                ui,
                palette,
                tab.name(),
                tab == current,
                text_width + 28.0,
                34.0,
              ) {
                clicked = Some(tab);
              }
            }
            ui.add_space(12.0);
          });
        });
    },
  );
  clicked
}

/// The page row at the top of the pane: text-only sub-tabs, the picked one underlined in the text
/// colour, a hairline under the row. It scrolls sideways when the pane is too narrow. `pad` is
/// the pane's padding; returns the page clicked.
pub fn leaf_row(
  ui: &mut Ui,
  palette: &Palette,
  section: Section,
  current: Leaf,
  width: f32,
  pad: f32,
) -> Option<Leaf> {
  let mut clicked = None;
  ui.allocate_ui_with_layout(
    vec2(width, LEAF_ROW + 1.0),
    Layout::top_down(Align::Min),
    |ui| {
      ui.allocate_ui_with_layout(
        vec2(width, LEAF_ROW),
        Layout::left_to_right(Align::Center),
        |ui| {
          ScrollArea::horizontal()
            .id_salt("prefs-leaf-row")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .auto_shrink([false, false])
            .show(ui, |ui| {
              ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.add_space(pad);
                for (i, leaf) in section.leaves().iter().enumerate() {
                  if i > 0 {
                    ui.add_space(LEAF_GAP);
                  }
                  let picked = *leaf == current;
                  let font = if picked {
                    style::semibold(14.0)
                  } else {
                    style::medium(14.0)
                  };
                  let text_width = ui
                    .painter()
                    .layout_no_wrap(
                      leaf.name().to_owned(),
                      style::semibold(14.0),
                      Color32::WHITE,
                    )
                    .size()
                    .x;
                  let (rect, response) =
                    ui.allocate_exact_size(vec2(text_width, LEAF_ROW), Sense::click());
                  let response = response.on_hover_cursor(CursorIcon::PointingHand);
                  let colour = if picked || response.hovered() {
                    palette.text
                  } else {
                    palette.text_2
                  };
                  ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    leaf.name(),
                    font,
                    colour,
                  );
                  if picked {
                    ui.painter().hline(
                      rect.x_range(),
                      rect.bottom() - 1.0,
                      Stroke::new(2.0, palette.text),
                    );
                  }
                  if response.clicked() {
                    clicked = Some(*leaf);
                  }
                }
                ui.add_space(pad);
              });
            });
        },
      );
      let (line, _) = ui.allocate_exact_size(vec2(width, 1.0), Sense::hover());
      ui.painter().hline(
        (line.left() + pad)..=(line.right() - pad),
        line.center().y,
        Stroke::new(1.0, palette.hairline),
      );
    },
  );
  clicked
}

/// The id of a page's scroll area: one each, so a page keeps its place while another is shown.
pub fn scroll_id(leaf: Leaf) -> (&'static str, &'static str) {
  ("prefs-scroll", leaf.name())
}

#[cfg(test)]
mod tests {
  use super::*;
  use eframe::egui::pos2;

  fn screen(w: f32, h: f32) -> Rect {
    Rect::from_min_size(pos2(0.0, 0.0), vec2(w, h))
  }

  #[test]
  fn on_a_normal_window_the_modal_is_1000_by_720_and_centred() {
    let g = geometry(screen(1280.0, 860.0));
    assert_eq!(g.rect.size(), vec2(1000.0, 720.0));
    assert_eq!(g.rect.center(), pos2(640.0, 430.0));
    assert!(!g.full && g.side_tabs);
    assert_eq!((g.column, g.pad), (208.0, 32.0));
  }

  #[test]
  fn on_a_smaller_normal_window_it_shrinks_and_keeps_a_margin_all_round() {
    let g = geometry(screen(704.0, 464.0));
    assert_eq!(g.rect.size(), vec2(704.0 - 48.0, 464.0 - 48.0));
    assert!(!g.full && g.side_tabs);
    assert_eq!((g.column, g.pad), (176.0, 24.0));
    // A little narrower, still a normal window: the tabs move to a row.
    let g = geometry(screen(680.0, 600.0));
    assert!(!g.full && !g.side_tabs);
    assert_eq!(g.pad, 16.0);
  }

  #[test]
  fn on_the_small_layout_it_is_the_whole_window_with_the_tabs_in_a_row() {
    let g = geometry(screen(360.0, 640.0));
    assert!(g.full && !g.side_tabs);
    assert_eq!(g.rect, screen(360.0, 640.0));
    assert!(
      geometry(screen(900.0, 420.0)).full,
      "short windows are small too"
    );
  }

  #[test]
  fn the_body_is_the_modal_less_the_title_and_the_narrow_forms_tab_row() {
    let wide = geometry(screen(1280.0, 860.0));
    assert_eq!(wide.body_height(), 720.0 - HEADER - 1.0);
    let narrow = geometry(screen(360.0, 640.0));
    assert_eq!(narrow.body_height(), 640.0 - HEADER - 1.0 - TAB_ROW - 1.0);
  }
}
