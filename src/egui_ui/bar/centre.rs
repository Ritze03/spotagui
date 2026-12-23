//! The bar's centre column (the mock's `.zc`): the transport, centred in the space above the
//! scrubber, and the scrubber with the elapsed and total time, its track 5 points tall and 14
//! points above the bar's bottom edge.

use super::logic::{clock, remaining_clock, Head};
use super::{cell, State, SCRUB_INSET};
use crate::core::action::Action;
use crate::egui_ui::link::Command;
use crate::egui_ui::model::{Repeat, Snapshot};
use crate::egui_ui::style::{self, Palette};
use crate::egui_ui::widgets::{Icon, IconButton, Slider, Tone, TRACK_HEIGHT};
use eframe::egui::{self, vec2, Align2, Id, Layout, Ui};
use std::time::Instant;

const SIDE_PAD: f32 = 14.0;
const SMALL: f32 = 36.0;
const PLAY: f32 = 42.0;
const GAP: f32 = 14.0;
const GAP_NARROW: f32 = 6.0;
const TIME_WIDTH: f32 = 40.0;
const TIME_GAP: f32 = 10.0;
/// The transport row: four small buttons, the play button and four gaps.
fn transport_width(gap: f32) -> f32 {
  4.0 * SMALL + PLAY + 4.0 * gap
}

pub fn show(
  ui: &mut Ui,
  view: &Snapshot,
  state: &mut State,
  palette: &Palette,
  fit: super::Fit,
  now: Instant,
  commands: &mut Vec<Command>,
) {
  let gap = if fit.narrow { GAP_NARROW } else { GAP };
  let height = ui.max_rect().height();
  let above = (height - SCRUB_INSET - TRACK_HEIGHT).max(0.0);
  // The transport fills what is above the scrubber and centres its row in it.
  let (row, _) = ui.allocate_exact_size(vec2(transport_width(gap), above), egui::Sense::hover());
  let mut transport = ui.new_child(
    egui::UiBuilder::new()
      .max_rect(row)
      .layout(Layout::left_to_right(egui::Align::Center)),
  );
  transport.spacing_mut().item_spacing.x = gap;
  transport_row(&mut transport, view, palette, BAR_BUTTONS, commands);
  let width = (ui.max_rect().width() - 2.0 * SIDE_PAD).max(0.0);
  cell(
    ui,
    vec2(width, TRACK_HEIGHT),
    Layout::left_to_right(egui::Align::Center),
    false,
    |ui| scrubber(ui, view, state, palette, now, commands),
  );
  ui.add_space(SCRUB_INSET);
}

/// The gap that makes the transport row exactly `width` wide (the small layout's
/// `justify-content: space-between`); the buttons never overlap.
pub(super) fn spread_gap(width: f32, (small, play): (f32, f32)) -> f32 {
  ((width - 4.0 * small - play) / 4.0).max(0.0)
}

/// The transport buttons: the bar's, and the small layout's (the mock's 38 and 48).
pub(super) const BAR_BUTTONS: (f32, f32) = (SMALL, PLAY);
pub(super) const SMALL_BUTTONS: (f32, f32) = (38.0, 48.0);

pub(super) fn transport_row(
  ui: &mut Ui,
  view: &Snapshot,
  palette: &Palette,
  (small, play_size): (f32, f32),
  commands: &mut Vec<Command>,
) {
  let playback = &view.playback;
  let playing = view.is_playing();
  let tone = |on: bool| if on { Tone::On } else { Tone::Plain };
  let shuffle = IconButton::new(
    Icon::Shuffle,
    small,
    small * 20.0 / SMALL,
    tone(playback.shuffle),
  )
  .show(ui, palette, Id::unique("bar-shuffle"))
  .on_hover_text(if playback.shuffle {
    "Shuffle on"
  } else {
    "Shuffle off"
  });
  if shuffle.clicked() {
    commands.push(Command::act(Action::ToggleShuffle));
  }
  let previous = IconButton::new(Icon::Previous, small, small * 20.0 / SMALL, Tone::Plain)
    .show(ui, palette, Id::unique("bar-previous"))
    .on_hover_text("Previous");
  if previous.clicked() {
    commands.push(Command::act(Action::PreviousTrack));
  }
  let (icon, tip) = if playing {
    (Icon::Pause, "Pause")
  } else {
    (Icon::Play, "Play")
  };
  let play = IconButton::new(icon, play_size, play_size * 22.0 / PLAY, Tone::Primary)
    .show(ui, palette, Id::unique("bar-play"))
    .on_hover_text(tip);
  if play.clicked() {
    commands.push(Command::act(Action::TogglePlayback));
  }
  let next = IconButton::new(Icon::Next, small, small * 20.0 / SMALL, Tone::Plain)
    .show(ui, palette, Id::unique("bar-next"))
    .on_hover_text("Next");
  if next.clicked() {
    commands.push(Command::act(Action::NextTrack));
  }
  let repeat = IconButton::new(
    Icon::Repeat,
    small,
    small * 20.0 / SMALL,
    tone(playback.repeat != Repeat::Off),
  )
  .show(ui, palette, Id::unique("bar-repeat"))
  .on_hover_text(match playback.repeat {
    Repeat::Off => "Repeat off",
    Repeat::Context => "Repeat all",
    Repeat::Track => "Repeat this track",
  });
  if playback.repeat == Repeat::Track {
    ui.painter().text(
      repeat.rect.center() + vec2(7.0, 7.0),
      Align2::CENTER_CENTER,
      "1",
      style::semibold(9.0),
      palette.highlight_text,
    );
  }
  if repeat.clicked() {
    commands.push(Command::act(Action::CycleRepeat));
  }
}

pub(super) fn scrubber(
  ui: &mut Ui,
  view: &Snapshot,
  state: &mut State,
  palette: &Palette,
  now: Instant,
  commands: &mut Vec<Command>,
) {
  let item = view.playback.item.as_ref();
  let duration = item.map_or(0, |item| u64::from(item.duration_ms));
  let live = item.is_some_and(|item| item.is_live);
  let enabled = duration > 0 && !live;
  let head = Head::of(view, now);
  let before = state.seek.shown(head, now).min(duration.max(head.ms));
  let fraction = if duration > 0 {
    before as f32 / duration as f32
  } else {
    0.0
  };
  ui.spacing_mut().item_spacing.x = 0.0;
  let (elapsed, _) = ui.allocate_exact_size(vec2(TIME_WIDTH, TRACK_HEIGHT), egui::Sense::hover());
  ui.add_space(TIME_GAP);
  let slider_width = (ui.max_rect().width() - 2.0 * (TIME_WIDTH + TIME_GAP)).max(0.0);
  let out = Slider {
    vertical: false,
    width: slider_width,
    fraction,
    enabled,
    knob_always: false,
  }
  .show(ui, palette, Id::unique("bar-seek"));
  ui.add_space(TIME_GAP);
  let (total, _) = ui.allocate_exact_size(vec2(TIME_WIDTH, TRACK_HEIGHT), egui::Sense::hover());
  let (shown, seek) = state.seek.step(out.slide, head, duration, now);
  if let Some(ms) = seek {
    commands.push(Command::act(Action::SeekTo(ms)));
  }
  let font = style::regular(11.9);
  let painter = ui.painter();
  painter.text(
    elapsed.right_center(),
    Align2::RIGHT_CENTER,
    clock(shown.min(duration.max(head.ms))),
    font.clone(),
    palette.text_2,
  );
  painter.text(
    total.left_center(),
    Align2::LEFT_CENTER,
    if enabled {
      remaining_clock(duration, shown.min(duration))
    } else {
      clock(duration)
    },
    font,
    palette.text_2,
  );
}
