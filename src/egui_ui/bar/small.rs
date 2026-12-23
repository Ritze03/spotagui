//! The small "MP3 player" layout (the mock's `.app.small`). It has two screens: the player, in
//! this file, and the content area (the pages), which the shell draws with this file's
//! now-playing strip under it. The player is one column: the Search and Browse row, the cover,
//! the title and artists with the like button, the progress bar, the transport, the volume row
//! and, when the window is tall enough, the Queue | History list under it. It is built from the
//! bottom bar's own parts (transport, scrubber, volume, device popup, like button) and the left
//! column's cover and list, so the controls cannot differ from the normal layout's. A short
//! window shrinks the cover first, then drops the list, then hides the cover, so the controls
//! always stay reachable.

use super::centre::{scrubber, spread_gap, transport_row, SMALL_BUTTONS};
use super::left::{heart, natural_width, text, HEART_WIDTH, TEXT_BLOCK};
use super::{cell, devices, right, volume_slider, Pick, State};
use crate::core::action::Action;
use crate::egui_ui::cache::{Covers, Size};
use crate::egui_ui::keys::Cmd;
use crate::egui_ui::link::Command;
use crate::egui_ui::model::Snapshot;
use crate::egui_ui::now;
use crate::egui_ui::style::{self, mix, Palette};
use crate::egui_ui::widgets::{cover, Icon, IconButton, Tone};
use eframe::egui::{
  self, pos2, vec2, Align, Align2, CornerRadius, Id, Layout, Rect, RichText, Sense, Stroke, Ui,
  UiBuilder, Vec2,
};
use std::time::Instant;

/// A window wider than this keeps a column of this width in the middle.
const MAX_WIDTH: f32 = 480.0;
const GAP: f32 = 12.0;
/// The gap between the progress bar and the transport, and the transport and the volume row.
const TIGHT: f32 = 8.0;
/// The mock's `.stopbar`: the Search pill and the Browse button, 40 high, 8 apart.
const TOP_ROW: f32 = 40.0;
const TOP_GAP: f32 = 8.0;
const BROWSE_PAD: f32 = 16.0;
const SCRUB_ROW: f32 = 16.0;
const ICON_BUTTON: f32 = 34.0;
/// The mock's small `#devBtn`.
const DEVICE_BUTTON: f32 = 44.0;
const VOLUME_ROW: f32 = DEVICE_BUTTON;
const MUTE_WIDTH: f32 = 28.0;
const ROW_GAP: f32 = 4.0;
/// The mock's `.zl .title` of 1.2em.
const TITLE_SIZE: f32 = 16.8;
const HEART_GAP: f32 = 4.0;
/// The mock's `min(100%, 200px)`: the cover's edge when the list is shown under it.
const COVER_WITH_LIST: f32 = 200.0;
/// The cover shrinks to this before the list is dropped for it, and is hidden below `COVER_MIN`.
const COVER_BEFORE_LIST: f32 = 120.0;
const COVER_MIN: f32 = 56.0;
const LIST_MIN: f32 = 110.0;
/// One line for the engine's status message or error.
const NOTICE_ROW: f32 = 20.0;
/// A restored (stale) playback dims the controls until the engine answers.
const STALE_OPACITY: f32 = 0.7;
/// The mock's `.npstrip`.
pub const STRIP_HEIGHT: f32 = 52.0;

/// Everything of the column but the cover, the notice and the list.
const CONTROLS: f32 =
  TOP_ROW + GAP + TEXT_BLOCK + GAP + SCRUB_ROW + TIGHT + SMALL_BUTTONS.1 + TIGHT + VOLUME_ROW;

/// How the column's height is shared; `0.0` means not shown.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plan {
  pub cover: f32,
  pub list: f32,
}

/// The cover's edge and the list's height for a column `width` wide and `height` high, with a
/// line of room kept for a notice when there is one.
pub fn plan(width: f32, height: f32, notice: bool) -> Plan {
  let notice = if notice { NOTICE_ROW } else { 0.0 };
  let room = (height - CONTROLS - GAP - notice).max(0.0);
  let with_list = (room - LIST_MIN - GAP).min(width).min(COVER_WITH_LIST);
  let (cover, list) = if with_list >= COVER_BEFORE_LIST {
    (with_list, room - with_list - GAP)
  } else {
    (room.min(width), 0.0)
  };
  Plan {
    cover: if cover < COVER_MIN {
      0.0
    } else {
      cover.floor()
    },
    list: list.max(0.0),
  }
}

#[allow(clippy::too_many_arguments)]
pub fn show(
  ui: &mut Ui,
  view: &Snapshot,
  bar: &mut State,
  column: &mut now::State,
  covers: &Covers,
  palette: &Palette,
  order: crate::egui_ui::pages::Order,
  at: Instant,
) -> Vec<Command> {
  let mut commands = Vec::new();
  crate::egui_ui::style::sync_scroll(ui.ctx());
  let size = ui.available_size();
  let width = size.x.min(MAX_WIDTH);
  // What the engine says is the window's toast, not a line here.
  let plan = plan(width, size.y, false);
  ui.spacing_mut().item_spacing = Vec2::ZERO;
  ui.vertical_centered(|ui| {
    ui.allocate_ui_with_layout(vec2(width, size.y), Layout::top_down(Align::Min), |ui| {
      ui.spacing_mut().item_spacing = Vec2::ZERO;
      top_row(ui, bar, palette, width);
      ui.add_space(GAP);
      ui.scope(|ui| {
        if view.stale.playback {
          ui.multiply_opacity(STALE_OPACITY);
        }
        player(
          ui,
          view,
          bar,
          covers,
          palette,
          width,
          plan,
          at,
          &mut commands,
        );
      });
      if plan.list > 0.0 {
        ui.add_space(GAP);
        ui.allocate_ui_with_layout(vec2(width, plan.list), Layout::top_down(Align::Min), |ui| {
          now::queue_and_history(
            ui,
            view,
            column,
            covers,
            palette,
            Some(order),
            true,
            &mut commands,
          )
        });
      }
    });
  });
  commands
}

/// The mock's `.stopbar`: a Search pill that takes the room and a Browse button.
fn top_row(ui: &mut Ui, bar: &mut State, palette: &Palette, width: f32) {
  let browse_font = style::semibold(14.0);
  let browse_text = ui
    .painter()
    .layout_no_wrap("Browse".to_owned(), browse_font.clone(), palette.text)
    .size()
    .x;
  let browse = browse_text + 2.0 * BROWSE_PAD;
  cell(
    ui,
    vec2(width, TOP_ROW),
    Layout::left_to_right(Align::Center),
    true,
    |ui| {
      let (rect, _) = ui.allocate_exact_size(
        vec2((width - browse - TOP_GAP).max(0.0), TOP_ROW),
        Sense::hover(),
      );
      let search = ui.interact(rect, Id::unique("small-search"), Sense::click());
      let lit = mix(palette.raised, palette.raised_hover, hover_t(ui, &search));
      let painter = ui.painter();
      painter.rect(
        rect,
        CornerRadius::same(99),
        lit,
        Stroke::new(1.0, palette.hairline),
        egui::StrokeKind::Inside,
      );
      Icon::Search.paint(
        painter,
        Rect::from_center_size(
          pos2(rect.left() + 14.0 + 8.5, rect.center().y),
          vec2(17.0, 17.0),
        ),
        palette.text_2,
      );
      painter.text(
        pos2(rect.left() + 14.0 + 17.0 + 8.0, rect.center().y),
        Align2::LEFT_CENTER,
        "Search",
        style::regular(14.0),
        palette.text_2,
      );
      if search.on_hover_text("Search (/)").clicked() {
        bar.asked.push(Cmd::FocusSearch);
      }
      ui.add_space(TOP_GAP);
      let (rect, _) = ui.allocate_exact_size(vec2(browse, TOP_ROW), Sense::hover());
      let button = ui.interact(rect, Id::unique("small-browse"), Sense::click());
      let lit = mix(palette.raised, palette.raised_hover, hover_t(ui, &button));
      ui.painter().rect_filled(rect, CornerRadius::same(99), lit);
      ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        "Browse",
        browse_font,
        palette.text,
      );
      if button.on_hover_text("Browse your library").clicked() {
        bar.pick = Some(Pick::Browse);
      }
    },
  );
}

/// The hover fade of a hand-painted button.
fn hover_t(ui: &Ui, response: &egui::Response) -> f32 {
  ui.ctx()
    .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.12)
}

#[allow(clippy::too_many_arguments)]
fn player(
  ui: &mut Ui,
  view: &Snapshot,
  bar: &mut State,
  covers: &Covers,
  palette: &Palette,
  width: f32,
  plan: Plan,
  at: Instant,
  commands: &mut Vec<Command>,
) {
  if plan.cover > 0.0 {
    ui.vertical_centered(|ui| {
      now::cover(
        ui,
        view,
        covers,
        palette,
        plan.cover,
        now::playing::Out {
          commands,
          opens: &mut bar.opens,
        },
      );
    });
    ui.add_space(GAP);
  }
  // The title block with the like button right after it (the mock's `.zl`).
  cell(
    ui,
    vec2(width, TEXT_BLOCK),
    Layout::left_to_right(Align::Center),
    true,
    |ui| {
      let room = (width - HEART_WIDTH - HEART_GAP).max(0.0);
      let own = natural_width(ui, view, TITLE_SIZE) + 2.0;
      text(
        ui,
        view,
        palette,
        own.min(room),
        TITLE_SIZE,
        now::playing::Out {
          commands,
          opens: &mut bar.opens,
        },
      );
      ui.add_space(HEART_GAP);
      heart(ui, view, bar, palette, at, commands);
    },
  );
  ui.add_space(GAP);
  cell(
    ui,
    vec2(width, SCRUB_ROW),
    Layout::left_to_right(Align::Center),
    false,
    |ui| scrubber(ui, view, bar, palette, at, commands),
  );
  ui.add_space(TIGHT);
  let (row, _) = ui.allocate_exact_size(vec2(width, SMALL_BUTTONS.1), Sense::hover());
  let mut transport = ui.new_child(
    UiBuilder::new()
      .max_rect(row)
      .layout(Layout::left_to_right(Align::Center)),
  );
  transport.spacing_mut().item_spacing.x = spread_gap(width, SMALL_BUTTONS);
  transport_row(&mut transport, view, palette, SMALL_BUTTONS, commands);
  ui.add_space(TIGHT);
  cell(
    ui,
    vec2(width, VOLUME_ROW),
    Layout::left_to_right(Align::Center),
    true,
    |ui| volume_row(ui, view, bar, palette, width, at, commands),
  );
}

/// The speaker, the volume slider filling the row, the device button and the fullscreen button.
fn volume_row(
  ui: &mut Ui,
  view: &Snapshot,
  bar: &mut State,
  palette: &Palette,
  width: f32,
  at: Instant,
  commands: &mut Vec<Command>,
) {
  let level = bar.volume.shown(view.playback.volume_percent, at);
  right::mute(ui, bar, level, palette, at, commands);
  ui.add_space(ROW_GAP);
  let slider = width - MUTE_WIDTH - DEVICE_BUTTON - 2.0 * ICON_BUTTON - 4.0 * ROW_GAP;
  volume_slider(
    ui,
    &mut bar.volume,
    level,
    slider.max(0.0),
    palette,
    Id::unique("bar-volume"),
    at,
    commands,
  );
  ui.add_space(ROW_GAP);
  super::dj::button(ui, view, palette, ICON_BUTTON, commands);
  devices::button(
    ui,
    view,
    &mut bar.devices,
    &mut bar.volume,
    palette,
    at,
    DEVICE_BUTTON,
    commands,
  );
  let fullscreen = IconButton::new(Icon::Expand, ICON_BUTTON, 20.0, Tone::Plain)
    .show(ui, palette, Id::unique("bar-fullscreen"))
    .on_hover_text("Fullscreen view (A)");
  if fullscreen.clicked() {
    bar.asked.push(Cmd::Fullscreen);
  }
}

/// The mock's `.npstrip`, under the content screen: the cover, the title and artists, play/pause
/// and next. A click on the strip itself (not on its buttons) goes back to the player.
pub fn strip(
  ui: &mut Ui,
  view: &Snapshot,
  bar: &mut State,
  covers: &Covers,
  palette: &Palette,
) -> Vec<Command> {
  const BUTTON: f32 = 34.0;
  let mut commands = Vec::new();
  let item = view.playback.item.as_ref();
  let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), STRIP_HEIGHT), Sense::hover());
  let buttons = 2.0 * BUTTON + 8.0;
  let main = Rect::from_min_max(
    rect.min,
    pos2((rect.right() - buttons).max(rect.left()), rect.bottom()),
  );
  // A tap goes back to the player (so the cover does not open the album here); a right click
  // opens the playing track's song menu.
  let response = ui
    .interact(main, Id::unique("small-strip"), Sense::click())
    .on_hover_text("Back to the player");
  if response.clicked() {
    bar.pick = Some(Pick::Player);
  }
  if view.playback.item.is_some() {
    now::playing::song_menu(
      &response,
      view,
      palette,
      now::playing::Out {
        commands: &mut commands,
        opens: &mut bar.opens,
      },
    );
  }
  let mut row = ui.new_child(
    UiBuilder::new()
      .max_rect(rect)
      .layout(Layout::left_to_right(Align::Center)),
  );
  row.set_clip_rect(rect.intersect(ui.clip_rect()));
  row.spacing_mut().item_spacing = Vec2::ZERO;
  row.add_space(6.0);
  cover(
    &mut row,
    palette,
    covers,
    item.and_then(|item| item.image_url.as_deref()),
    Size::Thumb,
    36.0,
    8.0,
    false,
  );
  row.add_space(10.0);
  let text_width = (row.available_width() - buttons).max(0.0);
  row.allocate_ui_with_layout(vec2(text_width, 36.0), Layout::top_down(Align::Min), |ui| {
    // The block keeps its width under a short title, so the buttons stay at the right edge.
    ui.set_min_width(text_width);
    ui.spacing_mut().item_spacing.y = 0.0;
    let (title, artists) = match item {
      Some(item) => (item.title.clone(), item.artists.join(", ")),
      None => ("Nothing playing".to_owned(), String::new()),
    };
    ui.add(
      egui::Label::new(
        RichText::new(title)
          .font(style::semibold(13.5))
          .color(palette.text),
      )
      .truncate()
      .selectable(false),
    );
    ui.add(
      egui::Label::new(
        RichText::new(artists)
          .font(style::regular(12.0))
          .color(palette.text_2),
      )
      .truncate()
      .selectable(false),
    );
  });
  let (icon, tip) = if view.is_playing() {
    (Icon::Pause, "Pause")
  } else {
    (Icon::Play, "Play")
  };
  let play = IconButton::new(icon, BUTTON, 18.0, Tone::Primary)
    .show(&mut row, palette, Id::unique("strip-play"))
    .on_hover_text(tip);
  if play.clicked() {
    commands.push(Command::act(Action::TogglePlayback));
  }
  row.add_space(4.0);
  let next = IconButton::new(Icon::Next, BUTTON, 18.0, Tone::Plain)
    .show(&mut row, palette, Id::unique("strip-next"))
    .on_hover_text("Next");
  if next.clicked() {
    commands.push(Command::act(Action::NextTrack));
  }
  commands
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_tall_window_shows_a_cover_of_at_most_200_and_gives_the_rest_to_the_list() {
    let tall = plan(328.0, 700.0, false);
    assert_eq!(tall.cover, 200.0);
    assert!(tall.list >= LIST_MIN, "{tall:?}");
    let taller = plan(328.0, 900.0, false);
    assert_eq!(taller.cover, 200.0);
    assert!(taller.list > tall.list);
  }

  #[test]
  fn a_shorter_window_shrinks_the_cover_before_the_list_goes() {
    let a = plan(328.0, 536.0, false);
    assert!(a.cover < 200.0 && a.cover >= COVER_BEFORE_LIST, "{a:?}");
    assert!(a.list >= LIST_MIN, "{a:?}");
  }

  #[test]
  fn a_short_window_drops_the_list_and_the_cover_takes_the_room_up_to_the_width() {
    let a = plan(328.0, 440.0, false);
    assert_eq!(a.list, 0.0);
    assert!(a.cover > 0.0 && a.cover <= 328.0, "{a:?}");
    let wide = plan(480.0, 410.0, false);
    assert_eq!(wide.list, 0.0);
    assert_eq!(wide.cover, 410.0 - CONTROLS - GAP);
  }

  #[test]
  fn a_very_short_window_hides_the_cover_and_keeps_the_controls() {
    let a = plan(328.0, CONTROLS + 40.0, false);
    assert_eq!(
      a,
      Plan {
        cover: 0.0,
        list: 0.0
      }
    );
    assert_eq!(plan(328.0, 10.0, true).cover, 0.0);
  }

  #[test]
  fn the_cover_never_exceeds_the_column_or_the_room() {
    for notice in [false, true] {
      for height in (300..1200).step_by(7) {
        for width in [288.0, 328.0, 480.0] {
          let p = plan(width, height as f32, notice);
          let used = CONTROLS + if notice { NOTICE_ROW } else { 0.0 };
          assert!(p.cover <= width, "{width}x{height}: {p:?}");
          assert!(
            p.cover + p.list + used <= height as f32 + 0.01 || p.cover == 0.0,
            "{width}x{height}: {p:?}"
          );
        }
      }
    }
  }

  #[test]
  fn a_notice_takes_one_line_from_the_list_or_the_cover() {
    let without = plan(328.0, 700.0, false);
    let with = plan(328.0, 700.0, true);
    assert_eq!(without.cover, with.cover);
    assert_eq!(without.list - with.list, NOTICE_ROW);
  }
}
