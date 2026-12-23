//! The Preferences surface of `design/mockup.html` as widgets: the row (`.prow`: a label with a
//! secondary line at the left, one control at the right, a hairline under it) and its controls
//! (the switch `.sw`, the segmented `.seg`, the select `select.sel`, the pill button `.mini-btn`
//! and the text field `.field`). Panels build their pages from these, so a later Preferences page
//! can take them unchanged. Colours come only from the `Palette`.

use crate::egui_ui::style::{self, mix, Palette};
use eframe::egui::{
  self, vec2, Align, Color32, CornerRadius, FontId, Id, Layout, Pos2, Rect, Response, RichText,
  Sense, Stroke, StrokeKind, TextEdit, Ui, UiBuilder,
};

/// `.prow`: `min-height:46px; padding:8px 0`.
pub const ROW_MIN: f32 = 46.0;
const ROW_PAD: f32 = 8.0;
/// `.prow`: `gap:12px`.
const ROW_GAP: f32 = 12.0;
/// Under this width the control moves below its label instead of beside it.
const STACK_BELOW: f32 = 380.0;
const PILL_HEIGHT: f32 = 30.0;

/// How a note under a row's description reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
  Quiet,
  Good,
  Bad,
}

/// One extra line under a row's description (a state, a path).
#[derive(Debug, Clone, PartialEq)]
pub struct Note {
  pub text: String,
  pub tone: Tone,
}

impl Note {
  pub fn new(text: impl Into<String>, tone: Tone) -> Self {
    Note {
      text: text.into(),
      tone,
    }
  }
}

fn tone_colour(palette: &Palette, tone: Tone) -> Color32 {
  match tone {
    Tone::Quiet => palette.text_3,
    Tone::Good => palette.highlight_text,
    Tone::Bad => palette.error,
  }
}

/// The width a row gives its control when it has no natural width: about half the row, never
/// narrower than a button or wider than a four-way segmented control.
#[allow(dead_code)] // rows with no natural width (the Preferences page)
pub fn control_width(row_width: f32) -> f32 {
  (row_width * 0.46).clamp(180.0, 320.0)
}

/// A description line: 14 px x .85 x 1.45 in the mock, about 17 px.
const DESCRIPTION_LINE: f32 = 17.0;
/// The label column keeps at least this much before the control moves below it.
const LABEL_MIN: f32 = 200.0;
/// ...a row with only a name needs just room for the name.
const NAME_MIN: f32 = 110.0;

fn small_text(text: &str, colour: Color32) -> RichText {
  RichText::new(text)
    .font(style::regular(12.0))
    .color(colour)
    .line_height(Some(DESCRIPTION_LINE))
}

/// One row: `name`, a secondary `description`, `notes`, and the control at the right, which is
/// `control_width` wide (its natural width: the label column takes everything else, less the
/// mock's 12 px gap). The control moves below the label in a narrow row. It is laid out right to
/// left in a box as tall as the label block, so it is centred on it; add its parts in reverse
/// order. A row with only a name has its label centred on the control too (`align-items:center`).
pub fn row(
  ui: &mut Ui,
  palette: &Palette,
  name: &str,
  description: &str,
  notes: &[Note],
  control_width: f32,
  control: impl FnOnce(&mut Ui),
) {
  let width = ui.available_width();
  let origin = ui.cursor().min;
  let name_only = description.is_empty() && notes.is_empty();
  let stacked = is_stacked(width, control_width, name_only);
  let label_width = if stacked {
    width
  } else {
    (width - control_width - ROW_GAP).max(80.0)
  };
  let labels =
    ui.allocate_ui_with_layout(vec2(label_width, 0.0), Layout::top_down(Align::Min), |ui| {
      ui.spacing_mut().item_spacing.y = 2.0;
      let name = RichText::new(name)
        .font(style::regular(14.0))
        .color(palette.text);
      if name_only {
        // As tall as the row, so the text sits on the control's centre line.
        ui.allocate_ui_with_layout(
          vec2(label_width, ROW_MIN),
          Layout::left_to_right(Align::Center),
          |ui| ui.label(name),
        );
        return;
      }
      ui.add_space(ROW_PAD);
      ui.label(name);
      if !description.is_empty() {
        ui.label(small_text(description, palette.text_2));
      }
      for note in notes {
        ui.label(small_text(&note.text, tone_colour(palette, note.tone)));
      }
      ui.add_space(ROW_PAD);
    });
  let label_height = labels.response.rect.height();
  // The control's id scope is the row's name, never its place: a text field keeps the focus and a
  // list stays open while the page scrolls or a row above grows.
  let scope = ("prow", name);
  if stacked {
    // Below the label, laid out the same way as beside it: right to left, in a row of its own.
    ui.push_id(scope, |ui| {
      ui.allocate_ui_with_layout(
        vec2(width, PILL_HEIGHT + 8.0),
        Layout::right_to_left(Align::Center),
        control,
      );
    });
  } else {
    let height = label_height.max(ROW_MIN);
    let rect = Rect::from_min_size(
      Pos2::new(origin.x + width - control_width, origin.y),
      vec2(control_width, height),
    );
    let mut child = ui.new_child(
      UiBuilder::new()
        .id_salt(scope)
        .max_rect(rect)
        .layout(Layout::right_to_left(Align::Center)),
    );
    control(&mut child);
    if height > label_height {
      ui.add_space(height - label_height);
    }
  }
  let bottom = ui.cursor().min.y;
  ui.painter().hline(
    origin.x..=origin.x + width,
    bottom + 0.5,
    Stroke::new(1.0, palette.hairline),
  );
  ui.add_space(1.0);
}

/// Whether a row `width` wide with a control `control_width` wide puts the control below.
pub fn is_stacked(width: f32, control_width: f32, name_only: bool) -> bool {
  let label_min = if name_only { NAME_MIN } else { LABEL_MIN };
  width < STACK_BELOW || width - control_width - ROW_GAP < label_min
}

/// The widest control a row `width` wide can hold next to a name and a description without
/// stacking.
pub fn control_room(width: f32) -> f32 {
  width - ROW_GAP - LABEL_MIN
}

/// A quiet raised block (the notice, the startup question): the fill tone, radius 12, padding 14.
pub fn card<R>(ui: &mut Ui, palette: &Palette, add: impl FnOnce(&mut Ui) -> R) -> R {
  egui::Frame::new()
    .fill(palette.raised)
    .corner_radius(CornerRadius::same(12))
    .inner_margin(egui::Margin::same(14))
    .show(ui, |ui| {
      ui.set_width(ui.available_width());
      add(ui)
    })
    .inner
}

/// The width of a pill button with `label`.
pub fn pill_width(ui: &Ui, label: &str) -> f32 {
  ui.painter()
    .layout_no_wrap(label.to_owned(), style::medium(12.9), Color32::WHITE)
    .size()
    .x
    + 24.0
}

/// The width of the segmented control for `options`.
pub fn segmented_width(ui: &Ui, options: &[(String, String)]) -> f32 {
  options
    .iter()
    .map(|(_, label)| {
      ui.painter()
        .layout_no_wrap(label.clone(), style::medium(12.9), Color32::WHITE)
        .size()
        .x
        + 28.0
    })
    .sum::<f32>()
    + 8.0
}

/// The width of the select for `options`: the widest label, the padding and the chevron.
pub fn select_width(ui: &Ui, options: &[(String, String)]) -> f32 {
  options
    .iter()
    .map(|(_, label)| {
      ui.painter()
        .layout_no_wrap(label.clone(), style::regular(13.0), Color32::WHITE)
        .size()
        .x
    })
    .fold(0.0, f32::max)
    + 24.0
    + 12.0
    + 8.0
}

/// The switch's knob at animation step `t` (0 off, 1 on): white when off, the glyph colour of the
/// accent when on. Why: on the light accent track a white knob all but vanishes; `on_accent` is
/// already the readable ink (black or white) for the accent, so a dark accent keeps a white knob.
fn knob_colour(palette: &Palette, t: f32) -> Color32 {
  mix(palette.knob, palette.on_accent, t)
}

/// `.sw`: a 40 by 24 switch. Returns the new value when it was clicked.
#[allow(dead_code)] // the Preferences page takes it
pub fn switch(ui: &mut Ui, palette: &Palette, on: bool, enabled: bool, id: Id) -> Option<bool> {
  let (rect, _) = ui.allocate_exact_size(vec2(40.0, 24.0), Sense::hover());
  let response = ui.interact(
    rect,
    id,
    if enabled {
      Sense::click()
    } else {
      Sense::hover()
    },
  );
  let t = ui.ctx().animate_bool_with_time(id.with("on"), on, 0.16);
  let track = mix(palette.track, palette.accent, t);
  let track = if enabled {
    track
  } else {
    track.gamma_multiply(0.5)
  };
  ui.painter().rect_filled(rect, 12.0, track);
  let knob_x = rect.left() + 12.0 + 16.0 * t;
  ui.painter().circle_filled(
    Pos2::new(knob_x, rect.center().y),
    9.0,
    knob_colour(palette, t),
  );
  (enabled && response.clicked()).then_some(!on)
}

/// `.seg`: a pill of options, the chosen one filled with the primary text colour. Returns the
/// raw value that was clicked when it differs from `current`.
pub fn segmented(
  ui: &mut Ui,
  palette: &Palette,
  options: &[(String, String)],
  current: &str,
  enabled: bool,
  id: Id,
) -> Option<String> {
  segmented_within(ui, palette, options, current, enabled, id, f32::INFINITY)
}

/// The padding each side of a segment's label: the mock's 14, less when the control would not
/// fit in `max_width` (floored at 3 so the labels stay apart).
fn segment_pad(max_width: f32, words: f32, count: usize) -> f32 {
  ((max_width - 8.0 - words) / (2.0 * count.max(1) as f32)).clamp(3.0, 14.0)
}

/// `segmented` that shrinks its padding to fit `max_width`, for a row narrower than the mock's.
pub fn segmented_within(
  ui: &mut Ui,
  palette: &Palette,
  options: &[(String, String)],
  current: &str,
  enabled: bool,
  id: Id,
  max_width: f32,
) -> Option<String> {
  let font = style::medium(12.9);
  let galleys: Vec<_> = options
    .iter()
    .map(|(_, label)| {
      ui.painter()
        .layout_no_wrap(label.clone(), font.clone(), palette.text_2)
    })
    .collect();
  let words: f32 = galleys.iter().map(|g| g.size().x).sum();
  let pad = segment_pad(max_width, words, galleys.len());
  let widths: Vec<f32> = galleys.iter().map(|g| g.size().x + 2.0 * pad).collect();
  let total = widths.iter().sum::<f32>() + 6.0 + 2.0;
  let (rect, _) = ui.allocate_exact_size(vec2(total, PILL_HEIGHT + 8.0), Sense::hover());
  let painter = ui.painter();
  painter.rect(
    rect,
    CornerRadius::same(99),
    palette.raised,
    Stroke::new(1.0, palette.hairline),
    StrokeKind::Inside,
  );
  let mut picked = None;
  let mut x = rect.left() + 4.0;
  for (index, (value, _)) in options.iter().enumerate() {
    let cell = Rect::from_min_size(
      Pos2::new(x, rect.top() + 4.0),
      vec2(widths[index], PILL_HEIGHT),
    );
    x += widths[index];
    let response = ui.interact(
      cell,
      id.with(index),
      if enabled {
        Sense::click()
      } else {
        Sense::hover()
      },
    );
    let chosen = value == current;
    let hover = enabled && response.hovered();
    if chosen {
      let fill = if enabled {
        palette.text
      } else {
        palette.text.gamma_multiply(0.4)
      };
      ui.painter().rect_filled(cell, CornerRadius::same(99), fill);
    }
    let colour = if chosen {
      Color32::BLACK
    } else if hover {
      palette.text
    } else if enabled {
      palette.text_2
    } else {
      palette.text_3
    };
    let galley = ui
      .painter()
      .layout_no_wrap(options[index].1.clone(), font.clone(), colour);
    let at = cell.center() - galley.size() / 2.0;
    ui.painter().galley(at, galley, colour);
    if enabled && response.clicked() && !chosen {
      picked = Some(value.clone());
    }
  }
  picked
}

/// `select.sel`: a pill that opens a list. Returns the raw value chosen when it differs.
pub fn select(
  ui: &mut Ui,
  palette: &Palette,
  options: &[(String, String)],
  current: &str,
  enabled: bool,
  id: Id,
) -> Option<String> {
  let shown = options
    .iter()
    .find(|(value, _)| value == current)
    .map_or(current, |(_, label)| label.as_str());
  let mut picked = None;
  ui.add_enabled_ui(enabled, |ui| {
    ui.visuals_mut().widgets.inactive.corner_radius = CornerRadius::same(99);
    ui.visuals_mut().widgets.hovered.corner_radius = CornerRadius::same(99);
    ui.visuals_mut().widgets.active.corner_radius = CornerRadius::same(99);
    ui.visuals_mut().widgets.open.corner_radius = CornerRadius::same(99);
    ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, palette.hairline);
    ui.spacing_mut().interact_size.y = 34.0;
    ui.spacing_mut().button_padding = vec2(12.0, 6.0);
    let chevron = palette.text_2;
    egui::ComboBox::from_id_salt(id)
      .selected_text(RichText::new(shown).font(style::regular(13.0)))
      .icon(move |ui, rect, _visuals, _open| chevron_down(ui, rect, chevron))
      .show_ui(ui, |ui| {
        for (value, label) in options {
          if ui.selectable_label(value == current, label).clicked() {
            // egui closes the list on a pointer click only; Enter on an entry is a choice too.
            ui.close();
            picked = (value != current).then(|| value.clone());
          }
        }
      });
  });
  picked
}

/// A 12 px stroked chevron centred in `rect` (the mock's select arrow).
fn chevron_down(ui: &Ui, rect: Rect, colour: Color32) {
  let c = rect.center();
  ui.painter().add(egui::Shape::line(
    vec![
      Pos2::new(c.x - 4.5, c.y - 2.0),
      Pos2::new(c.x, c.y + 2.5),
      Pos2::new(c.x + 4.5, c.y - 2.0),
    ],
    Stroke::new(1.6, colour),
  ));
}

/// How a pill button looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pill {
  /// `.mini-btn`: a quiet filled pill.
  Quiet,
  /// The accent-filled call to action.
  Primary,
  /// A red fill for what cannot be undone (a delete's confirm button).
  Danger,
}

/// The fill of [`Pill::Danger`]: a fixed red, because the palette follows the cover's colours and
/// a destructive button must look the same on every page.
const DANGER: Color32 = Color32::from_rgb(0xc9, 0x3b, 0x3b);

/// `.mini-btn`: padding 6 by 12, `fill2`, lighter under the pointer. A disabled one does not click.
pub fn pill_button(
  ui: &mut Ui,
  palette: &Palette,
  label: &str,
  enabled: bool,
  look: Pill,
) -> Response {
  let font: FontId = style::medium(12.9);
  let colour = match (look, enabled) {
    (Pill::Primary, true) => palette.on_accent,
    (Pill::Danger, true) => Color32::WHITE,
    (_, true) => palette.text,
    (_, false) => palette.text_3,
  };
  let galley = ui.painter().layout_no_wrap(label.to_owned(), font, colour);
  let size = vec2(galley.size().x + 24.0, PILL_HEIGHT);
  let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
  let response = ui.interact(
    rect,
    ui.scope_id().with(("pill", label)),
    if enabled {
      Sense::click()
    } else {
      Sense::hover()
    },
  );
  let hover = enabled && response.hovered();
  let fill = match (look, enabled, hover) {
    (_, false, _) => palette.raised,
    (Pill::Primary, true, false) => palette.accent,
    (Pill::Primary, true, true) => mix(palette.accent, Color32::WHITE, 0.1),
    (Pill::Danger, true, false) => DANGER,
    (Pill::Danger, true, true) => mix(DANGER, Color32::WHITE, 0.12),
    (Pill::Quiet, true, false) => palette.raised_hover,
    (Pill::Quiet, true, true) => palette.track,
  };
  ui.painter().rect_filled(rect, CornerRadius::same(99), fill);
  ui.painter()
    .galley(rect.center() - galley.size() / 2.0, galley, colour);
  response
}

/// `.field`: a pill around a text edit. `secret` masks the text. The text lives in `text`, which
/// the caller owns.
pub fn field(
  ui: &mut Ui,
  palette: &Palette,
  text: &mut String,
  hint: &str,
  secret: bool,
  enabled: bool,
  width: f32,
) -> Response {
  let frame = egui::Frame::new()
    .fill(palette.raised)
    .stroke(Stroke::new(1.0, palette.hairline))
    .corner_radius(CornerRadius::same(99))
    .inner_margin(egui::Margin::symmetric(12, 6));
  // A box of the pill's own height, so the row's layout centres the pill, not stretches it.
  ui.allocate_ui_with_layout(
    vec2(width, PILL_HEIGHT),
    Layout::left_to_right(Align::Center),
    |ui| {
      frame
        .show(ui, |ui| {
          ui.spacing_mut().interact_size.y = 18.0;
          // Not the automatic id, which counts the widgets drawn before it.
          let id = ui.scope_id().with(("field", hint));
          ui.add_enabled(
            enabled,
            TextEdit::singleline(text)
              .id(id)
              .password(secret)
              .hint_text(RichText::new(hint).color(palette.text_3))
              .font(style::regular(13.0))
              .text_color(palette.text)
              .frame(egui::Frame::NONE)
              .margin(egui::Margin::ZERO)
              .desired_width((width - 26.0).max(40.0)),
          )
        })
        .inner
    },
  )
  .inner
}

/// How often a busy indicator redraws: slow enough to cost next to nothing, fast enough to read as motion.
const BUSY_FRAME: std::time::Duration = std::time::Duration::from_millis(80);

/// A small busy ring: a three-quarter arc turning once a second. It repaints the window only
/// while it is on screen, 12 times a second, and never otherwise.
pub fn busy(ui: &mut Ui, palette: &Palette, size: f32) {
  let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
  if !ui.is_rect_visible(rect) {
    return;
  }
  let turn = (ui.input(|input| input.time) % 1.0) as f32 * std::f32::consts::TAU;
  let radius = size / 2.0 - 1.5;
  let points: Vec<Pos2> = (0..=18)
    .map(|step| {
      let angle = turn + step as f32 / 18.0 * std::f32::consts::TAU * 0.75;
      rect.center() + vec2(angle.cos(), angle.sin()) * radius
    })
    .collect();
  ui.painter()
    .add(egui::Shape::line(points, Stroke::new(1.8, palette.text_2)));
  ui.ctx().request_repaint_after(BUSY_FRAME);
}

/// A quiet line of running text at the top of a page that says what the page is about.
pub fn intro(ui: &mut Ui, palette: &Palette, text: &str) {
  ui.label(RichText::new(text).size(13.0).color(palette.text_3));
  ui.add_space(6.0);
}

/// A quiet section heading (`.sheet h3`).
pub fn heading(ui: &mut Ui, palette: &Palette, text: &str) {
  heading_after(ui, palette, text, 22.0);
}

/// A heading with `top` points above it: 0 when it is the first thing on a page.
pub fn heading_after(ui: &mut Ui, palette: &Palette, text: &str, top: f32) {
  ui.add_space(top);
  ui.label(
    RichText::new(text)
      .font(style::medium(13.3))
      .color(palette.text_2),
  );
  ui.add_space(2.0);
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_switch_knob_is_white_off_dark_on_a_light_accent_and_white_on_a_dark_one() {
    let light = Palette::NEUTRAL;
    assert_eq!(knob_colour(&light, 0.0), light.knob);
    assert_eq!(knob_colour(&light, 1.0), light.on_accent);
    assert!(style::contrast_ratio(knob_colour(&light, 1.0), light.accent) > 12.0);
    let dark = Palette {
      accent: Color32::from_rgb(30, 40, 90),
      on_accent: Color32::WHITE,
      ..Palette::NEUTRAL
    };
    assert_eq!(knob_colour(&dark, 1.0), Color32::WHITE);
    assert!(style::contrast_ratio(knob_colour(&dark, 1.0), dark.accent) > 7.0);
  }

  fn run_row(description: &str, control_width: f32) -> (Rect, Rect) {
    let ctx = egui::Context::default();
    style::install(&ctx);
    let mut out = None;
    let input = egui::RawInput {
      screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(700.0, 400.0))),
      ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| {
      let before = ui.cursor().min.y;
      ui.set_max_width(640.0);
      let mut control_rect = Rect::NOTHING;
      row(
        ui,
        &Palette::NEUTRAL,
        "Name",
        description,
        &[],
        control_width,
        |ui| {
          control_rect = ui
            .allocate_exact_size(vec2(control_width, 30.0), Sense::hover())
            .0;
        },
      );
      let row_rect =
        Rect::from_min_max(Pos2::new(0.0, before), Pos2::new(640.0, ui.cursor().min.y));
      out = Some((control_rect, row_rect));
    });
    output.textures_delta.clear();
    out.unwrap()
  }

  #[test]
  fn a_row_with_only_a_name_is_46_tall_and_its_control_is_centred_on_it() {
    let (control, row) = run_row("", 200.0);
    assert!((control.center().y - (row.top() + ROW_MIN / 2.0)).abs() < 1.5);
    assert!(row.height() >= ROW_MIN && row.height() < ROW_MIN + 8.0);
  }

  #[test]
  fn a_control_leaves_the_label_column_at_least_the_minimum_and_otherwise_drops_below() {
    assert!(!is_stacked(640.0, 300.0, false));
    assert!(is_stacked(640.0, 440.0, false));
    assert!(is_stacked(340.0, 100.0, false));
    assert!(!is_stacked(640.0, 448.0, true));
  }

  #[test]
  fn the_control_sits_at_the_right_edge_of_the_row() {
    let (control, _) = run_row("A description of the row.", 300.0);
    assert!((control.right() - 640.0).abs() < 0.5);
  }

  #[test]
  fn the_control_gets_under_half_the_row_and_stays_between_a_button_and_a_four_way_choice() {
    assert_eq!(control_width(1000.0), 320.0);
    assert_eq!(control_width(600.0), 600.0 * 0.46);
    assert_eq!(control_width(200.0), 180.0);
  }
}
