//! The bottom bar (the mock's `.ctrlbar`): three columns side by side, the way its grid
//! `minmax(0,1fr) minmax(240px, min(620px,52%)) minmax(0,1fr)` sizes them. The side columns are
//! equal, so the centre column, and the play button in it, sits on the middle of the window.
//! Each column is a box of exactly the size computed here; what is inside lays itself out.

mod centre;
mod devices;
mod dj;
mod left;
pub mod logic;
mod right;
pub mod small;
mod vpop;

use super::cache::Covers;
use super::link::Command;
use super::model::Snapshot;
use super::style::Palette;
use super::widgets::{Slide, Slider};
use crate::core::action::Action;
use eframe::egui::{self, vec2, Id, Layout, Sense, Ui, UiBuilder, Vec2};
use logic::{Held, Seek, Volume};
use std::time::{Duration, Instant};

/// The bar's height; the scrubber's track ends this far above the bottom.
pub const SCRUB_INSET: f32 = 14.0;
/// The window width up to which the mock's `@container (max-width:1000px)` rules apply: the volume
/// slider is hidden, the left column is 250 wide and the transport and right column close up.
const NARROW_UP_TO: f32 = 1000.0;
const NO_HEART_UP_TO: f32 = 860.0;

/// A restored (stale) playback dims the whole bar until the engine answers.
const STALE_OPACITY: f32 = 0.7;

/// What the bar remembers between frames: values the user set that the engine has not echoed.
#[derive(Default)]
pub struct State {
  seek: Seek,
  volume: Volume,
  liked: Option<Held<bool>>,
  devices: devices::State,
  /// The vertical volume card over the speaker where the horizontal slider has no room.
  vpop: vpop::VPop,
  /// Window commands a button asked for (the lyrics button), for the shell to run.
  asked: Vec<crate::egui_ui::keys::Cmd>,
  /// Where a click in the small layout wants to go.
  pick: Option<Pick>,
  /// Pages the playing track's cover or title asked for (its album), for the shell to open.
  opens: Vec<super::model::Card>,
}

/// The small layout's two screens as the buttons name them: Browse goes to the content area,
/// the now-playing strip goes back to the player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
  Browse,
  Player,
}

impl State {
  pub fn take_pick(&mut self) -> Option<Pick> {
    self.pick.take()
  }

  pub fn take_opens(&mut self) -> Vec<super::model::Card> {
    std::mem::take(&mut self.opens)
  }

  pub fn take_asked(&mut self) -> Vec<crate::egui_ui::keys::Cmd> {
    std::mem::take(&mut self.asked)
  }
}

/// The widths of the three columns for a bar `width` wide.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Columns {
  pub side: f32,
  pub middle: f32,
}

pub fn columns(width: f32) -> Columns {
  let middle = (width * 0.52).clamp(240.0, 620.0).min(width.max(0.0));
  Columns {
    side: ((width - middle) / 2.0).max(0.0),
    middle,
  }
}

/// What the narrow-window rules of the mock leave out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fit {
  pub heart: bool,
  pub volume_slider: bool,
  /// The mock's 1000 px container rules are on.
  pub narrow: bool,
}

impl Fit {
  fn of(width: f32) -> Fit {
    Fit {
      heart: width > NO_HEART_UP_TO,
      volume_slider: !is_narrow(width),
      narrow: is_narrow(width),
    }
  }
}

/// Whether a window `width` wide is at or under the mock's 1000 px breakpoint.
pub fn is_narrow(width: f32) -> bool {
  width <= NARROW_UP_TO
}

pub fn show(
  ui: &mut Ui,
  view: &Snapshot,
  state: &mut State,
  covers: &Covers,
  palette: &Palette,
  now: Instant,
) -> Vec<Command> {
  let mut commands = Vec::new();
  let ctx = ui.ctx().clone();
  super::style::sync_scroll(&ctx);
  if view.stale.playback {
    ui.multiply_opacity(STALE_OPACITY);
  }
  let size = ui.available_size();
  let cols = columns(size.x);
  let fit = Fit::of(size.x);
  ui.spacing_mut().item_spacing = Vec2::ZERO;
  ui.horizontal(|ui| {
    cell(
      ui,
      vec2(cols.side, size.y),
      Layout::left_to_right(egui::Align::Center),
      true,
      |ui| {
        left::show(ui, view, state, covers, palette, fit, now, &mut commands);
      },
    );
    cell(
      ui,
      vec2(cols.middle, size.y),
      Layout::top_down(egui::Align::Center),
      false,
      |ui| {
        centre::show(ui, view, state, palette, fit, now, &mut commands);
      },
    );
    cell(
      ui,
      vec2(cols.side, size.y),
      Layout::right_to_left(egui::Align::Center),
      true,
      |ui| {
        right::show(ui, view, state, palette, fit, now, &mut commands);
      },
    );
  });
  let wake = [
    state.seek.expires_in(now),
    state.volume.expires_in(now),
    Held::expires_in(&state.liked, now),
  ]
  .into_iter()
  .flatten()
  .min();
  if let Some(wake) = wake {
    ctx.request_repaint_after(wake + Duration::from_millis(5));
  }
  commands
}

/// Opens or closes the device popup (the `d` key).
pub fn toggle_devices(ctx: &egui::Context, commands: &mut Vec<Command>) {
  devices::toggle(ctx, commands);
}

/// A volume slider `width` wide at `level` (what is shown), for the bar and for the device popup:
/// both are driven by the same [`Volume`], so they always agree, and both go through its
/// throttled `choose` and its wheel steps. Pushes the `SetVolume` that is due, if any.
#[allow(clippy::too_many_arguments)]
pub(super) fn volume_slider(
  ui: &mut Ui,
  volume: &mut Volume,
  level: u8,
  width: f32,
  palette: &Palette,
  id: Id,
  now: Instant,
  commands: &mut Vec<Command>,
) {
  let _ = volume_slider_in(
    ui,
    volume,
    level,
    (width, false),
    palette,
    id,
    now,
    commands,
  );
}

/// The wheel notches seen this frame, as `(is a line notch, delta)`.
fn wheel_events(ui: &Ui) -> Vec<(bool, f32)> {
  ui.input(|input| {
    input
      .events
      .iter()
      .filter_map(|event| match event {
        egui::Event::MouseWheel { unit, delta, .. } => {
          Some((*unit != egui::MouseWheelUnit::Point, delta.y))
        }
        _ => None,
      })
      .collect()
  })
}

/// The volume the wheel asks for this frame from `level`, if any: each notch is one step at once.
pub(super) fn wheel_volume(ui: &Ui, volume: &mut Volume, level: u8, now: Instant) -> Option<u8> {
  let mut at = level;
  let mut send = None;
  for (line, delta) in wheel_events(ui) {
    if let Some(next) = volume.wheel_event(at, line, delta, now) {
      at = next;
      send = Some(next);
    }
  }
  send
}

/// [`volume_slider`] with its `(length, vertical)`: the popup over the speaker is vertical.
/// Returns the slider's response.
#[allow(clippy::too_many_arguments)]
pub(super) fn volume_slider_in(
  ui: &mut Ui,
  volume: &mut Volume,
  level: u8,
  (length, vertical): (f32, bool),
  palette: &Palette,
  id: Id,
  now: Instant,
  commands: &mut Vec<Command>,
) -> egui::Response {
  let out = Slider {
    vertical,
    width: length,
    fraction: f32::from(level) / 100.0,
    enabled: true,
    knob_always: true,
  }
  .show(ui, palette, id);
  let (target, released) = match out.slide {
    Slide::Idle => (None, false),
    Slide::Dragging(value) => (Some((value * 100.0).round() as u8), false),
    Slide::Released(value) => (Some((value * 100.0).round() as u8), true),
  };
  let mut send = target.and_then(|target| volume.choose(target, now, released));
  if out.response.hovered() {
    // The raw wheel events, not the smoothed delta: a notch is one step at once, the first one
    // after hovering and the first one after turning included.
    send = wheel_volume(ui, volume, level, now).or(send);
  }
  if let Some(level) = send {
    commands.push(Command::act(Action::SetVolume(level)));
  }
  out.response
}

/// A box of exactly `size` in the parent, with its own layout; the parent moves on by `size`
/// whatever the contents need. `clip` cuts off what does not fit (the mock's `min-width: 0`).
pub(super) fn cell(ui: &mut Ui, size: Vec2, layout: Layout, clip: bool, add: impl FnOnce(&mut Ui)) {
  let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
  let mut child = ui.new_child(UiBuilder::new().max_rect(rect).layout(layout));
  if clip {
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
  }
  add(&mut child);
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::egui_ui::model::{NowPlaying, PlaybackView};
  use crate::egui_ui::shell::BAR_HEIGHT;
  use crate::egui_ui::style;
  use eframe::egui::{Context, Id, Modifiers, Pos2, Rect};
  use std::sync::Arc;

  #[test]
  fn the_grid_gives_the_middle_a_half_of_the_window_up_to_620_and_never_under_240() {
    assert_eq!(
      columns(1200.0),
      Columns {
        side: 290.0,
        middle: 620.0
      }
    );
    assert_eq!(columns(1900.0).middle, 620.0);
    assert_eq!(columns(1900.0).side, 640.0);
    assert_eq!(columns(300.0).middle, 240.0);
    assert_eq!(columns(300.0).side, 30.0);
    assert_eq!(columns(200.0).middle, 200.0);
    assert_eq!(columns(200.0).side, 0.0);
  }

  /// Runs the bar for one frame in a window of `width` by `height`, with the bar at the bottom,
  /// and returns the placed rectangles of the play button and the scrubber's slider.
  fn place(width: f32, height: f32) -> (Rect, Rect, Rect) {
    let ctx = Context::default();
    style::install(&ctx);
    let view = Snapshot {
      playback: Arc::new(PlaybackView {
        item: Some(NowPlaying {
          title: "A song".into(),
          artists: vec!["An artist".into()],
          duration_ms: 200_000,
          ..NowPlaying::default()
        }),
        ..PlaybackView::default()
      }),
      ..Snapshot::default()
    };
    let covers = Covers::off();
    let mut state = State::default();
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(width, height));
    let bar = Rect::from_min_max(Pos2::new(0.0, height - BAR_HEIGHT), screen.max);
    // Two frames: the second sees the first one's layout.
    for _ in 0..2 {
      let input = egui::RawInput {
        screen_rect: Some(screen),
        ..Default::default()
      };
      let mut output = ctx.run_ui(input, |ui| {
        let mut child = ui.new_child(UiBuilder::new().max_rect(bar));
        show(
          &mut child,
          &view,
          &mut state,
          &covers,
          &Palette::NEUTRAL,
          Instant::now(),
        );
      });
      output.textures_delta.clear();
    }
    let rect = |name: &str| ctx.read_response(Id::unique(name)).expect(name).rect;
    (rect("bar-play"), rect("bar-seek"), bar)
  }

  /// Two volume sliders (the bar's and the device popup's) in one window, driven by one
  /// `Volume`: a click on the second one sends one `SetVolume`, and the first one then draws the
  /// level that was chosen, not the engine's.
  #[test]
  fn the_two_volume_sliders_share_one_state_and_send_one_throttled_command() {
    let ctx = Context::default();
    style::install(&ctx);
    let mut volume = Volume::default();
    let mut commands = Vec::new();
    let now = Instant::now();
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(300.0, 100.0));
    let frame = |events: Vec<egui::Event>, volume: &mut Volume, commands: &mut Vec<Command>| {
      let input = egui::RawInput {
        screen_rect: Some(screen),
        events,
        ..Default::default()
      };
      let mut output = ctx.run_ui(input, |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let level = volume.shown(10, now);
        for name in ["bar-volume", "device-volume"] {
          volume_slider(
            ui,
            volume,
            level,
            200.0,
            &Palette::NEUTRAL,
            Id::unique(name),
            now,
            commands,
          );
          ui.add_space(20.0);
        }
      });
      output.textures_delta.clear();
    };
    // The second slider's track is at y 25 to 30; x 100 of its 200 is the middle.
    let at = Pos2::new(100.0, 27.0);
    let button = |pressed| egui::Event::PointerButton {
      pos: at,
      button: egui::PointerButton::Primary,
      pressed,
      modifiers: Modifiers::NONE,
    };
    frame(
      vec![egui::Event::PointerMoved(at)],
      &mut volume,
      &mut commands,
    );
    frame(vec![button(true)], &mut volume, &mut commands);
    frame(vec![button(false)], &mut volume, &mut commands);
    frame(vec![], &mut volume, &mut commands);
    assert_eq!(commands, vec![Command::act(Action::SetVolume(50))]);
    // Whichever slider asks, the shown level is the chosen one until the engine has it.
    assert_eq!(volume.shown(10, now), 50);
    assert_eq!(volume.shown(50, now), 50);
  }

  /// Wheel notches over the volume slider as a Wayland compositor delivers them (a line delta,
  /// with the touch phase winit gives them): up, up, down, down change the volume four times,
  /// one step each, the first notch after hovering and the first after turning included.
  #[test]
  fn four_wheel_notches_up_up_down_down_change_the_volume_four_times() {
    let ctx = Context::default();
    style::install(&ctx);
    let mut volume = Volume::default();
    let mut commands = Vec::new();
    let now = Instant::now();
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(300.0, 100.0));
    let at = Pos2::new(100.0, 2.0);
    let mut frame = |events: Vec<egui::Event>, volume: &mut Volume| {
      let input = egui::RawInput {
        screen_rect: Some(screen),
        events,
        ..Default::default()
      };
      let mut output = ctx.run_ui(input, |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let level = volume.settle(50, now);
        volume_slider(
          ui,
          volume,
          level,
          200.0,
          &Palette::NEUTRAL,
          Id::unique("bar-volume"),
          now,
          &mut commands,
        );
      });
      output.textures_delta.clear();
    };
    let notch = |y: f32| egui::Event::MouseWheel {
      unit: egui::MouseWheelUnit::Line,
      delta: vec2(0.0, y),
      phase: egui::TouchPhase::Start,
      source: egui::MouseWheelSource::Unknown,
      modifiers: Modifiers::NONE,
    };
    frame(vec![egui::Event::PointerMoved(at)], &mut volume);
    for y in [1.0, 1.0, -1.0, -1.0] {
      frame(vec![notch(y)], &mut volume);
    }
    assert_eq!(
      commands,
      vec![
        Command::act(Action::SetVolume(55)),
        Command::act(Action::SetVolume(60)),
        Command::act(Action::SetVolume(55)),
        Command::act(Action::SetVolume(50)),
      ]
    );
  }

  #[test]
  fn the_play_button_is_centred_on_the_window_and_between_the_bar_top_and_the_scrubber() {
    for width in [700.0, 1200.0, 1900.0] {
      let (play, seek, bar) = place(width, 750.0);
      assert!(
        (play.center().x - width / 2.0).abs() < 0.01,
        "{width}: x {}",
        play.center().x
      );
      assert_eq!(play.size(), vec2(42.0, 42.0));
      // The scrubber's track is 5 high with 14 below it; the button is centred above it.
      let track_top = bar.bottom() - SCRUB_INSET - 5.0;
      let between = (bar.top() + track_top) / 2.0;
      assert!(
        (play.center().y - between).abs() < 0.01,
        "{width}: y {}",
        play.center().y
      );
      assert!((seek.center().y - (bar.bottom() - SCRUB_INSET - 2.5)).abs() < 0.01);
    }
  }

  #[test]
  fn the_play_button_stays_on_the_window_centre_when_the_middle_is_too_narrow_for_the_transport() {
    // 360 wide: the middle column is 240, the five buttons need 242.
    let (play, _, _) = place(360.0, 750.0);
    assert!((play.center().x - 180.0).abs() < 0.01);
  }
}
