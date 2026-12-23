//! The lyrics sync button (the mock's `#syncBtn`) and its menu (`.syncpop`): one icon-only round
//! button in the page's bottom right that opens a small menu with what the state is, the follow
//! switch and the timing offset. Nothing is written here: the page is told what was asked.

use super::timing::{nudged, offset_text};
use crate::egui_ui::style::{self, mix, Palette};
use crate::egui_ui::widgets::{prefs, Icon, IconButton, Tone};
use eframe::egui::epaint::Shadow;
use eframe::egui::{
  self, vec2, Align, Align2, Color32, CornerRadius, Frame, Id, Layout, Popup, PopupCloseBehavior,
  RectAlign, RichText, Sense, Stroke, Ui,
};

/// One step of the offset: half a second.
pub const STEP_MS: i64 = 500;
const BUTTON: f32 = 36.0;
const WIDTH: f32 = 280.0;
const MARGIN: f32 = 12.0;
const ROW: f32 = 38.0;

/// What the menu or the button changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
  Follow(bool),
  Offset(i64),
}

/// What the button and the menu say about the timing.
pub struct Props {
  pub follow: bool,
  pub offset_ms: i64,
  /// The lyrics carry the time of each word, not only of each line.
  pub by_words: bool,
}

impl Props {
  /// The menu's last line: how finely the lyrics are timed.
  pub fn source(&self) -> &'static str {
    if self.by_words {
      "Lyrics: word-synced"
    } else {
      "Lyrics: line-synced"
    }
  }

  /// The state line: `Paused`, `Offset +0.5 s` or `Synced`.
  pub fn state(&self) -> String {
    if !self.follow {
      "Paused".to_owned()
    } else if self.offset_ms != 0 {
      format!("Offset {}", offset_text(self.offset_ms))
    } else {
      "Synced".to_owned()
    }
  }

  /// The button's tooltip and label (`Lyrics timing: …`).
  pub fn tooltip(&self) -> String {
    let what = if !self.follow {
      "paused, press F to resume".to_owned()
    } else if self.offset_ms != 0 {
      format!("offset {}", offset_text(self.offset_ms))
    } else {
      "synced".to_owned()
    };
    format!("Lyrics timing: {what}")
  }
}

/// The button, with its menu above it. Add it to a box that places it in the corner.
pub fn show(ui: &mut Ui, palette: &Palette, props: &Props) -> Vec<Ask> {
  let mut asks = Vec::new();
  let id = Id::unique("lyrics-sync");
  let (rect, _) = ui.allocate_exact_size(vec2(BUTTON, BUTTON), Sense::hover());
  let response = ui.interact(rect, id, Sense::click());
  let open = Popup::is_id_open(ui.ctx(), id.with("popup"));
  let hover = ui
    .ctx()
    .animate_bool_with_time(id.with("hover"), response.hovered() || open, 0.12);
  paint_button(ui, palette, rect, hover, props);
  // The button sits at the bottom of the page: its tooltip goes above it, not over the bar.
  if !open && eframe::egui::Tooltip::should_show_tooltip(&response, false) {
    eframe::egui::Popup::from_response(&response)
      .kind(eframe::egui::PopupKind::Tooltip)
      .align(RectAlign::TOP_END)
      .gap(4.0)
      .show(|ui| {
        ui.label(props.tooltip());
      });
  }
  let frame = Frame::new()
    .fill(palette.popup)
    .stroke(Stroke::new(1.0, palette.hairline))
    .corner_radius(12.0)
    .inner_margin(MARGIN)
    .shadow(Shadow {
      offset: [0, 24],
      blur: 50,
      spread: 0,
      color: Color32::from_black_alpha(204),
    });
  Popup::from_toggle_button_response(&response)
    .align(RectAlign::TOP_END)
    .gap(8.0)
    .width(WIDTH)
    .frame(frame)
    .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
    .show(|ui| {
      // The mock's 280 is the border box: 1 border and 12 padding on each side.
      ui.set_width(WIDTH - 2.0 * (MARGIN + 1.0));
      ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
      menu(ui, palette, props, &mut asks);
    });
  asks
}

/// `#syncBtn`: a dark disc with the clock; a dot when an offset is set; a ring in the highlight
/// while following is paused.
fn paint_button(ui: &Ui, palette: &Palette, rect: egui::Rect, hover: f32, props: &Props) {
  let painter = ui.painter();
  // `#000000a0`, `#000000d0` when hovered or open.
  let alpha = 0xa0 as f32 + (0xd0 - 0xa0) as f32 * hover;
  painter.circle_filled(
    rect.center(),
    BUTTON / 2.0,
    Color32::from_black_alpha(alpha as u8),
  );
  let glyph = if props.follow {
    mix(palette.text_2, palette.text, hover)
  } else {
    palette.highlight_text
  };
  Icon::Clock.paint(
    painter,
    egui::Rect::from_center_size(rect.center(), vec2(20.0, 20.0)),
    glyph,
  );
  if !props.follow {
    painter.circle_stroke(
      rect.center(),
      BUTTON / 2.0 - 0.75,
      Stroke::new(1.5, palette.highlight),
    );
  }
  if props.offset_ms != 0 {
    let dot = rect.right_top() + vec2(-10.0, 10.0);
    painter.circle_filled(dot, 6.0, Color32::from_rgb(0x0c, 0x0d, 0x10));
    painter.circle_filled(dot, 4.0, palette.accent);
  }
}

fn menu(ui: &mut Ui, palette: &Palette, props: &Props, asks: &mut Vec<Ask>) {
  // `.sp-state`: 600 weight, a hairline under it.
  ui.label(
    RichText::new(props.state())
      .font(style::semibold(14.0))
      .color(palette.text),
  );
  ui.add_space(6.0);
  let line = ui.available_rect_before_wrap();
  ui.painter().hline(
    line.x_range(),
    ui.cursor().top() + 0.5,
    Stroke::new(1.0, palette.hairline),
  );
  ui.add_space(5.0);
  row(ui, "Follow playback", palette, |ui| {
    if let Some(on) = prefs::switch(ui, palette, props.follow, true, Id::unique("lyrics-follow")) {
      asks.push(Ask::Follow(on));
    }
  });
  row(ui, "Timing offset", palette, |ui| {
    // Added right to left: Reset, then +, the value, −.
    // Its slot is always kept, so the other controls stay where they are.
    if reset_link(ui, palette, props.offset_ms != 0) {
      asks.push(Ask::Offset(0));
    }
    let step = |ui: &mut Ui, icon: Icon, name: &'static str| {
      IconButton::new(icon, 28.0, 17.0, Tone::Plain)
        .show(ui, palette, Id::unique(("lyrics-offset", name)))
        .on_hover_text(if icon == Icon::Plus {
          "Lyrics later by half a second"
        } else {
          "Lyrics earlier by half a second"
        })
        .clicked()
    };
    if step(ui, Icon::Plus, "later") {
      asks.push(Ask::Offset(nudged(props.offset_ms, STEP_MS)));
    }
    let (value, _) = ui.allocate_exact_size(vec2(3.8 * 14.0, 28.0), Sense::hover());
    ui.painter().text(
      value.center(),
      Align2::CENTER_CENTER,
      offset_text(props.offset_ms),
      style::semibold(14.0),
      palette.text,
    );
    if step(ui, Icon::Minus, "earlier") {
      asks.push(Ask::Offset(nudged(props.offset_ms, -STEP_MS)));
    }
  });
  // `.sp-src`: a hairline above, quiet 11.5 px text.
  ui.add_space(6.0);
  let line = ui.available_rect_before_wrap();
  ui.painter().hline(
    line.x_range(),
    ui.cursor().top() + 0.5,
    Stroke::new(1.0, palette.hairline),
  );
  ui.add_space(8.0);
  ui.label(
    RichText::new(props.source())
      .font(style::regular(11.5))
      .color(palette.text_3),
  );
}

/// A row 38 tall: the name on the left, `controls` (added right to left) on the right.
fn row(ui: &mut Ui, name: &str, palette: &Palette, controls: impl FnOnce(&mut Ui)) {
  ui.allocate_ui_with_layout(
    vec2(ui.available_width(), ROW),
    Layout::left_to_right(Align::Center),
    |ui| {
      ui.set_min_height(ROW);
      ui.label(
        RichText::new(name)
          .font(style::regular(14.0))
          .color(palette.text),
      );
      ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        controls(ui);
      });
    },
  );
}

/// `.sp-link`: the quiet "Reset" next to the value.
pub fn reset_link(ui: &mut Ui, palette: &Palette, active: bool) -> bool {
  let galley = ui.painter().layout_no_wrap(
    "Reset".to_owned(),
    style::regular(12.6),
    palette.highlight_text,
  );
  let (rect, _) = ui.allocate_exact_size(galley.size() + vec2(16.0, 4.0), Sense::hover());
  if !active {
    return false;
  }
  let id = Id::unique("lyrics-reset");
  let response = ui.interact(rect, id, Sense::click());
  let hover = ui
    .ctx()
    .animate_bool_with_time(id.with("hover"), response.hovered(), 0.12);
  ui.painter().rect_filled(
    rect,
    CornerRadius::same(99),
    mix(Color32::TRANSPARENT, palette.raised, hover),
  );
  ui.painter().galley(
    rect.center() - galley.size() / 2.0,
    galley,
    palette.highlight_text,
  );
  response.clicked()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_state_line_and_tooltip_say_paused_then_the_offset_then_synced() {
    let props = |follow, offset_ms| Props {
      follow,
      offset_ms,
      by_words: false,
    };
    assert_eq!(props(true, 0).state(), "Synced");
    assert_eq!(props(true, 500).state(), "Offset +0.5 s");
    assert_eq!(props(true, -1000).state(), "Offset \u{2212}1.0 s");
    assert_eq!(props(false, 500).state(), "Paused");
    assert_eq!(props(true, 0).tooltip(), "Lyrics timing: synced");
    assert_eq!(
      props(false, 0).tooltip(),
      "Lyrics timing: paused, press F to resume"
    );
    assert_eq!(props(true, 1500).tooltip(), "Lyrics timing: offset +1.5 s");
  }

  #[test]
  fn the_plus_button_stays_put_when_the_reset_link_appears() {
    let plus_left = |offset_ms: i64| {
      let ctx = eframe::egui::Context::default();
      let mut left = 0.0;
      let mut output = ctx.run_ui(Default::default(), |ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
          reset_link(ui, &Palette::NEUTRAL, offset_ms != 0);
          left = ui.cursor().right();
        });
      });
      output.textures_delta.clear();
      left
    };
    assert_eq!(plus_left(0), plus_left(500));
  }

  #[test]
  fn the_menu_says_whether_words_or_lines_are_timed() {
    let source = |by_words| {
      let props = Props {
        follow: true,
        offset_ms: 0,
        by_words,
      };
      props.source()
    };
    assert_eq!(source(true), "Lyrics: word-synced");
    assert_eq!(source(false), "Lyrics: line-synced");
  }
}
