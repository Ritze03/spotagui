//! The Library > Local files page's rows: the folder the Local files list is made from (a typed
//! path), what the scan says about it, and "Rescan".
//!
//! The folder is the engine's `behavior.local_music_path`, shared with the terminal app, so the
//! window writes it through `Action::SetSetting` like every engine row and never keeps a copy: the
//! field shows what the runtime published (`Snapshot.local.folder`) until the user types. A path
//! has no folder picker (no dependency for one); the field takes the full path, and a leading `~`
//! is expanded here because the engine uses the text as saved.

use super::{Env, Out, State};
use crate::core::action::{Action, SettingInput};
use crate::egui_ui::link::{Command, Load, LocalSwitch};
use crate::egui_ui::model::{LocalState, LocalStatus, Snapshot, LOCAL_FOLDER};
use crate::egui_ui::settings::{LocalSwitches, LocalView};
use crate::egui_ui::style::Palette;
use crate::egui_ui::widgets::prefs::{self, Note, Pill, Tone};
use eframe::egui::{Id, Ui};
use std::path::Path;

/// The widest the folder row's field and Save get (the rest of the row is the name and the note).
const COLUMN: f32 = 440.0;

/// What the typed path is, between frames.
#[derive(Default)]
pub struct Folder {
  /// The text typed, once the user changed it; none shows the saved folder.
  edit: Option<String>,
  /// The field had the focus when it was last drawn: Escape then only leaves the field.
  focused: bool,
}

impl Folder {
  /// The path field is being edited, so Escape must only leave the field.
  pub fn editing(&self) -> bool {
    self.focused
  }

  /// A field holding `text` that the user typed (the tests' stand-in for typing).
  #[cfg(test)]
  pub fn typed(text: &str) -> Folder {
    Folder {
      edit: Some(text.to_owned()),
      focused: false,
    }
  }

  /// What the field shows: the typed text, else the folder the engine holds.
  fn shown(&self, status: &LocalStatus) -> String {
    self.edit.clone().unwrap_or_else(|| status.folder.clone())
  }
}

/// What the scan says about the folder, as the row's note.
pub fn note(status: &LocalStatus) -> Note {
  let tone = match status.state {
    LocalState::Ready => Tone::Good,
    LocalState::Missing | LocalState::Empty => Tone::Bad,
    LocalState::NoFolder | LocalState::NotScanned | LocalState::Scanning { .. } => Tone::Quiet,
  };
  Note::new(status.line(), tone)
}

/// The command that sets the music folder to what was typed: the text trimmed, `~` expanded with
/// `home`. Blank sends nothing: a cleared setting would not stay cleared (the engine falls back to
/// the system's music folder at the next start).
pub fn save_command(text: &str, home: Option<&Path>) -> Option<Command> {
  let text = text.trim();
  if text.is_empty() {
    return None;
  }
  let path = crate::infra::local::expand_home(text, home);
  Some(Command::act(Action::SetSetting {
    id: LOCAL_FOLDER.to_owned(),
    value: SettingInput::Text(path.to_string_lossy().into_owned()),
  }))
}

/// Whether Save has something to save: a typed path that is not the folder already held.
fn save_enabled(typed: &str, status: &LocalStatus) -> bool {
  let typed = typed.trim();
  !typed.is_empty() && typed != status.folder
}

/// The quiet note on "Play local songs" when it has no effect: a mixed playlist runs only with
/// Soloist as the engine (`core/app/mixed_playlist.rs`). *Why:* with librespot the switch would
/// otherwise look on and do nothing.
fn play_note(soloist: bool) -> Vec<Note> {
  if soloist {
    Vec::new()
  } else {
    vec![Note::new("Needs Soloist.", Tone::Quiet)]
  }
}

/// One of the page's switches: the row, greyed out when `enabled` is false, sending
/// `Command::LocalSwitch(which, next)` on a click.
fn switch_row(
  ui: &mut Ui,
  palette: &Palette,
  (name, description): (&str, &str),
  (which, on): (LocalSwitch, bool),
  enabled: bool,
  notes: &[Note],
  commands: &mut Vec<Command>,
) {
  ui.add_enabled_ui(enabled, |ui| {
    prefs::row(ui, palette, name, description, notes, 40.0, |ui| {
      if let Some(next) = prefs::switch(
        ui,
        palette,
        on,
        enabled,
        Id::unique(match which {
          LocalSwitch::Use => "prefs-local-use",
          LocalSwitch::ScanAtStart => "prefs-local-scan-at-start",
          LocalSwitch::PlayMixed => "prefs-local-play-mixed",
          LocalSwitch::AllowAdding => "prefs-local-allow-adding",
        }),
      ) {
        commands.push(Command::LocalSwitch(which, next));
      }
    });
  });
}

/// The Local files page: "Use local files" on top, then the folder, the scan, and what local
/// songs do inside Spotify playlists. Every row below the first is greyed out (and does nothing)
/// while the first is off. *Why off by default:* the owner wants new features off so that
/// updating changes nothing.
pub fn rows(
  ui: &mut Ui,
  view: &Snapshot,
  state: &mut State,
  palette: &Palette,
  env: &Env,
  out: &mut Out,
) {
  let switches = env.local;
  let on = switches.enabled;
  let status = &*view.local;
  switch_row(
    ui,
    palette,
    (
      "Use local files",
      "Adds a Local files playlist to the Library with every song in your music folder.",
    ),
    (LocalSwitch::Use, on),
    true,
    &[],
    &mut out.commands,
  );
  // The folder: one row, the scan's state as its note, the path field and Save as the control.
  ui.add_enabled_ui(on, |ui| {
    let note = if on {
      note(status)
    } else {
      Note::new("Not scanned", Tone::Quiet)
    };
    let width = (ui.available_width() * 0.6).clamp(260.0, COLUMN);
    let mut text = state.folder.shown(status);
    let mut changed = false;
    let mut submit = false;
    prefs::row(ui, palette, "Music folder", "", &[note], width, |ui| {
      // Right to left: Save, then the field takes the rest.
      let ready = on && save_enabled(&text, status);
      if prefs::pill_button(ui, palette, "Save", ready, Pill::Primary).clicked() {
        submit = ready;
      }
      // The gap between the field and Save, taken before the field's width is.
      ui.add_space(8.0);
      let room = ui.available_width();
      let response = prefs::field(
        ui,
        palette,
        &mut text,
        "/path/to/your/music",
        false,
        on,
        room,
      );
      changed = response.changed();
      state.folder.focused = response.has_focus();
      // Enter in the field saves, as Save does.
      if response.lost_focus() && ui.input(|input| input.key_pressed(eframe::egui::Key::Enter)) {
        submit = ready;
      }
    });
    if changed {
      state.folder.edit = Some(text.clone());
    }
    if submit {
      let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
      out.commands.extend(save_command(&text, home.as_deref()));
      state.folder.edit = None;
    }
  });
  switch_row(
    ui,
    palette,
    (
      "Scan when spotagui starts",
      "Off: the folder is only read when you press Rescan.",
    ),
    (LocalSwitch::ScanAtStart, switches.scan_at_start),
    on,
    &[],
    &mut out.commands,
  );
  let scanning = status.is_scanning();
  ui.add_enabled_ui(on, |ui| {
    let width = prefs::pill_width(ui, "Rescan");
    prefs::row(
      ui,
      palette,
      "Rescan the folder",
      "Read it again after adding or removing songs.",
      &[],
      width,
      |ui| {
        if prefs::pill_button(ui, palette, "Rescan", on && !scanning, Pill::Quiet).clicked() {
          out.commands.push(Command::Load(Load::LocalFiles));
        }
      },
    );
  });
  show_as_row(ui, palette, switches, &mut out.commands);
  prefs::heading(ui, palette, "In Spotify playlists");
  switch_row(
    ui,
    palette,
    (
      "Play local songs",
      "Plays them at their place between the Spotify songs. The last 0.4 s of the song before can be cut. Off: they are skipped.",
    ),
    (LocalSwitch::PlayMixed, switches.play_mixed),
    on,
    &play_note(crate::egui_ui::volume::soloist_selected()),
    &mut out.commands,
  );
  switch_row(
    ui,
    palette,
    (
      "Allow adding local songs",
      "Sends the song\u{2019}s title, artist, album and length to Spotify, never the file or its path. A song without tags is sent with its file name as the title.",
    ),
    (LocalSwitch::AllowAdding, switches.allow_adding),
    on,
    &[],
    &mut out.commands,
  );
}

const ONE_LIST: &str = "one-list";
const FOLDERS: &str = "folders";

/// "Show as": the Local files page as the folders of the music folder, as they are on disk (the
/// default), or as one list of every song. Greyed out with "Use local files" off; applies at once.
fn show_as_row(
  ui: &mut Ui,
  palette: &Palette,
  switches: LocalSwitches,
  commands: &mut Vec<Command>,
) {
  let options = [
    (ONE_LIST.to_owned(), "One list".to_owned()),
    (FOLDERS.to_owned(), "Folders".to_owned()),
  ];
  let value = if switches.folders { FOLDERS } else { ONE_LIST };
  ui.add_enabled_ui(switches.enabled, |ui| {
    let width = prefs::segmented_width(ui, &options);
    prefs::row(
      ui,
      palette,
      "Show as",
      "Folders: shows the subfolders of your music folder as they are on disk. A playlist-cover.png, .jpg or .jpeg in a subfolder becomes its cover. Without one, the cover is made from its songs' covers.",
      &[],
      width,
      |ui| {
        let picked = prefs::segmented(
          ui,
          palette,
          &options,
          value,
          switches.enabled,
          Id::unique("prefs-local-view"),
        );
        match picked.as_deref() {
          Some(ONE_LIST) => commands.push(Command::LocalView(LocalView::OneList)),
          Some(FOLDERS) => commands.push(Command::LocalView(LocalView::Folders)),
          _ => {}
        }
      },
    );
  });
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::path::PathBuf;

  fn status(state: LocalState, folder: &str, songs: usize) -> LocalStatus {
    LocalStatus {
      enabled: true,
      folder: folder.to_owned(),
      state,
      songs,
      ..LocalStatus::default()
    }
  }

  #[test]
  fn play_local_songs_says_it_needs_soloist_unless_soloist_is_the_engine() {
    let note = play_note(false);
    assert_eq!(note.len(), 1);
    assert_eq!(
      (note[0].text.as_str(), note[0].tone),
      ("Needs Soloist.", Tone::Quiet)
    );
    assert!(play_note(true).is_empty());
  }

  #[test]
  fn the_note_says_what_the_scan_found_in_the_tone_it_deserves() {
    let ready = note(&status(LocalState::Ready, "/m", 1204));
    assert_eq!(
      (ready.text.as_str(), ready.tone),
      ("1204 songs", Tone::Good)
    );
    let one = note(&status(LocalState::Ready, "/m", 1));
    assert_eq!(one.text, "1 song");
    let scanning = note(&status(LocalState::Scanning { done: 0, total: 0 }, "/m", 0));
    assert_eq!(
      (scanning.text.as_str(), scanning.tone),
      ("Scanning…", Tone::Quiet)
    );
    let reading = note(&status(
      LocalState::Scanning {
        done: 64,
        total: 900,
      },
      "/m",
      0,
    ));
    assert_eq!(reading.text, "Reading 64 of 900 songs…");
    let missing = note(&status(LocalState::Missing, "/m", 0));
    assert_eq!(
      (missing.text.as_str(), missing.tone),
      ("Folder not found", Tone::Bad)
    );
    let empty = note(&status(LocalState::Empty, "/m", 0));
    assert_eq!(
      (empty.text.as_str(), empty.tone),
      ("No songs found", Tone::Bad)
    );
    assert_eq!(
      note(&status(LocalState::NoFolder, "", 0)).text,
      "No music folder set"
    );
  }

  #[test]
  fn saving_sets_the_engines_music_folder_with_the_tilde_expanded_and_blank_sends_nothing() {
    let home = PathBuf::from("/home/someone");
    assert_eq!(
      save_command("  ~/Music ", Some(&home)),
      Some(Command::act(Action::SetSetting {
        id: "behavior.local_music_path".into(),
        value: SettingInput::Text("/home/someone/Music".into()),
      }))
    );
    assert_eq!(
      save_command("/data/Music/", None),
      Some(Command::act(Action::SetSetting {
        id: "behavior.local_music_path".into(),
        value: SettingInput::Text("/data/Music/".into()),
      }))
    );
    assert_eq!(save_command("   ", Some(&home)), None);
  }

  #[test]
  fn save_waits_for_a_path_that_differs_from_the_held_folder() {
    let held = status(LocalState::Ready, "/m", 3);
    assert!(!save_enabled("/m", &held));
    assert!(!save_enabled("  ", &held));
    assert!(save_enabled("/other", &held));
  }
}
