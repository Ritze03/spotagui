//! The Soloist setup panel. One entry function, [`show`], takes the `Ui`, the snapshot and the
//! palette and returns commands, so it can sit in the content area today and in a Preferences
//! page later. It reads only the published `SettingsView` (rows built from the engine's schema)
//! and the status line; it never sees the API key. What the user types into the key field lives
//! in [`State`] until Save, which sends it and clears it.

use crate::core::action::{Action, SettingInput};
use crate::egui_ui::link::Command;
use crate::egui_ui::model::{
  Pairing, Phase, PlaybackEngine, RowValue, SettingRow, SettingsView, Snapshot, StatusView,
};
use crate::egui_ui::style::{self, Palette};
use crate::egui_ui::widgets::prefs::{self, Note, Pill, Tone};
use eframe::egui::{Id, RichText, Ui};

pub const ENGINE: &str = "behavior.playback_engine";
pub const PATH: &str = "behavior.soloist_path";
pub const KEY: &str = "behavior.soloist_api_key";
pub const QUALITY: &str = "behavior.soloist_audio_quality";
pub const BITRATE: &str = "behavior.streaming_bitrate";

/// The widest a line of running text gets (the notice, the steps); rows fill the pane.
const TEXT: f32 = 640.0;
/// The key row's control (field, Save, Clear), at most this wide, and the gap between them.
const KEY_CONTROL: f32 = 420.0;
const KEY_GAP: f32 = 8.0;

/// The quality row that applies to the engine the config names: Soloist's audio quality, or
/// librespot's bitrate. Without the Soloist rows (no build for this system) it is librespot.
pub fn quality_id(settings: &SettingsView) -> &'static str {
  if engine_is_soloist(settings) {
    QUALITY
  } else {
    BITRATE
  }
}

/// The engine row names Soloist.
pub fn engine_is_soloist(settings: &SettingsView) -> bool {
  settings.has_soloist
    && matches!(
      settings.row(ENGINE).map(|row| &row.value),
      Some(RowValue::Choice { value, .. }) if value == super::engine_choice::SOLOIST
    )
}

/// What the panel remembers between frames: the text typed into the key field, only here and
/// only until Save or Clear. Not `Debug`, so no log line or assertion can print it.
#[derive(Default)]
pub struct State {
  key: String,
  /// The key field had the focus when it was last drawn: Escape then only leaves the field.
  key_focused: bool,
}

impl State {
  /// Whether the key field is being edited, so Escape must not close the page.
  pub fn editing(&self) -> bool {
    self.key_focused
  }

  /// Save: the typed key leaves with the command and is not kept, saved or not.
  fn submit_key(&mut self) -> Option<Command> {
    let command = save_key(&self.key);
    self.key.clear();
    command
  }

  /// Clear: an empty key removes the saved one, and the field empties too.
  fn clear_key(&mut self) -> Command {
    self.key.clear();
    clear_key()
  }

  #[cfg(test)]
  pub fn typed(text: &str) -> State {
    State {
      key: text.to_owned(),
      key_focused: false,
    }
  }

  #[cfg(test)]
  pub fn editing_with(text: &str) -> State {
    State {
      key: text.to_owned(),
      key_focused: true,
    }
  }

  #[cfg(test)]
  pub fn is_empty(&self) -> bool {
    self.key.is_empty()
  }
}

/// The download button works when the row's requirement is met and no download runs.
pub fn download_enabled(row: &SettingRow) -> bool {
  row.enabled && row.button.as_ref().is_some_and(|button| !button.busy)
}

/// The Save button works with a key typed in and the requirement met.
pub fn save_enabled(row: &SettingRow, typed: &str) -> bool {
  row.enabled && !typed.trim().is_empty()
}

/// `SetSetting` for a choice row. The engine writes `config.yml` itself and, for the engine row,
/// applies the change at runtime, so no `SaveSettings` follows.
pub fn choose(id: &str, value: &str) -> Command {
  Command::act(Action::SetSetting {
    id: id.to_owned(),
    value: SettingInput::Text(value.to_owned()),
  })
}

/// The press of a row's button: the download, or "get a key" (the engine opens the browser).
pub fn press(id: &str) -> Command {
  Command::act(Action::PressSettingButton { id: id.to_owned() })
}

/// Save: the typed key, trimmed, to the engine's own private write. Blank sends nothing.
pub fn save_key(text: &str) -> Option<Command> {
  let key = text.trim();
  (!key.is_empty()).then(|| choose(KEY, key))
}

/// Clear: an empty key removes the saved one.
pub fn clear_key() -> Command {
  choose(KEY, "")
}

/// The mock's top bitrate segment reads `320 kbps`; the others stay bare numbers.
fn quality_label(row_id: &str, option: &crate::egui_ui::model::ChoiceOption) -> String {
  if row_id == BITRATE && option.value == "320" {
    format!("{} kbps", option.label)
  } else {
    option.label.clone()
  }
}

fn options_of(row: &SettingRow) -> (String, Vec<(String, String)>) {
  match &row.value {
    RowValue::Choice { value, options } => (
      value.clone(),
      options
        .iter()
        .map(|option| (option.value.clone(), quality_label(&row.id, option)))
        .collect(),
    ),
    _ => (String::new(), Vec::new()),
  }
}

/// The footer line: which engine plays now. Nothing when nothing plays through an engine: the
/// engine row and the pairing line above already say what is selected and how far Soloist got.
pub fn engine_status(playing: Option<PlaybackEngine>) -> Option<String> {
  playing.map(|engine| format!("Playing with {}", engine.name()))
}

/// What to say when there are no Soloist rows.
fn unavailable(phase: &Phase) -> &'static str {
  if *phase == Phase::Running {
    "Soloist is not available in this build or on this system (Spotify has no Soloist build for Intel Macs)."
  } else {
    "Waiting for the engine to start…"
  }
}

pub fn show(ui: &mut Ui, view: &Snapshot, palette: &Palette, state: &mut State) -> Vec<Command> {
  let mut commands = Vec::new();
  let settings = &*view.settings;
  ui.vertical(|ui| {
    explanation(ui, palette, settings);
    if !settings.has_soloist {
      ui.add_space(14.0);
      ui.label(
        RichText::new(unavailable(&view.phase))
          .font(style::regular(13.0))
          .color(palette.text_2),
      );
      return;
    }
    engine_section(ui, palette, settings, &mut commands);
    player_section(ui, palette, settings, &view.status, &mut commands);
    key_section(ui, palette, settings, state, &mut commands);
    pairing_section(ui, palette, settings);
    status_section(ui, palette, view);
  });
  commands
}

fn quiet(ui: &mut Ui, palette: &Palette, text: &str) {
  // Running text stays readable: a line wraps at `TEXT` even when the pane is wider.
  ui.scope(|ui| {
    ui.set_max_width(ui.available_width().min(TEXT));
    ui.label(
      RichText::new(text)
        .font(style::regular(13.0))
        .color(palette.text_2),
    );
  });
}

/// Step one: what Soloist is and when it is needed, and the three setup steps: the web GUI's offer text.
fn explanation(ui: &mut Ui, palette: &Palette, settings: &SettingsView) {
  ui.add_space(4.0);
  if settings.texts.body.is_empty() {
    return;
  }
  quiet(ui, palette, &settings.texts.body);
  ui.add_space(6.0);
  for step in &settings.texts.steps {
    quiet(ui, palette, step);
  }
}

fn choice_control(
  ui: &mut Ui,
  palette: &Palette,
  row: &SettingRow,
  dropdown: bool,
  commands: &mut Vec<Command>,
) {
  let (value, options) = options_of(row);
  let id = Id::unique(("choice", &row.id));
  let picked = if dropdown {
    prefs::select(ui, palette, &options, &value, row.enabled, id)
  } else {
    prefs::segmented(ui, palette, &options, &value, row.enabled, id)
  };
  if let Some(raw) = picked {
    commands.push(choose(&row.id, &raw));
  }
}

/// The natural width of a choice row's control.
fn choice_width(ui: &Ui, row: &SettingRow, dropdown: bool) -> f32 {
  let (_, options) = options_of(row);
  if dropdown {
    prefs::select_width(ui, &options)
  } else {
    prefs::segmented_width(ui, &options)
  }
}

fn hint_note(row: &SettingRow) -> Vec<Note> {
  row
    .hint
    .iter()
    .map(|hint| Note::new(hint.clone(), Tone::Quiet))
    .collect()
}

/// Playback engine (step two): the engine's row; a change applies at runtime (no restart when Native
/// Streaming is on), and the engine says so in its status line.
fn engine_section(
  ui: &mut Ui,
  palette: &Palette,
  settings: &SettingsView,
  commands: &mut Vec<Command>,
) {
  let Some(row) = settings.row(ENGINE) else {
    return;
  };
  // No heading: the row's own name says it.
  ui.add_space(14.0);
  let width = choice_width(ui, row, true);
  let mut notes = hint_note(row);
  if let Some(warning) = super::engine_choice::librespot_warning(settings) {
    notes.push(Note::new(warning, Tone::Bad));
  }
  prefs::row(
    ui,
    palette,
    &row.name,
    &row.description,
    &notes,
    width,
    |ui| choice_control(ui, palette, row, true, commands),
  );
}

/// Step three: the Soloist player: installed or not, where, and the download.
fn player_section(
  ui: &mut Ui,
  palette: &Palette,
  settings: &SettingsView,
  status: &StatusView,
  commands: &mut Vec<Command>,
) {
  let Some(row) = settings.row(PATH) else {
    return;
  };
  prefs::heading(ui, palette, "Player");
  let busy = row.button.as_ref().is_some_and(|button| button.busy);
  let mut notes = hint_note(row);
  let path = match &row.value {
    RowValue::Text(path) => path.as_str(),
    _ => "",
  };
  if busy {
    // The engine reports the download's progress through its status line; nothing else is said
    // about the player while it runs.
    if let Some(message) = &status.message {
      notes.push(Note::new(message.clone(), Tone::Quiet));
    }
  } else {
    notes.push(if settings.installed {
      Note::new("Installed", Tone::Good)
    } else if path.is_empty() {
      Note::new("Not installed", Tone::Quiet)
    } else {
      Note::new("Not found at the saved path; download it again.", Tone::Bad)
    });
    if !path.is_empty() {
      notes.push(Note::new(path, Tone::Quiet));
    }
  }
  let width = row.button.as_ref().map_or(0.0, |button| {
    prefs::pill_width(ui, &button.label) + if button.busy { 24.0 } else { 0.0 }
  });
  prefs::row(
    ui,
    palette,
    &row.name,
    &row.description,
    &notes,
    width,
    |ui| {
      if let Some(button) = &row.button {
        let enabled = download_enabled(row);
        if prefs::pill_button(ui, palette, &button.label, enabled, Pill::Quiet).clicked() {
          commands.push(press(PATH));
        }
        if button.busy {
          prefs::busy(ui, palette, 16.0);
        }
      }
    },
  );
}

/// Step four: the API key: where to get one, a masked field to paste it, Save and Clear.
fn key_section(
  ui: &mut Ui,
  palette: &Palette,
  settings: &SettingsView,
  state: &mut State,
  commands: &mut Vec<Command>,
) {
  let Some(row) = settings.row(KEY) else {
    return;
  };
  prefs::heading(ui, palette, "Access");
  let set = matches!(row.value, RowValue::Secret { set: true });
  let mut notes = hint_note(row);
  notes.push(match (set, settings.key_from_env) {
    (_, true) => Note::new(settings.texts.key_env.clone(), Tone::Good),
    (true, false) => Note::new("A key is saved.", Tone::Good),
    (false, false) => Note::new("No key yet.", Tone::Quiet),
  });
  let width = row
    .button
    .as_ref()
    .map_or(0.0, |button| prefs::pill_width(ui, &button.label));
  prefs::row(
    ui,
    palette,
    &row.name,
    &row.description,
    &notes,
    width,
    |ui| {
      if let Some(button) = &row.button {
        if prefs::pill_button(ui, palette, &button.label, row.enabled, Pill::Quiet).clicked() {
          commands.push(press(KEY));
        }
      }
    },
  );
  let width = ui.available_width().min(KEY_CONTROL);
  prefs::row(ui, palette, "Paste the key", "", &[], width, |ui| {
    // Right to left: Clear, Save, then the field takes the rest. The row's own room under the
    // control (a stacked control would otherwise sit 2 points above the hairline).
    ui.set_min_height(prefs::ROW_MIN);
    ui.spacing_mut().item_spacing.x = KEY_GAP;
    if prefs::pill_button(ui, palette, "Clear", row.enabled && set, Pill::Quiet).clicked() {
      commands.push(state.clear_key());
    }
    let ready = save_enabled(row, &state.key);
    if prefs::pill_button(ui, palette, "Save", ready, Pill::Primary).clicked() {
      commands.extend(state.submit_key());
    }
    let room = ui.available_width();
    let response = prefs::field(
      ui,
      palette,
      &mut state.key,
      "Soloist API key",
      true,
      row.enabled,
      room,
    );
    state.key_focused = response.has_focus();
  });
}

/// Step five: pairing: the engine's step text with this app's device name, and the live state.
fn pairing_section(ui: &mut Ui, palette: &Palette, settings: &SettingsView) {
  prefs::heading(ui, palette, "Pairing");
  for step in &settings.texts.pair_steps {
    quiet(ui, palette, step);
  }
  ui.add_space(6.0);
  let (text, colour) = match settings.pairing {
    Pairing::Waiting => (settings.texts.waiting.as_str(), palette.highlight_text),
    Pairing::Paired => (settings.texts.paired.as_str(), palette.highlight_text),
    Pairing::Starting => ("Starting Soloist…", palette.text_2),
    Pairing::Off => ("Soloist is not running.", palette.text_3),
  };
  // The download's ring is the one on screen while a download runs.
  let download_busy = settings
    .row(PATH)
    .and_then(|row| row.button.as_ref())
    .is_some_and(|button| button.busy);
  ui.horizontal(|ui| {
    if pairing_ring(settings.pairing, download_busy) {
      prefs::busy(ui, palette, 14.0);
    }
    ui.label(RichText::new(text).font(style::regular(13.0)).color(colour));
  });
}

/// Whether the pairing line shows a busy ring: while it waits or starts, unless a download's ring
/// is already turning.
pub fn pairing_ring(pairing: Pairing, download_busy: bool) -> bool {
  !download_busy && matches!(pairing, Pairing::Waiting | Pairing::Starting)
}

/// The streaming quality row of the engine in use: Soloist's audio quality, or
/// librespot's bitrate. The other engine's row is not shown.
pub fn quality_section(
  ui: &mut Ui,
  palette: &Palette,
  settings: &SettingsView,
  commands: &mut Vec<Command>,
) {
  let Some(row) = settings.row(quality_id(settings)) else {
    return;
  };
  let width = choice_width(ui, row, false);
  prefs::row(
    ui,
    palette,
    &row.name,
    &row.description,
    &hint_note(row),
    width,
    |ui| choice_control(ui, palette, row, false, commands),
  );
}

/// Step seven: the live status: the active engine and the engine's last message.
fn status_section(ui: &mut Ui, palette: &Palette, view: &Snapshot) {
  if let Some(line) = engine_status(view.playback.engine) {
    ui.add_space(18.0);
    quiet(ui, palette, &line);
  }
  let status = &*view.status;
  if let Some(message) = &status.message {
    let colour = if status.is_error {
      palette.error
    } else {
      palette.text_2
    };
    ui.label(
      RichText::new(message)
        .font(style::regular(13.0))
        .color(colour),
    );
  }
  if !status.api_error.is_empty() && status.message.as_deref() != Some(status.api_error.as_str()) {
    ui.label(
      RichText::new(&status.api_error)
        .font(style::regular(13.0))
        .color(palette.error),
    );
  }
}

#[cfg(test)]
mod tests;
