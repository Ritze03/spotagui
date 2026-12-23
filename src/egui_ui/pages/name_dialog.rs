//! A small dialog that asks for one name (the mock's `.ov` card, as the key cheat sheet draws it):
//! "New playlist" uses it today, and a rename would reuse it prefilled. Enter confirms, Escape,
//! a click outside and "Cancel" cancel. The decision is a pure function over what happened this
//! frame, so it is tested without a window.

use crate::egui_ui::style::{self, Palette};
use crate::egui_ui::widgets::prefs;
use eframe::egui::epaint::Shadow;
use eframe::egui::{
  self, vec2, Align, Color32, Context, Frame, Id, Key, Layout, Margin, Modal, RichText, Stroke,
};

/// The longest playlist name Spotify takes, in characters.
pub const MAX_NAME: usize = 100;

/// The width of the card.
const WIDTH: f32 = 380.0;

/// The longest description Spotify takes, in characters.
pub const MAX_DESCRIPTION: usize = 300;

/// The name the text stands for: trimmed, cut at [`MAX_NAME`] characters, `None` when blank.
pub fn clean(text: &str) -> Option<String> {
  clean_to(text, MAX_NAME)
}

/// [`clean`] with another length limit.
pub fn clean_to(text: &str, max: usize) -> Option<String> {
  let name: String = text.trim().chars().take(max).collect();
  let name = name.trim_end().to_owned();
  (!name.is_empty()).then_some(name)
}

/// What the dialog says after a frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
  /// Still open.
  Open,
  /// The user confirmed this (already cleaned) name.
  Confirm(String),
  Cancel,
}

/// What happened in one frame, as far as the dialog cares.
#[derive(Debug, Clone, Copy, Default)]
pub struct Events {
  pub enter: bool,
  pub confirm_clicked: bool,
  /// Escape, a click outside the card or the Cancel button.
  pub cancel: bool,
}

/// Cancel wins over confirm; a blank name cannot be confirmed (Enter and the button do nothing).
#[cfg(test)]
pub fn decide(text: &str, events: Events) -> Answer {
  decide_with(text, events, false, MAX_NAME)
}

/// [`decide`] for a field that may be left empty (`allow_blank`: a description is cleared by
/// confirming nothing) and has its own length limit.
pub fn decide_with(text: &str, events: Events, allow_blank: bool, max: usize) -> Answer {
  if events.cancel {
    return Answer::Cancel;
  }
  if events.enter || events.confirm_clicked {
    match clean_to(text, max) {
      Some(name) => return Answer::Confirm(name),
      None if allow_blank => return Answer::Confirm(String::new()),
      None => {}
    }
  }
  Answer::Open
}

/// The dialog: what it asks, what its button says and the text so far.
#[derive(Debug, Clone)]
pub struct NameDialog {
  pub title: &'static str,
  pub confirm: &'static str,
  pub hint: &'static str,
  pub text: String,
  /// Confirming an empty field is an answer (a description cleared).
  pub allow_blank: bool,
  /// The most characters the field takes.
  pub max: usize,
  /// Said in place of the field while the text to edit is not known: nothing can be typed or
  /// confirmed then.
  pub wait: Option<String>,
  id: Id,
}

impl NameDialog {
  /// `initial` prefills the field (a rename passes the current name).
  pub fn new(
    title: &'static str,
    confirm: &'static str,
    hint: &'static str,
    initial: &str,
  ) -> Self {
    NameDialog {
      title,
      confirm,
      hint,
      text: initial.to_owned(),
      allow_blank: false,
      max: MAX_NAME,
      wait: None,
      id: Id::unique("name-dialog"),
    }
  }

  /// A dialog for the description: it may be emptied and takes [`MAX_DESCRIPTION`] characters.
  pub fn description(initial: &str) -> Self {
    NameDialog {
      allow_blank: true,
      max: MAX_DESCRIPTION,
      ..NameDialog::new("Edit description", "Save", "Description", initial)
    }
  }

  /// Draws the dialog over the window for one frame.
  pub fn show(&mut self, ctx: &Context, palette: &Palette) -> Answer {
    let frame = Frame::new()
      .fill(palette.popup)
      .stroke(Stroke::new(1.0, palette.hairline))
      .corner_radius(18.0)
      .inner_margin(Margin::symmetric(24, 22))
      .shadow(Shadow {
        offset: [0, 40],
        blur: 80,
        spread: 0,
        color: Color32::BLACK,
      });
    let mut events = Events::default();
    let modal = Modal::new(self.id)
      .backdrop_color(Color32::from_black_alpha(0xa6))
      .frame(frame)
      .show(ctx, |ui| {
        ui.set_width(WIDTH - 50.0);
        ui.spacing_mut().item_spacing = vec2(10.0, 0.0);
        ui.label(
          RichText::new(self.title)
            .font(style::serif(26.0))
            .color(palette.text),
        );
        ui.add_space(14.0);
        if let Some(wait) = &self.wait {
          ui.add(
            egui::Label::new(
              RichText::new(wait)
                .font(style::regular(13.0))
                .color(palette.text_2),
            )
            .wrap(),
          );
          ui.add_space(16.0);
          ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            prefs::pill_button(ui, palette, self.confirm, false, prefs::Pill::Primary);
            events.cancel |=
              prefs::pill_button(ui, palette, "Cancel", true, prefs::Pill::Quiet).clicked();
          });
          return;
        }
        let field = prefs::field(
          ui,
          palette,
          &mut self.text,
          self.hint,
          false,
          true,
          WIDTH - 50.0,
        );
        if let Some((end, _)) = self.text.char_indices().nth(self.max) {
          self.text.truncate(end);
        }
        if !field.has_focus() && !field.lost_focus() {
          field.request_focus();
        }
        events.enter = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        ui.add_space(16.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
          let ready = self.allow_blank || clean_to(&self.text, self.max).is_some();
          events.confirm_clicked =
            prefs::pill_button(ui, palette, self.confirm, ready, prefs::Pill::Primary).clicked();
          events.cancel |=
            prefs::pill_button(ui, palette, "Cancel", true, prefs::Pill::Quiet).clicked();
        });
      });
    events.cancel |= modal.should_close();
    decide_with(&self.text, events, self.allow_blank, self.max)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn pressed(enter: bool, confirm: bool, cancel: bool) -> Events {
    Events {
      enter,
      confirm_clicked: confirm,
      cancel,
    }
  }

  #[test]
  fn a_name_is_trimmed_and_a_blank_one_is_nothing() {
    assert_eq!(clean("  Night Drive  "), Some("Night Drive".to_owned()));
    assert_eq!(clean("   "), None);
    assert_eq!(clean(""), None);
  }

  #[test]
  fn a_name_is_cut_at_the_length_spotify_takes_by_characters_not_bytes() {
    let long = "é".repeat(MAX_NAME + 30);
    let cut = clean(&long).unwrap();
    assert_eq!(cut.chars().count(), MAX_NAME);
    assert_eq!(clean(&"a".repeat(MAX_NAME)).unwrap().len(), MAX_NAME);
  }

  #[test]
  fn enter_or_the_button_confirms_the_trimmed_name() {
    assert_eq!(
      decide(" Road ", pressed(true, false, false)),
      Answer::Confirm("Road".into())
    );
    assert_eq!(
      decide("Road", pressed(false, true, false)),
      Answer::Confirm("Road".into())
    );
  }

  #[test]
  fn a_blank_name_cannot_be_confirmed_and_nothing_happening_keeps_it_open() {
    assert_eq!(decide("  ", pressed(true, true, false)), Answer::Open);
    assert_eq!(decide("Road", pressed(false, false, false)), Answer::Open);
  }

  #[test]
  fn escape_or_cancel_closes_and_wins_over_a_confirm_in_the_same_frame() {
    assert_eq!(decide("Road", pressed(false, false, true)), Answer::Cancel);
    assert_eq!(decide("Road", pressed(true, true, true)), Answer::Cancel);
  }

  #[test]
  fn a_description_dialog_confirms_an_empty_field_as_a_clear_and_cuts_at_its_own_limit() {
    let mut dialog = NameDialog::description("old words");
    assert_eq!(dialog.text, "old words");
    assert!(dialog.allow_blank);
    assert_eq!(
      decide_with("  ", pressed(true, false, false), true, MAX_DESCRIPTION),
      Answer::Confirm(String::new())
    );
    assert_eq!(
      decide_with("  ", pressed(true, false, false), false, MAX_NAME),
      Answer::Open
    );
    dialog.text = "é".repeat(MAX_DESCRIPTION + 20);
    let Answer::Confirm(text) =
      decide_with(&dialog.text, pressed(true, false, false), true, dialog.max)
    else {
      panic!("confirms")
    };
    assert_eq!(text.chars().count(), MAX_DESCRIPTION);
  }

  #[test]
  fn a_dialog_starts_with_the_prefilled_text() {
    let dialog = NameDialog::new("Rename playlist", "Rename", "Playlist name", "Old name");
    assert_eq!(dialog.text, "Old name");
  }
}
