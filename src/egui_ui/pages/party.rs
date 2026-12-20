//! The party page (the mock's `renderParty`): host a listening party or join one with a code,
//! then the room with its code, its members and the control mode. The engine owns the party;
//! this page shows the published [`PartyView`] and asks through the engine's own actions. It has
//! no engine-fetched content, so it is never stale or loading.
//!
//! The mock has no connecting or error state and no name field (it has no engine behind it):
//! those keep its cards and its quiet colours.

use super::scroll;
use crate::core::action::Action;
use crate::egui_ui::cache::{Covers, Size};
use crate::egui_ui::link::Command;
use crate::egui_ui::model::{PartyPhase, PartyView, Snapshot};
use crate::egui_ui::style::{self, mix, Palette};
use crate::egui_ui::widgets::prefs::{self, Pill};
use crate::egui_ui::widgets::{self, Icon};
use eframe::egui::{
  pos2, vec2, Align, Align2, Color32, CornerRadius, Frame, Id, Key, Label, Layout, Margin, Rect,
  Response, RichText, Sense, Shape, Stroke, StrokeKind, TextEdit, Ui, Vec2,
};
use std::time::{Duration, Instant};

/// The relay's room codes are six characters of A-Z and 0-9 (the engine's own entry takes them).
pub const CODE_LENGTH: usize = 6;
/// The longest name a guest joins with (the engine's own limit).
const NAME_LIMIT: usize = 32;
/// The mock's `Copied` confirmation lasts this long.
const COPIED_FOR: Duration = Duration::from_millis(1400);
/// A host or join that the engine has not answered by now may have been refused: unlock.
const PENDING_FOR: Duration = Duration::from_secs(5);
/// `.pcards` gap and `.pcard` padding, radius.
const GAP: f32 = 16.0;
const PAD: i8 = 24;
const RADIUS: u8 = 18;
/// Under this width the two start cards stack (the mock's `.app.small .pcards`).
const STACK_BELOW: f32 = 560.0;
/// `.btn` height.
const BUTTON_HEIGHT: f32 = 40.0;
/// The code boxes' `max-width:52px` and 8 px gap, as one field: six boxes wide.
const CODE_FIELD_WIDTH: f32 = 6.0 * 52.0 + 5.0 * 8.0;
/// `.mem`: a 44 px row, a 34 px avatar and a 12 px gap.
const MEMBER_HEIGHT: f32 = 44.0;
const AVATAR: f32 = 34.0;
/// The mock's member colours, its own literals (`MEM`); the avatar's letter is `#0a0a0a`.
const AVATARS: [Color32; 4] = [
  Color32::from_rgb(0xf2, 0xb8, 0x4b),
  Color32::from_rgb(0x7f, 0xd1, 0xae),
  Color32::from_rgb(0xf0, 0x8f, 0xa6),
  Color32::from_rgb(0x8f, 0xb8, 0xf0),
];
const AVATAR_INK: Color32 = Color32::from_rgb(0x0a, 0x0a, 0x0a);
const CODE_ID: &str = "party-code";

/// What the page remembers between frames.
#[derive(Default)]
pub struct State {
  /// The code typed so far, already normalised.
  code: String,
  /// The name typed into the fallback field, used only while the account has no shareable
  /// display name (`account`).
  name: String,
  /// The account's shareable Spotify display name, trimmed and cut: a guest joins under it and
  /// the page then has no name field.
  account: Option<String>,
  /// The code field takes the focus the next time it is drawn.
  focus: bool,
  copied: Option<Instant>,
  /// Cancel was pressed while connecting: the connect still runs ahead of the leave in the
  /// engine's queue, so the page says so until the party is gone.
  cancelling: bool,
  /// A host or join went out and the phase has not moved yet: the buttons wait, for a while.
  pending: Option<Instant>,
  /// The tallest start card of the last frame, so both are as tall as the other.
  card_height: f32,
}

impl State {
  /// Takes the engine's shareable display name (never an account id; `None` while the profile
  /// loads or when Spotify has none) from the view, once a frame.
  fn take_account(&mut self, account: Option<&str>) {
    self.account = account
      .map(str::trim)
      .filter(|name| !name.is_empty())
      .map(limit_name);
  }

  /// The name a join goes out under: the Spotify display name, else what was typed.
  fn join_name(&self) -> &str {
    self.account.as_deref().unwrap_or(&self.name)
  }

  pub fn focus_code(&mut self) {
    self.focus = true;
  }

  /// The party is being left from outside the page (the omnibox) while it connects.
  pub fn note_leave(&mut self, view: &PartyView) {
    if view.phase == PartyPhase::Connecting {
      self.cancelling = true;
    }
  }

  /// Once a frame, after the screen is chosen: a cancel the engine has carried out ends and its
  /// late failure is dismissed unread; a click's wait ends when the phase moved, a failure showed
  /// or [`PENDING_FOR`] passed.
  fn settle(&mut self, view: &PartyView, at: Instant) -> Vec<Command> {
    let mut commands = Vec::new();
    if self.cancelling && view.phase == PartyPhase::Disconnected {
      self.cancelling = false;
      commands.push(Command::DismissError);
    }
    let expired = self
      .pending
      .is_some_and(|since| at.saturating_duration_since(since) >= PENDING_FOR);
    if expired || view.phase != PartyPhase::Disconnected || view.error.is_some() {
      self.pending = None;
    }
    commands
  }

  /// What a click does: the state it changes and the commands it sends. A host or join waits for
  /// the engine; a second one before it answered sends nothing.
  fn press(&mut self, intent: Intent, view: &PartyView, at: Instant) -> Vec<Command> {
    let starts = matches!(intent, Intent::Host | Intent::Join);
    if starts && self.pending.is_some() {
      return Vec::new();
    }
    let commands = commands_for(intent, view, self);
    match intent {
      Intent::Host | Intent::Join if !commands.is_empty() => self.pending = Some(at),
      Intent::Leave => self.note_leave(view),
      _ => {}
    }
    commands
  }
}

/// A code as the engine takes it: letters and digits, upper case, six at most.
pub fn normalize_code(text: &str) -> String {
  text
    .chars()
    .filter(char::is_ascii_alphanumeric)
    .map(|c| c.to_ascii_uppercase())
    .take(CODE_LENGTH)
    .collect()
}

fn limit_name(text: &str) -> String {
  text.chars().take(NAME_LIMIT).collect()
}

/// The code and name a join sends, when both are there: the engine wants all six characters and
/// a name that is not blank.
pub fn join_request(code: &str, name: &str) -> Option<(String, String)> {
  let code = normalize_code(code);
  let name = name.trim();
  (code.len() == CODE_LENGTH && !name.is_empty()).then(|| (code, name.to_owned()))
}

/// What a click on the page asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Intent {
  Host,
  Join,
  Leave,
  ToggleControl,
  Copy,
  Back,
}

/// What the page shows.
#[derive(Debug, PartialEq)]
enum Screen<'a> {
  Start,
  Connecting,
  /// Cancel was pressed and the engine has not got to it.
  Cancelling,
  Room,
  Failed(&'a str),
}

fn screen<'a>(view: &'a PartyView, cancelling: bool) -> Screen<'a> {
  match (view.phase, &view.error) {
    (PartyPhase::Disconnected, _) if cancelling => Screen::Start,
    (_, _) if cancelling => Screen::Cancelling,
    (PartyPhase::Connecting, _) => Screen::Connecting,
    (PartyPhase::Hosting | PartyPhase::Joined, _) => Screen::Room,
    (PartyPhase::Disconnected, Some(error)) => Screen::Failed(error),
    (PartyPhase::Disconnected, _) => Screen::Start,
  }
}

/// The label of the copy button: the mock's `Copied` for a moment after a copy.
fn copy_label(copied: Option<Instant>, at: Instant) -> &'static str {
  match copied {
    Some(when) if at.saturating_duration_since(when) < COPIED_FOR => "Copied",
    _ => "Copy",
  }
}

/// The commands a click means. The control switch is the host's alone.
fn commands_for(intent: Intent, view: &PartyView, state: &State) -> Vec<Command> {
  let act = |action| vec![Command::act(action)];
  match intent {
    // The engine's old failure goes first, so it neither shows again nor hides a new one.
    Intent::Host => vec![Command::DismissError, Command::act(Action::StartParty)],
    Intent::Join => match join_request(&state.code, state.join_name()) {
      Some((code, name)) => vec![
        Command::DismissError,
        Command::act(Action::JoinParty { code, name }),
      ],
      None => Vec::new(),
    },
    Intent::Leave => act(Action::LeaveParty),
    Intent::Back => vec![Command::DismissError],
    Intent::ToggleControl if view.is_host() => act(Action::TogglePartyControlMode),
    Intent::ToggleControl | Intent::Copy => Vec::new(),
  }
}

/// One line of the member list.
#[derive(Debug, PartialEq)]
struct Member<'a> {
  name: &'a str,
  host: bool,
  /// A Spotify image address the engine checked.
  pic: Option<&'a str>,
}

/// You first, then the others, the host marked: a guest learns only who joined after it.
fn members(view: &PartyView) -> Vec<Member<'_>> {
  let mut list = vec![Member {
    name: "You",
    host: view.is_host(),
    pic: view.account_pic.as_deref(),
  }];
  if !view.is_host() {
    list.push(Member {
      name: if view.host_name.is_empty() {
        "The host"
      } else {
        &view.host_name
      },
      host: true,
      pic: view.host_pic.as_deref(),
    });
  }
  list.extend(view.guests.iter().enumerate().map(|(at, name)| Member {
    name,
    host: false,
    pic: view.guest_pics.get(at).and_then(Option::as_deref),
  }));
  list
}

/// The mock's avatar letters: the first letter of each word, two at most ("Y" for You).
fn initial(name: &str) -> String {
  let letters: String = name
    .split_whitespace()
    .filter_map(|word| word.chars().next())
    .flat_map(char::to_uppercase)
    .take(2)
    .collect();
  if letters.is_empty() {
    "?".to_owned()
  } else {
    letters
  }
}

pub fn show(
  ui: &mut Ui,
  view: &Snapshot,
  state: &mut State,
  covers: &Covers,
  palette: &Palette,
  at: Instant,
  commands: &mut Vec<Command>,
) {
  let party = &*view.party;
  state.take_account(party.account_name.as_deref());
  let mut intents = Vec::new();
  let chosen = screen(party, state.cancelling);
  commands.extend(state.settle(party, at));
  scroll(ui, "party", |ui| {
    let screen = chosen;
    super::greet(ui, palette, &headline(party, &screen));
    super::quiet(ui, palette, &subline(party, &screen));
    // `.pcards` sits 10 px under the sub line; the room's card 18.
    ui.add_space(if screen == Screen::Start { 10.0 } else { 18.0 });
    match screen {
      Screen::Start => start(ui, party, state, covers, palette, &mut intents),
      Screen::Connecting => connecting(ui, palette, false, &mut intents),
      Screen::Cancelling => connecting(ui, palette, true, &mut intents),
      Screen::Room => room(ui, party, state, covers, palette, at, &mut intents),
      Screen::Failed(error) => failed(ui, error, palette, &mut intents),
    }
  });
  for intent in intents {
    match intent {
      Intent::Copy => {
        ui.ctx().copy_text(party.code.clone());
        state.copied = Some(at);
      }
      Intent::Join | Intent::Host | Intent::Leave | Intent::ToggleControl | Intent::Back => {}
    }
    commands.extend(state.press(intent, party, at));
  }
}

fn headline(party: &PartyView, screen: &Screen) -> String {
  match (screen, party.phase) {
    (Screen::Room, PartyPhase::Hosting) => "You are hosting".to_owned(),
    (Screen::Room, _) => "You joined a party".to_owned(),
    _ => "Listening party".to_owned(),
  }
}

fn subline(party: &PartyView, screen: &Screen) -> String {
  match (screen, party.phase) {
    (Screen::Start, _) => "Listen in sync with friends, each on their own device.".to_owned(),
    (Screen::Connecting, _) => "Connecting to the party.".to_owned(),
    (Screen::Cancelling, _) => "Cancelling.".to_owned(),
    (Screen::Failed(_), _) => "The party could not be reached.".to_owned(),
    (Screen::Room, PartyPhase::Hosting) => {
      "Share the code. Everyone who joins hears what you play.".to_owned()
    }
    (Screen::Room, _) if party.host_name.is_empty() => "You hear what the room hears.".to_owned(),
    (Screen::Room, _) => format!(
      "Hosted by {}. You hear what the room hears.",
      party.host_name
    ),
  }
}

/// A card: the mock's `.pcard`, `width` points wide with at least `min_height` of content.
fn card<R>(
  ui: &mut Ui,
  palette: &Palette,
  width: f32,
  min_height: f32,
  host: bool,
  add: impl FnOnce(&mut Ui) -> R,
) -> (R, f32) {
  // The host card and the room's: `.pcard.host`, a gradient from `#ffffff14` to `#ffffff06`
  // (160 degrees, drawn straight down), painted under the frame through a reserved slot.
  let slot = ui.painter().add(Shape::Noop);
  // A column of its own, so a card in a row stacks its content.
  let response = ui
    .vertical(|ui| {
      Frame::new()
        .fill(if host {
          Color32::TRANSPARENT
        } else {
          palette.raised
        })
        .stroke(Stroke::new(1.0, palette.hairline))
        .corner_radius(CornerRadius::same(RADIUS))
        .inner_margin(Margin::same(PAD))
        .show(ui, |ui| {
          ui.set_width(width - f32::from(PAD) * 2.0 - 2.0);
          ui.set_min_height(min_height);
          ui.spacing_mut().item_spacing.y = 0.0;
          add(ui)
        })
    })
    .inner;
  if host {
    ui.painter().set(
      slot,
      super::card::gradient_down(
        response.response.rect,
        f32::from(RADIUS),
        Color32::from_white_alpha(0x14),
        Color32::from_white_alpha(0x06),
      ),
    );
  }
  // The height of what is inside, which is what a minimum is set in.
  let frame = f32::from(PAD) * 2.0 + 2.0;
  (response.inner, response.response.rect.height() - frame)
}

/// `.pcard h3` and `.pcard p`.
fn card_head(ui: &mut Ui, palette: &Palette, title: &str, text: &str) {
  ui.label(
    RichText::new(title)
      .font(style::serif(30.8))
      .color(palette.text),
  );
  ui.add_space(6.0);
  ui.label(
    RichText::new(text)
      .font(style::regular(14.0))
      .color(palette.text_2),
  );
  ui.add_space(18.0);
}

fn start(
  ui: &mut Ui,
  party: &PartyView,
  state: &mut State,
  covers: &Covers,
  palette: &Palette,
  intents: &mut Vec<Intent>,
) {
  if !party.available {
    ui.label(
      RichText::new("A listening party needs a Spotify session.")
        .font(style::regular(13.0))
        .color(palette.text_2),
    );
    ui.add_space(12.0);
  }
  let stacked = ui.available_width() < STACK_BELOW;
  let width = if stacked {
    ui.available_width()
  } else {
    (ui.available_width() - GAP) / 2.0
  };
  let min = state.card_height;
  let mut heights = [0.0_f32; 2];
  let pending = state.pending.is_some();
  let mut cards = |ui: &mut Ui| {
    let ((), host) = card(ui, palette, width, min, true, |ui| {
      card_head(
        ui,
        palette,
        "Host a party",
        "You pick the music, everyone hears it at the same moment.",
      );
      if button(
        ui,
        palette,
        Some(Icon::Users),
        "Start a party",
        party.available && !pending,
        Pill::Primary,
      )
      .clicked()
      {
        intents.push(Intent::Host);
      }
    });
    heights[0] = host;
    if stacked {
      ui.add_space(GAP);
    }
    let ((), join) = card(ui, palette, width, min, false, |ui| {
      card_head(
        ui,
        palette,
        "Join a party",
        "Enter the six-character code from the host.",
      );
      join_form(ui, party, state, pending, covers, palette, intents);
    });
    heights[1] = join;
  };
  if stacked {
    cards(ui);
  } else {
    ui.horizontal_top(|ui| {
      ui.spacing_mut().item_spacing.x = GAP;
      cards(ui);
    });
  }
  // Side by side the cards are as tall as the taller one: the next frame sets it.
  let tallest = if stacked {
    0.0
  } else {
    heights[0].max(heights[1])
  };
  if (tallest - state.card_height).abs() > 0.5 {
    state.card_height = tallest;
    ui.ctx().request_repaint();
  }
}

fn join_form(
  ui: &mut Ui,
  party: &PartyView,
  state: &mut State,
  pending: bool,
  covers: &Covers,
  palette: &Palette,
  intents: &mut Vec<Intent>,
) {
  let enabled = party.available;
  let id = Id::unique(CODE_ID);
  if state.focus && enabled {
    ui.memory_mut(|memory| memory.request_focus(id));
    state.focus = false;
  }
  let focused = ui.memory(|memory| memory.has_focus(id));
  let width = ui.available_width().min(CODE_FIELD_WIDTH);
  let mut entered = false;
  // `.codein`: six boxes under one invisible field, which keeps the keyboard, the paste and
  // Enter. The boxes are painted under it through a slot reserved first.
  let slot = ui.painter().add(Shape::Noop);
  let field = ui.allocate_ui_with_layout(
    vec2(width, 60.0),
    Layout::left_to_right(Align::Center),
    |ui| {
      ui.visuals_mut().text_cursor.stroke = Stroke::NONE;
      ui.visuals_mut().selection.bg_fill = Color32::TRANSPARENT;
      ui.spacing_mut().interact_size.y = 60.0;
      let response = ui.add_enabled(
        enabled,
        TextEdit::singleline(&mut state.code)
          .id(id)
          .font(style::bold(25.6))
          .text_color(Color32::TRANSPARENT)
          .frame(Frame::NONE)
          .margin(Margin::ZERO)
          .min_size(vec2(width, 60.0))
          .desired_width(width),
      );
      entered |= pressed_enter(ui, &response);
    },
  );
  let typed = normalize_code(&state.code);
  paint_boxes(
    ui,
    palette,
    slot,
    field.response.rect,
    &typed,
    focused,
    enabled,
  );
  state.code = normalize_code(&state.code);
  ui.add_space(10.0);
  if let Some(account) = state.account.clone() {
    joining_as(
      ui,
      palette,
      covers,
      &account,
      party.account_pic.as_deref(),
      width,
    );
  } else {
    let mut name = state.name.clone();
    let response = prefs::field(ui, palette, &mut name, "Your name", false, enabled, width);
    entered |= pressed_enter(ui, &response);
    state.name = limit_name(&name);
  }
  ui.add_space(18.0);
  let ready = join_request(&state.code, state.join_name()).is_some() && !pending;
  let join = button(
    ui,
    palette,
    None,
    "Join party",
    enabled && ready,
    Pill::Quiet,
  );
  if (enabled && ready) && (join.clicked() || entered) {
    intents.push(Intent::Join);
  }
}

/// `.codein input` ×6: 52 by 60 boxes, 8 apart, radius 12; the box the next character goes into
/// has the highlight border while the field has the keyboard. The typed characters are 25.6 bold.
fn paint_boxes(
  ui: &Ui,
  palette: &Palette,
  slot: eframe::egui::layers::ShapeIdx,
  rect: Rect,
  code: &str,
  focused: bool,
  enabled: bool,
) {
  let gap = 8.0;
  let side = ((rect.width() - gap * 5.0) / CODE_LENGTH as f32).min(52.0);
  let active = code.chars().count().min(CODE_LENGTH - 1);
  let dim = if enabled { 1.0 } else { 0.5 };
  let mut shapes = Vec::new();
  let mut chars = code.chars();
  for index in 0..CODE_LENGTH {
    let cell = Rect::from_min_size(
      pos2(rect.left() + index as f32 * (side + gap), rect.top()),
      vec2(side, rect.height()),
    );
    let on = focused && index == active;
    shapes.push(Shape::rect_filled(
      cell,
      CornerRadius::same(12),
      if on {
        palette.raised_hover
      } else {
        palette.raised
      }
      .gamma_multiply(dim),
    ));
    shapes.push(Shape::rect_stroke(
      cell,
      CornerRadius::same(12),
      Stroke::new(
        1.0,
        if on {
          palette.highlight
        } else {
          palette.hairline
        },
      ),
      StrokeKind::Inside,
    ));
    if let Some(c) = chars.next() {
      ui.painter().text(
        cell.center(),
        Align2::CENTER_CENTER,
        c,
        style::bold(25.6),
        palette.text,
      );
    }
  }
  ui.painter().set(slot, Shape::Vec(shapes));
}

/// Enter in a field that gives up the keyboard for it.
fn pressed_enter(ui: &Ui, response: &Response) -> bool {
  response.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter))
}

fn connecting(ui: &mut Ui, palette: &Palette, cancelling: bool, intents: &mut Vec<Intent>) {
  let width = ui
    .available_width()
    .min(CODE_FIELD_WIDTH + 2.0 * f32::from(PAD) + 2.0);
  card(ui, palette, width, 0.0, false, |ui| {
    ui.horizontal(|ui| {
      ui.spacing_mut().item_spacing.x = 12.0;
      prefs::busy(ui, palette, 18.0);
      ui.label(
        RichText::new(if cancelling {
          "Cancelling…"
        } else {
          "Connecting…"
        })
        .font(style::regular(14.0))
        .color(palette.text_2),
      );
    });
    if !cancelling {
      ui.add_space(18.0);
      if button(ui, palette, None, "Cancel", true, Pill::Quiet).clicked() {
        intents.push(Intent::Leave);
      }
    }
  });
}

fn failed(ui: &mut Ui, error: &str, palette: &Palette, intents: &mut Vec<Intent>) {
  let width = ui
    .available_width()
    .min(CODE_FIELD_WIDTH + 2.0 * f32::from(PAD) + 2.0);
  card(ui, palette, width, 0.0, false, |ui| {
    ui.label(
      RichText::new(error)
        .font(style::regular(14.0))
        .color(palette.error),
    );
    ui.add_space(18.0);
    if button(ui, palette, None, "Back", true, Pill::Quiet).clicked() {
      intents.push(Intent::Back);
    }
  });
}

fn room(
  ui: &mut Ui,
  party: &PartyView,
  state: &mut State,
  covers: &Covers,
  palette: &Palette,
  at: Instant,
  intents: &mut Vec<Intent>,
) {
  let width = ui.available_width();
  card(ui, palette, width, 0.0, true, |ui| {
    // `.code`: the code, big, and the copy button beside it.
    ui.horizontal_wrapped(|ui| {
      ui.spacing_mut().item_spacing = vec2(14.0, 8.0);
      if party.code.is_empty() {
        ui.label(
          RichText::new("Waiting for the code…")
            .font(style::regular(14.0))
            .color(palette.text_2),
        );
      } else {
        code(ui, palette, &party.code);
      }
      let label = copy_label(state.copied, at);
      // As wide as "Copied", so the button does not grow when it says so.
      if button_sized(
        ui,
        palette,
        Some(Icon::Copy),
        label,
        "Copied",
        !party.code.is_empty(),
        Pill::Quiet,
      )
      .clicked()
      {
        intents.push(Intent::Copy);
      }
    });
    if let Some(when) = state.copied {
      let left = COPIED_FOR.saturating_sub(at.saturating_duration_since(when));
      if left.is_zero() {
        state.copied = None;
      }
      // The label goes back to `Copy` once the confirmation is over.
      ui.ctx()
        .request_repaint_after(left + Duration::from_millis(20));
    }
    ui.add_space(20.0);
    // `.members` has no heading in the mock: the cover's badge says how many are in.
    let list = members(party);
    for (index, member) in list.iter().enumerate() {
      member_row(ui, palette, covers, member, index, ui.available_width());
    }
    ui.add_space(16.0);
    controls(ui, party, palette, intents);
    if !party.is_host() {
      ui.add_space(14.0);
      let line = if party.shared_control {
        "Everyone can control playback. Your play, pause, next and previous go to the host."
      } else {
        "The host controls playback. If you pause or skip here, the party puts you back in step."
      };
      ui.label(
        RichText::new(line)
          .font(style::regular(13.0))
          .color(palette.text_2),
      );
    }
  });
}

/// `.code b`: 44.8 px bold with 0.3em between the letters.
fn code(ui: &mut Ui, palette: &Palette, code: &str) {
  let font = style::bold(44.8);
  let spacing = 0.3 * 44.8;
  let galleys: Vec<_> = code
    .chars()
    .map(|c| {
      ui.painter()
        .layout_no_wrap(c.to_string(), font.clone(), palette.text)
    })
    .collect();
  let height = galleys.iter().map(|g| g.size().y).fold(0.0, f32::max);
  // `padding-left: .3em` balances the space after the last letter.
  let width: f32 = galleys.iter().map(|g| g.size().x + spacing).sum::<f32>() + spacing;
  let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
  response.on_hover_text(format!(
    "Room code {}",
    code.chars().map(String::from).collect::<Vec<_>>().join(" ")
  ));
  let mut x = rect.left() + spacing;
  for galley in galleys {
    let step = galley.size().x + spacing;
    ui.painter()
      .galley(pos2(x, rect.top()), galley, palette.text);
    x += step;
  }
}

fn member_row(
  ui: &mut Ui,
  palette: &Palette,
  covers: &Covers,
  member: &Member,
  index: usize,
  width: f32,
) {
  ui.allocate_ui_with_layout(
    vec2(width, MEMBER_HEIGHT),
    Layout::left_to_right(Align::Center),
    |ui| {
      ui.spacing_mut().item_spacing.x = 12.0;
      let (rect, _) = ui.allocate_exact_size(Vec2::splat(AVATAR), Sense::hover());
      avatar(ui, palette, covers, member.pic, member.name, index, rect);
      let badge = member.host.then(|| {
        ui.painter()
          .layout_no_wrap("Host".to_owned(), style::semibold(10.5), palette.on_accent)
      });
      let reserved = badge.as_ref().map_or(0.0, |g| g.size().x + 16.0 + 12.0);
      let name_width = (ui.available_width() - reserved).max(40.0);
      ui.allocate_ui_with_layout(
        vec2(name_width, MEMBER_HEIGHT),
        Layout::left_to_right(Align::Center),
        |ui| {
          ui.add(
            Label::new(
              RichText::new(member.name)
                .font(style::regular(14.0))
                .color(palette.text),
            )
            .truncate(),
          )
          .on_hover_text(member.name);
        },
      );
      if let Some(galley) = badge {
        // `.mem em`: padding 2 and 8, the accent pill.
        let size = galley.size() + vec2(16.0, 4.0);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        ui.painter()
          .rect_filled(rect, CornerRadius::same(99), palette.accent);
        ui.painter().galley(
          rect.center() - galley.size() / 2.0,
          galley,
          palette.on_accent,
        );
      }
    },
  );
}

/// A round avatar in `rect`: the Spotify picture once the cover cache has it (a circle, radius =
/// half the side, like the mock's avatars); until then, and for a member with none, the letters.
fn avatar(
  ui: &Ui,
  palette: &Palette,
  covers: &Covers,
  pic: Option<&str>,
  name: &str,
  index: usize,
  rect: Rect,
) {
  let pic = pic.filter(|url| covers.get(url, Size::Thumb).is_some());
  if let Some(url) = pic {
    widgets::paint_cover(
      ui,
      palette,
      covers,
      Some(url),
      Size::Thumb,
      rect,
      AVATAR / 2.0,
    );
  } else {
    ui.painter()
      .circle_filled(rect.center(), AVATAR / 2.0, AVATARS[index % AVATARS.len()]);
    ui.painter().text(
      rect.center(),
      Align2::CENTER_CENTER,
      initial(name),
      style::bold(11.9),
      AVATAR_INK,
    );
  }
}

/// The join form's "Joining as <name>" line: the user's own avatar and the Spotify display name
/// the join goes out under.
fn joining_as(
  ui: &mut Ui,
  palette: &Palette,
  covers: &Covers,
  name: &str,
  pic: Option<&str>,
  width: f32,
) {
  ui.allocate_ui_with_layout(
    vec2(width, MEMBER_HEIGHT),
    Layout::left_to_right(Align::Center),
    |ui| {
      ui.spacing_mut().item_spacing.x = 12.0;
      let (rect, _) = ui.allocate_exact_size(Vec2::splat(AVATAR), Sense::hover());
      avatar(ui, palette, covers, pic, name, 0, rect);
      ui.add(
        Label::new(
          RichText::new(format!("Joining as {name}"))
            .font(style::regular(14.0))
            .color(palette.text_2),
        )
        .truncate(),
      );
    },
  );
}

/// `.pctl`: the control mode (the host's switch, a guest's read-only view of it) and the button
/// that ends or leaves.
fn controls(ui: &mut Ui, party: &PartyView, palette: &Palette, intents: &mut Vec<Intent>) {
  let options = [
    ("host".to_owned(), "Host controls".to_owned()),
    ("all".to_owned(), "Everyone controls".to_owned()),
  ];
  let current = if party.shared_control { "all" } else { "host" };
  let label = if party.is_host() {
    "End party"
  } else {
    "Leave party"
  };
  let needed = prefs::segmented_width(ui, &options) + prefs::pill_width(ui, label) + 14.0 + 40.0;
  let mut mode = |ui: &mut Ui| {
    if prefs::segmented(
      ui,
      palette,
      &options,
      current,
      party.is_host(),
      Id::unique("party-mode"),
    )
    .is_some()
    {
      intents.push(Intent::ToggleControl);
    }
  };
  let leave = |ui: &mut Ui| button(ui, palette, None, label, true, Pill::Quiet).clicked();
  let mut left = false;
  if ui.available_width() >= needed {
    ui.horizontal(|ui| {
      mode(ui);
      ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        left = leave(ui);
      });
    });
  } else {
    mode(ui);
    ui.add_space(14.0);
    left = leave(ui);
  }
  if left {
    intents.push(Intent::Leave);
  }
}

/// `.btn`: 40 high, padding 20, the label semibold with its icon before it.
fn button(
  ui: &mut Ui,
  palette: &Palette,
  icon: Option<Icon>,
  label: &str,
  enabled: bool,
  look: Pill,
) -> Response {
  button_sized(ui, palette, icon, label, label, enabled, look)
}

/// A button as wide as `widest` would make it, so a label that changes does not move it.
fn button_sized(
  ui: &mut Ui,
  palette: &Palette,
  icon: Option<Icon>,
  label: &str,
  widest: &str,
  enabled: bool,
  look: Pill,
) -> Response {
  let colour = match (look, enabled) {
    (Pill::Primary, true) => palette.on_accent,
    (_, true) => palette.text,
    (_, false) => palette.text_3,
  };
  let galley = ui
    .painter()
    .layout_no_wrap(label.to_owned(), style::semibold(14.0), colour);
  let glyph = if icon.is_some() { 20.0 + 8.0 } else { 0.0 };
  let widest = ui
    .painter()
    .layout_no_wrap(widest.to_owned(), style::semibold(14.0), colour)
    .size()
    .x
    .max(galley.size().x);
  let size = vec2(widest + glyph + 40.0, BUTTON_HEIGHT);
  let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
  let response = ui.interact(
    rect,
    ui.scope_id().with(("party-button", label)),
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
    (Pill::Primary | Pill::Danger, true, true) => mix(palette.accent, Color32::WHITE, 0.1),
    (Pill::Danger, true, false) => palette.accent,
    (Pill::Quiet, true, false) => palette.raised_hover,
    (Pill::Quiet, true, true) => palette.track,
  };
  ui.painter().rect_filled(rect, CornerRadius::same(99), fill);
  let mut x = rect.left() + 20.0;
  if let Some(icon) = icon {
    let glyph_rect = Rect::from_min_size(pos2(x, rect.center().y - 10.0), Vec2::splat(20.0));
    icon.paint(ui.painter(), glyph_rect, colour);
    x += 28.0;
  }
  ui.painter().galley(
    pos2(x, rect.center().y - galley.size().y / 2.0),
    galley,
    colour,
  );
  response
}

#[cfg(test)]
mod tests {
  use super::*;

  fn hosting() -> PartyView {
    PartyView {
      phase: PartyPhase::Hosting,
      code: "ABC123".into(),
      guests: vec!["Nia".into(), "Tomás".into()],
      available: true,
      ..PartyView::default()
    }
  }

  fn guest() -> PartyView {
    PartyView {
      phase: PartyPhase::Joined,
      code: "ABC123".into(),
      host_name: "Nia Okafor".into(),
      guests: vec!["Tomás".into()],
      available: true,
      ..PartyView::default()
    }
  }

  fn typed(code: &str, name: &str) -> State {
    State {
      code: code.into(),
      name: name.into(),
      ..State::default()
    }
  }

  #[test]
  fn a_code_is_upper_case_letters_and_digits_at_most_six() {
    assert_eq!(normalize_code("abc123"), "ABC123");
    assert_eq!(normalize_code(" a-b c1_2 3 xyz"), "ABC123");
    assert_eq!(normalize_code("ä!?"), "");
    assert_eq!(normalize_code("kmq"), "KMQ");
  }

  #[test]
  fn a_join_needs_all_six_characters_and_a_name_that_is_not_blank() {
    assert_eq!(
      join_request("abc123", "  Mo "),
      Some(("ABC123".to_owned(), "Mo".to_owned()))
    );
    assert_eq!(join_request("ABC12", "Mo"), None);
    assert_eq!(join_request("ABC123", "   "), None);
    assert_eq!(join_request("", ""), None);
  }

  #[test]
  fn the_name_is_cut_at_the_engines_limit() {
    assert_eq!(limit_name(&"x".repeat(50)).chars().count(), NAME_LIMIT);
  }

  #[test]
  fn the_host_button_asks_the_engine_to_start_a_party() {
    let view = PartyView::default();
    assert_eq!(
      commands_for(Intent::Host, &view, &State::default()),
      vec![Command::DismissError, Command::act(Action::StartParty)]
    );
  }

  #[test]
  fn the_join_button_carries_the_code_and_the_typed_name_and_remembers_nothing() {
    let view = PartyView::default();
    assert_eq!(
      commands_for(Intent::Join, &view, &typed("ABC123", " Mo ")),
      joined_as("Mo")
    );
    assert!(commands_for(Intent::Join, &view, &typed("AB", "Mo")).is_empty());
  }

  #[test]
  fn leaving_and_cancelling_ask_the_engine_to_leave() {
    assert_eq!(
      commands_for(Intent::Leave, &hosting(), &State::default()),
      vec![Command::act(Action::LeaveParty)]
    );
  }

  #[test]
  fn the_control_switch_works_for_the_host_only() {
    assert_eq!(
      commands_for(Intent::ToggleControl, &hosting(), &State::default()),
      vec![Command::act(Action::TogglePartyControlMode)]
    );
    assert!(commands_for(Intent::ToggleControl, &guest(), &State::default()).is_empty());
  }

  #[test]
  fn the_screen_follows_the_phase_and_shows_a_failure() {
    let mut view = PartyView::default();
    assert_eq!(screen(&view, false), Screen::Start);
    view.phase = PartyPhase::Connecting;
    assert_eq!(screen(&view, false), Screen::Connecting);
    assert_eq!(screen(&hosting(), false), Screen::Room);
    assert_eq!(screen(&guest(), false), Screen::Room);
    let failed = PartyView {
      error: Some("Failed to join party: no such code".into()),
      ..PartyView::default()
    };
    assert_eq!(
      screen(&failed, false),
      Screen::Failed("Failed to join party: no such code")
    );
  }

  #[test]
  fn back_dismisses_the_engines_error_and_a_start_or_join_dismisses_the_old_one_first() {
    let view = PartyView::default();
    let mut state = typed("ABC123", "Mo");
    let at = Instant::now();
    assert_eq!(
      state.press(Intent::Back, &view, at),
      vec![Command::DismissError]
    );
    let host = state.press(Intent::Host, &view, at);
    assert_eq!(host[0], Command::DismissError);
    assert_eq!(host[1], Command::act(Action::StartParty));
    let mut state = typed("ABC123", "Mo");
    let join = state.press(Intent::Join, &view, at);
    assert_eq!(join[0], Command::DismissError);
    assert!(
      matches!(&join[1], Command::Act(action) if matches!(**action, Action::JoinParty { .. }))
    );
  }

  #[test]
  fn a_second_host_or_join_before_the_engine_answered_sends_nothing_until_the_wait_ends() {
    let view = PartyView {
      available: true,
      ..PartyView::default()
    };
    let t0 = Instant::now();
    let mut state = typed("ABC123", "Mo");
    assert!(!state.press(Intent::Host, &view, t0).is_empty());
    assert!(state.pending.is_some());
    assert!(state.press(Intent::Host, &view, t0).is_empty());
    assert!(state.press(Intent::Join, &view, t0).is_empty());
    // The phase moving ends the wait; so does the time passing, in case it was refused.
    state.settle(&hosting(), t0);
    assert!(state.pending.is_none());
    state.press(Intent::Join, &view, t0);
    state.settle(&view, t0 + Duration::from_secs(1));
    assert!(state.pending.is_some());
    state.settle(&view, t0 + PENDING_FOR);
    assert!(state.pending.is_none());
  }

  #[test]
  fn cancelling_shows_cancelling_until_the_party_is_gone_and_dismisses_its_late_failure() {
    let connecting = PartyView {
      phase: PartyPhase::Connecting,
      ..PartyView::default()
    };
    let t0 = Instant::now();
    let mut state = State::default();
    assert_eq!(
      state.press(Intent::Leave, &connecting, t0),
      vec![Command::act(Action::LeaveParty)]
    );
    assert!(state.cancelling);
    assert_eq!(screen(&connecting, true), Screen::Cancelling);
    // The connect landed first: the room is not shown, the cancel still is.
    assert_eq!(screen(&hosting(), true), Screen::Cancelling);
    assert!(state.settle(&hosting(), t0).is_empty());
    assert!(state.cancelling);
    // It failed instead: no failure card, and the error is dismissed unread.
    let failed = PartyView {
      error: Some("Failed to join party: timed out".into()),
      ..PartyView::default()
    };
    assert_eq!(screen(&failed, true), Screen::Start);
    assert_eq!(state.settle(&failed, t0), vec![Command::DismissError]);
    assert!(!state.cancelling);
    assert_eq!(
      screen(&failed, false),
      Screen::Failed("Failed to join party: timed out")
    );
  }

  #[test]
  fn leaving_from_outside_while_connecting_counts_as_a_cancel_and_leaving_a_room_does_not() {
    let mut state = State::default();
    state.note_leave(&hosting());
    assert!(!state.cancelling);
    state.note_leave(&PartyView {
      phase: PartyPhase::Connecting,
      ..PartyView::default()
    });
    assert!(state.cancelling);
  }

  #[test]
  fn the_member_list_has_you_first_and_the_host_marked() {
    let names = |view: &PartyView| {
      members(view)
        .iter()
        .map(|m| (m.name.to_owned(), m.host))
        .collect::<Vec<_>>()
    };
    assert_eq!(
      names(&hosting()),
      vec![
        ("You".to_owned(), true),
        ("Nia".to_owned(), false),
        ("Tomás".to_owned(), false)
      ]
    );
    assert_eq!(
      names(&guest()),
      vec![
        ("You".to_owned(), false),
        ("Nia Okafor".to_owned(), true),
        ("Tomás".to_owned(), false)
      ]
    );
    assert_eq!(hosting().members(), 3);
    assert_eq!(guest().members(), 3);
  }

  #[test]
  fn the_copy_button_says_copied_for_a_moment() {
    let t0 = Instant::now();
    assert_eq!(copy_label(None, t0), "Copy");
    assert_eq!(
      copy_label(Some(t0), t0 + Duration::from_millis(500)),
      "Copied"
    );
    assert_eq!(copy_label(Some(t0), t0 + COPIED_FOR), "Copy");
  }

  #[test]
  fn initials_are_upper_case_and_a_blank_name_has_a_mark() {
    assert_eq!(initial("nia"), "N");
    assert_eq!(initial("Nia Okafor"), "NO");
    assert_eq!(initial("Wren Halloran"), "WH");
    assert_eq!(initial("Bartholomew Maximilian Featherstonehaugh"), "BM");
    assert_eq!(initial(""), "?");
  }

  fn with_account(code: &str, account: Option<&str>, typed: &str) -> State {
    let mut state = State {
      code: code.into(),
      name: typed.into(),
      ..State::default()
    };
    state.take_account(account);
    state
  }

  fn join_of(state: &State) -> Vec<Command> {
    commands_for(Intent::Join, &PartyView::default(), state)
  }

  fn joined_as(name: &str) -> Vec<Command> {
    vec![
      Command::DismissError,
      Command::act(Action::JoinParty {
        code: "ABC123".into(),
        name: name.into(),
      }),
    ]
  }

  #[test]
  fn a_display_name_hides_the_name_field_and_the_join_goes_out_under_it() {
    let state = with_account("ABC123", Some("  Nia Okafor "), "");
    assert_eq!(state.account.as_deref(), Some("Nia Okafor"));
    assert_eq!(join_of(&state), joined_as("Nia Okafor"));
  }

  #[test]
  fn a_saved_old_party_name_is_ignored_by_the_join() {
    // The legacy setting is no longer seeded into the page; even a typed leftover loses.
    let state = with_account("ABC123", Some("Nia"), "Mo");
    assert_eq!(join_of(&state), joined_as("Nia"));
  }

  #[test]
  fn without_a_display_name_the_join_goes_out_under_what_is_typed() {
    for account in [None, Some("   ")] {
      let state = with_account("ABC123", account, " Mo ");
      assert!(state.account.is_none());
      assert_eq!(join_of(&state), joined_as("Mo"));
    }
  }

  #[test]
  fn an_empty_name_is_never_sent() {
    assert!(join_of(&with_account("ABC123", None, "")).is_empty());
    assert!(join_of(&with_account("ABC123", None, "   ")).is_empty());
    assert!(join_of(&with_account("ABC123", Some(" "), "")).is_empty());
    // And a display name does not rescue an incomplete code.
    assert!(join_of(&with_account("AB", Some("Nia"), "")).is_empty());
  }

  #[test]
  fn a_long_display_name_is_cut_at_the_engines_limit() {
    let state = with_account("ABC123", Some(&"x".repeat(50)), "");
    assert_eq!(state.join_name().chars().count(), NAME_LIMIT);
  }

  #[test]
  fn each_member_row_carries_its_own_picture() {
    let view = PartyView {
      account_pic: Some("https://i.scdn.co/image/me".into()),
      host_pic: Some("https://i.scdn.co/image/host".into()),
      guest_pics: vec![None, Some("https://i.scdn.co/image/g2".into())],
      guests: vec!["A".into(), "B".into()],
      ..guest()
    };
    let pics: Vec<_> = members(&view).iter().map(|m| m.pic).collect();
    assert_eq!(
      pics,
      vec![
        Some("https://i.scdn.co/image/me"),
        Some("https://i.scdn.co/image/host"),
        None,
        Some("https://i.scdn.co/image/g2"),
      ]
    );
    // A list shorter than the guests (an old host sent none) leaves them without.
    let none = PartyView {
      guest_pics: Vec::new(),
      ..view
    };
    assert!(members(&none).iter().skip(2).all(|m| m.pic.is_none()));
  }
}
