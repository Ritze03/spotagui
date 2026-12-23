//! The device button and its popup (the mock's `#devBtn` and `.devpop`): a menu above the
//! button listing the Connect devices. Opening it asks the engine for a fresh list; choosing a
//! device transfers playback to it, the way the web page's picker does (without saving it as
//! the preferred device).

use super::logic::Volume;
use crate::core::action::Action;
use crate::core::plugin_api::DeviceInfo;
use crate::egui_ui::link::Command;
use crate::egui_ui::model::Snapshot;
use crate::egui_ui::style::{self, Palette};
use crate::egui_ui::widgets::{Icon, IconButton, Tone};
use eframe::egui::epaint::Shadow;
use eframe::egui::{
  self, vec2, Align, Color32, FontId, Frame, Id, Label, Layout, Popup, PopupCloseBehavior, Rect,
  RectAlign, RichText, ScrollArea, Sense, Stroke, Ui, UiBuilder,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Whether the popup is open lives in egui's memory; what is remembered is the list it opened
/// with, to tell a list that is still being fetched from an empty answer.
#[derive(Default)]
pub struct State {
  opened: Option<(Instant, Arc<Vec<DeviceInfo>>)>,
}

/// How long an empty popup says it is looking when no answer comes.
const LOOKING: Duration = Duration::from_secs(8);

impl State {
  /// Whether the answer to the refresh the popup asked for on opening is still out: the engine
  /// publishes a new list with every answer, an empty one too.
  fn looking(&mut self, devices: &Arc<Vec<DeviceInfo>>, now: Instant) -> bool {
    let (since, before) = self
      .opened
      .get_or_insert_with(|| (now, Arc::clone(devices)));
    Arc::ptr_eq(before, devices) && now.saturating_duration_since(*since) < LOOKING
  }
}

const WIDTH: f32 = 300.0;
const MARGIN: f32 = 12.0;
const ROW: f32 = 50.0;
const ROW_GAP: f32 = 2.0;
const HEADING: f32 = 22.0;
/// The gap between the button and the popup, and the room kept to the window's edge.
const GAP: f32 = 8.0;
/// The mock's `.devpop .volrow`: 8 above, 2 below, 4 on each side, 10 between glyph and slider.
const VOLUME_MARGIN: [f32; 3] = [8.0, 2.0, 4.0];
const VOLUME_GAP: f32 = 10.0;
const VOLUME_GLYPH: f32 = 20.0;

/// The `d` key and the command: opens or closes the popup of the device button.
pub fn toggle(ctx: &egui::Context, commands: &mut Vec<Command>) {
  let popup_id = Id::unique(BUTTON).with("popup");
  if !Popup::is_id_open(ctx, popup_id) {
    commands.push(Command::act(Action::RefreshDevices));
  }
  Popup::toggle_id(ctx, popup_id);
}

const BUTTON: &str = "bar-device";

#[allow(clippy::too_many_arguments)]
pub fn button(
  ui: &mut Ui,
  view: &Snapshot,
  state: &mut State,
  volume: &mut Volume,
  palette: &Palette,
  now: Instant,
  size: f32,
  commands: &mut Vec<Command>,
) {
  let id = Id::unique(BUTTON);
  let popup_id = id.with("popup");
  let was_open = Popup::is_id_open(ui.ctx(), popup_id);
  let mut response = IconButton::new(Icon::Device, size, 20.0, Tone::Plain).show(ui, palette, id);
  if !was_open {
    let tip = match &view.playback.device {
      Some(name) => format!("Playing on {name} · change device"),
      None => "Choose a device".to_owned(),
    };
    response = response.on_hover_text(tip);
  }
  if response.clicked() && !was_open {
    commands.push(Command::act(Action::RefreshDevices));
  }
  let frame = Frame::new()
    .fill(palette.popup)
    .stroke(Stroke::new(1.0, palette.hairline))
    .corner_radius(12.0)
    .inner_margin(MARGIN)
    .shadow(Shadow {
      offset: [0, 20],
      blur: 50,
      spread: 0,
      color: Color32::from_black_alpha(190),
    });
  let room = list_height(ui.ctx().content_rect(), response.rect);
  let shown = Popup::from_toggle_button_response(&response)
    .align(RectAlign::TOP_END)
    .gap(GAP)
    .width(WIDTH)
    .frame(frame)
    .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
    .show(|ui| {
      // The mock's 300 is the border box: 1 border and 12 padding on each side.
      ui.set_width(WIDTH - 2.0 * (MARGIN + 1.0));
      ui.spacing_mut().item_spacing.y = ROW_GAP;
      let looking = view.devices.is_empty() && state.looking(&view.devices, now);
      if looking {
        ui.ctx().request_repaint_after(LOOKING);
      }
      if let Some(command) = list(ui, view, palette, looking, room) {
        commands.push(command);
        ui.close();
      }
      volume_row(
        ui,
        view.playback.volume_percent,
        volume,
        palette,
        now,
        commands,
      );
    });
  if shown.is_none() {
    state.opened = None;
  }
}

/// The height the popup has for its rows: what the larger side of the button leaves in the
/// window after the popup's other parts. More devices than that scroll.
fn list_height(window: Rect, button: Rect) -> f32 {
  let side = (button.top() - window.top()).max(window.bottom() - button.bottom());
  let [above, below, _] = VOLUME_MARGIN;
  let rest = 2.0 * GAP + 2.0 * (MARGIN + 1.0) + HEADING + ROW_GAP + above + VOLUME_GLYPH + below;
  (side - rest).max(ROW)
}

/// One line that ends in an ellipsis where the room does.
fn line(ui: &mut Ui, text: &str, font: FontId, colour: Color32) {
  ui.add(
    Label::new(RichText::new(text).font(font).color(colour))
      .truncate()
      .selectable(false),
  );
}

fn list(
  ui: &mut Ui,
  view: &Snapshot,
  palette: &Palette,
  looking: bool,
  room: f32,
) -> Option<Command> {
  let heading = match &view.playback.device {
    Some(name) => format!("Playing on {name}"),
    None => "Spotify Connect".to_owned(),
  };
  ui.allocate_ui_with_layout(
    vec2(ui.available_width(), HEADING),
    Layout::left_to_right(Align::Center),
    |ui| {
      ui.set_min_height(HEADING);
      ui.spacing_mut().item_spacing.x = 6.0;
      let (icon, _) = ui.allocate_exact_size(vec2(15.0, 15.0), Sense::hover());
      Icon::Device.paint(ui.painter(), icon, palette.text_2);
      line(ui, &heading, style::medium(11.9), palette.text_2);
    },
  );
  if view.devices.is_empty() {
    ui.add_space(4.0);
    ui.label(
      RichText::new(if looking {
        "Looking for devices\u{2026}"
      } else {
        "No devices found"
      })
      .font(style::regular(12.0))
      .color(palette.text_2),
    );
    return None;
  }
  let mut chosen = None;
  ScrollArea::vertical()
    .id_salt("bar-device-list")
    .max_height(room)
    .auto_shrink([false, true])
    .show(ui, |ui| {
      for (index, device) in view.devices.iter().enumerate() {
        if row_for(ui, palette, index, device) {
          chosen = device.id.clone();
        }
      }
    });
  chosen.map(|device_id| {
    Command::act(Action::TransferPlayback {
      device_id,
      persist: false,
    })
  })
}

/// The popup's last row: a speaker glyph and a slider across the rest, the same slider as the
/// bar's and driven by the same [`Volume`].
fn volume_row(
  ui: &mut Ui,
  actual: u8,
  volume: &mut Volume,
  palette: &Palette,
  now: Instant,
  commands: &mut Vec<Command>,
) {
  let [above, below, side] = VOLUME_MARGIN;
  let level = volume.shown(actual, now);
  ui.add_space(above - ui.spacing().item_spacing.y);
  let width = ui.available_width() - 2.0 * side;
  let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), VOLUME_GLYPH), Sense::hover());
  let inner = Rect::from_min_max(row.min + vec2(side, 0.0), row.max - vec2(side, 0.0));
  let mut child = ui.new_child(
    UiBuilder::new()
      .max_rect(inner)
      .layout(Layout::left_to_right(Align::Center)),
  );
  child.spacing_mut().item_spacing.x = VOLUME_GAP;
  let glyph = if level == 0 {
    Icon::Mute
  } else {
    Icon::Speaker
  };
  let (glyph_rect, _) = child.allocate_exact_size(vec2(VOLUME_GLYPH, VOLUME_GLYPH), Sense::hover());
  glyph.paint(child.painter(), glyph_rect, palette.text_2);
  super::volume_slider(
    &mut child,
    volume,
    level,
    width - VOLUME_GLYPH - VOLUME_GAP,
    palette,
    Id::unique("device-volume"),
    now,
    commands,
  );
  ui.add_space(below - ui.spacing().item_spacing.y);
}

/// One device; true when it was clicked.
fn row_for(ui: &mut Ui, palette: &Palette, index: usize, device: &DeviceInfo) -> bool {
  let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
  let id = Id::unique(("bar-device-row", index, &device.id, &device.name));
  let usable = device.id.is_some();
  let response = ui.interact(
    rect,
    id,
    if usable {
      Sense::click()
    } else {
      Sense::hover()
    },
  );
  let t = ui
    .ctx()
    .animate_bool_with_time(id.with("hover"), response.hovered() && usable, 0.12);
  ui.painter().rect_filled(
    rect,
    8.0,
    style::mix(Color32::TRANSPARENT, palette.raised, t),
  );
  let tint = if device.is_active {
    palette.highlight_text
  } else {
    palette.text_2
  };
  let dim = if usable { 1.0 } else { 0.5 };
  // The glyph, "Playing" at the right end, and the name over the kind in the room between.
  let mut row = ui.new_child(
    UiBuilder::new()
      .max_rect(rect.shrink2(vec2(8.0, 0.0)))
      .layout(Layout::left_to_right(Align::Center)),
  );
  row.spacing_mut().item_spacing = vec2(10.0, 0.0);
  let (icon, _) = row.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
  Icon::Device.paint(row.painter(), icon, tint.gamma_multiply(dim));
  row.with_layout(Layout::right_to_left(Align::Center), |ui| {
    if device.is_active {
      line(ui, "Playing", style::regular(11.2), palette.highlight_text);
    }
    ui.with_layout(Layout::top_down(Align::Min), |ui| {
      let (name, kind) = (style::regular(14.0), style::regular(11.2));
      let height = ui.fonts_mut(|fonts| fonts.row_height(&name) + fonts.row_height(&kind));
      ui.add_space(((ui.available_height() - height) / 2.0).max(0.0));
      line(ui, &device.name, name, palette.text.gamma_multiply(dim));
      line(
        ui,
        &kind_label(&device.kind),
        kind,
        palette.text_2.gamma_multiply(dim),
      );
    });
  });
  usable && response.clicked()
}

/// The device type as a label. The engine reports the lower-cased variant names of the Web API's
/// device types (`smartphone`, `audiodongle`, `castvideo`, ...); anything else is shown as it is
/// with its first letter upper-cased.
fn kind_label(kind: &str) -> String {
  match kind.to_ascii_lowercase().as_str() {
    "computer" => "Computer".into(),
    "tablet" => "Tablet".into(),
    "smartphone" => "Phone".into(),
    "smartwatch" => "Smartwatch".into(),
    "speaker" => "Speaker".into(),
    "tv" => "TV".into(),
    "avr" => "AV receiver".into(),
    "stb" => "Set-top box".into(),
    "audiodongle" => "Audio dongle".into(),
    "gameconsole" => "Game console".into(),
    "castvideo" | "castaudio" => "Cast device".into(),
    "automobile" => "Car".into(),
    _ => {
      let mut chars = kind.chars();
      chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_device_kind_is_shown_with_a_proper_label() {
    for (kind, label) in [
      ("computer", "Computer"),
      ("smartphone", "Phone"),
      ("tablet", "Tablet"),
      ("speaker", "Speaker"),
      ("tv", "TV"),
      ("TV", "TV"),
      ("gameconsole", "Game console"),
      ("automobile", "Car"),
      ("castvideo", "Cast device"),
      ("castaudio", "Cast device"),
      ("avr", "AV receiver"),
      ("audiodongle", "Audio dongle"),
    ] {
      assert_eq!(kind_label(kind), label, "{kind}");
    }
  }

  #[test]
  fn an_unknown_device_kind_is_its_raw_name_with_a_capital() {
    assert_eq!(kind_label("unknown"), "Unknown");
    assert_eq!(kind_label("toaster"), "Toaster");
    assert_eq!(kind_label(""), "");
  }

  #[test]
  fn an_empty_list_is_looking_until_the_answer_or_the_time_is_out() {
    let start = Instant::now();
    let none: Arc<Vec<DeviceInfo>> = Arc::default();
    let mut state = State::default();
    assert!(state.looking(&none, start));
    assert!(state.looking(&none, start + Duration::from_secs(2)));
    // The engine answered with an empty list: a new one.
    assert!(!state.looking(&Arc::default(), start + Duration::from_secs(2)));
    assert!(!state.looking(&none, start + LOOKING));
  }

  #[test]
  fn many_devices_with_long_names_stay_inside_the_window() {
    let devices: Vec<DeviceInfo> = (0..30)
      .map(|k| DeviceInfo {
        id: Some(format!("d{k}")),
        name: format!("A device with a very long name that never ends, number {k}"),
        kind: "speaker".into(),
        is_active: k == 0,
        volume_percent: None,
      })
      .collect();
    let view = Snapshot {
      devices: Arc::new(devices),
      ..Snapshot::default()
    };
    let ctx = egui::Context::default();
    style::install(&ctx);
    let window = Rect::from_min_size(egui::Pos2::ZERO, vec2(700.0, 460.0));
    let (mut state, mut volume) = (State::default(), Volume::default());
    let popup = Id::unique(BUTTON).with("popup");
    Popup::open_id(&ctx, popup);
    for _ in 0..3 {
      let input = egui::RawInput {
        screen_rect: Some(window),
        ..Default::default()
      };
      let mut output = ctx.run_ui(input, |ui| {
        ui.add_space(400.0);
        ui.horizontal(|ui| {
          ui.add_space(500.0);
          button(
            ui,
            &view,
            &mut state,
            &mut volume,
            &Palette::NEUTRAL,
            Instant::now(),
            38.0,
            &mut Vec::new(),
          );
        });
      });
      output.textures_delta.clear();
    }
    let rect = ctx
      .memory(|memory| memory.area_rect(popup))
      .expect("the popup is drawn");
    assert!(window.contains_rect(rect), "{rect:?}");
    assert!((rect.width() - WIDTH).abs() < 1.5, "{rect:?}");
    assert!(ctx.read_response(Id::unique("device-volume")).is_some());
  }
}
