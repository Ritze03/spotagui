//! Rename, describe, delete: what the window offers on a playlist besides playing it. The three
//! places that list playlists (the page's "…" menu, a card's right-click menu, the rail's rows)
//! only *ask* ([`ask`]); one [`Dialogs`] in the shell shows the dialog and sends the commands, so
//! the three cannot disagree and a dialog opened from the rail also works on the player screen of
//! the small layout.
//!
//! Why a request in the egui memory and not a callback: the rows are drawn deep inside lists that
//! return only commands, and the dialogs must be drawn over the whole window once per frame.
//!
//! Ownership: only a playlist the user created (`LibraryView::owned`) can be renamed, described
//! or deleted. Any other one in the library (followed, collaborative) offers "Remove from library".
//! Deleting one's own playlist is, on Spotify, the same call as leaving a followed one
//! (`Call::DeletePlaylist`), and the window forgets it only once Spotify has done it.
//!
//! The description editor always starts from what Spotify holds: the engine keeps no description
//! of a user's own playlist, so the dialog asks for it (`Call::ReadDescription`) and takes no
//! typing and no Save before the answer. *Why:* it used to open empty, and Save then wiped a text
//! the window had never read.

use super::name_dialog::{clean_to, Answer, NameDialog, MAX_DESCRIPTION};
use crate::egui_ui::link::{Call, Command};
use crate::egui_ui::model::{
  Cached, Card, CardKind, CollectionView, Collections, LibraryView, Snapshot,
};
use crate::egui_ui::style::{self, Palette};
use crate::egui_ui::widgets::{prefs, Icon};
use eframe::egui::epaint::Shadow;
use eframe::egui::{
  self, vec2, Align, Color32, Context, Frame, Id, Layout, Margin, Modal, RichText, Stroke, Ui,
};
use std::sync::Arc;

/// The playlist a request is about.
#[derive(Debug, Clone, PartialEq)]
pub struct Playlist {
  pub uri: String,
  pub name: String,
  pub owned: bool,
}

/// One line of the playlist menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
  Rename,
  Describe,
  Delete,
  /// The same call as [`Item::Delete`] for a playlist that is not the user's own.
  Leave,
}

impl Item {
  pub fn label(self) -> &'static str {
    match self {
      Item::Rename => "Rename",
      Item::Describe => "Edit description",
      Item::Delete => "Delete playlist",
      Item::Leave => "Remove from library",
    }
  }

  /// Glyphs already in the icon set: the set has no pencil and no bin, so a rename keeps the
  /// lines glyph the page's menu always used, the description the prompt's, a delete the cross
  /// and a removal the minus.
  pub fn icon(self) -> Icon {
    match self {
      Item::Rename => Icon::Lyrics,
      Item::Describe => Icon::Prompt,
      Item::Delete => Icon::Close,
      Item::Leave => Icon::Minus,
    }
  }

  pub fn ask_for(self, playlist: Playlist) -> Ask {
    match self {
      Item::Rename => Ask::Rename(playlist),
      Item::Describe => Ask::Describe(playlist),
      Item::Delete | Item::Leave => Ask::Delete(playlist),
    }
  }
}

/// The lines the menu of a playlist lists.
pub fn items(owned: bool) -> Vec<Item> {
  if owned {
    vec![Item::Rename, Item::Describe, Item::Delete]
  } else {
    vec![Item::Leave]
  }
}

/// What a row asks the shell for.
#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
  Rename(Playlist),
  Describe(Playlist),
  /// Delete (an owned playlist) or remove from the library, after a confirmation.
  Delete(Playlist),
}

fn request_id() -> Id {
  Id::unique("playlist-manage-request")
}

fn known_id() -> Id {
  Id::unique("playlist-manage-known")
}

/// A row asks for a dialog.
pub fn ask(ctx: &Context, ask: Ask) {
  ctx.data_mut(|data| data.insert_temp(request_id(), ask));
  ctx.request_repaint();
}

/// What the rows of a frame can read about playlists without being handed the snapshot.
#[derive(Clone)]
struct Known {
  library: Arc<LibraryView>,
  /// What plays now, as `card_menu::playing_identity` names it (for "Switch context").
  playing: Option<String>,
  /// The lists the window holds, for the songs a switch shows at once.
  collections: Arc<Collections>,
  cached: Arc<Vec<Cached>>,
}

/// Once a frame, before the rows: makes the library reachable for
/// [`playlist_of`].
pub fn share(ctx: &Context, view: &Snapshot) {
  let known = Known {
    library: Arc::clone(&view.library),
    playing: super::card_menu::playing_identity(view),
    collections: Arc::clone(&view.collections),
    cached: Arc::clone(&view.cached),
  };
  ctx.data_mut(|data| data.insert_temp(known_id(), known));
}

/// The playlist a card stands for, as the dialogs need it, or `None` for a card that is not a
/// playlist or before the window has shared what it knows.
pub fn playlist_of(ctx: &Context, card: &Card) -> Option<Playlist> {
  if card.kind != CardKind::Playlist || !card.uri.starts_with("spotify:playlist:") {
    return None;
  }
  let known: Known = ctx.data(|data| data.get_temp(known_id()))?;
  // Only a playlist of the library can be left or deleted (a card of Spotify's own shelves is not).
  if !known
    .library
    .playlist_cards()
    .iter()
    .any(|held| held.uri == card.uri)
  {
    return None;
  }
  Some(Playlist {
    uri: card.uri.clone(),
    name: card.name.clone(),
    owned: known.library.owned.contains(&card.uri),
  })
}

/// The same lines for the page's own "…" menu, drawn by the page in its popup: `rows` gets each
/// item to draw (true when clicked).
pub fn page_items(ctx: &Context, playlist: &Playlist, mut row: impl FnMut(Item) -> bool) -> bool {
  let mut clicked = false;
  for item in items(playlist.owned) {
    if row(item) {
      self::ask(ctx, item.ask_for(playlist.clone()));
      clicked = true;
    }
  }
  clicked
}

enum Active {
  Rename(String, String, NameDialog),
  /// The playlist, the description Spotify holds (once it is read) and the editor.
  Describe(String, Option<String>, NameDialog),
  Delete(Playlist),
}

/// The dialog on screen, if any. One at a time: a new request replaces it.
#[derive(Default)]
pub struct Dialogs {
  active: Option<Active>,
}

impl Dialogs {
  /// Whether a dialog is up: the Escape that closes it must not also leave the page.
  pub fn is_open(&self) -> bool {
    self.active.is_some()
  }

  /// Opens the delete confirmation at once, for a test of the shell's key rules.
  #[cfg(test)]
  pub fn open_delete_for_test(&mut self, playlist: Playlist) {
    self.active = Some(Active::Delete(playlist));
  }

  /// The description of `playlist` arrived: an editor waiting for it takes it as its text, or
  /// says that it could not be read and stays without a Save.
  pub fn description_read(&mut self, playlist: &str, text: Result<String, String>) {
    if let Some(Active::Describe(uri, held @ None, dialog)) = self.active.as_mut() {
      if uri == playlist {
        match text {
          Ok(text) => {
            *dialog = NameDialog::description(&text);
            *held = Some(text);
          }
          Err(why) => dialog.wait = Some(format!("Could not read the description: {why}")),
        }
      }
    }
  }

  /// Takes a pending request and draws the open dialog for one frame; returns what to send.
  pub fn show(&mut self, ctx: &Context, palette: &Palette) -> Vec<Command> {
    let asked: Option<Ask> = ctx.data_mut(|data| {
      let asked = data.get_temp(request_id());
      data.remove::<Ask>(request_id());
      asked
    });
    let mut commands = Vec::new();
    if let Some(asked) = asked {
      self.active = Some(match asked {
        Ask::Rename(p) => Active::Rename(
          p.uri,
          p.name.clone(),
          NameDialog::new("Rename playlist", "Rename", "Playlist name", &p.name),
        ),
        Ask::Describe(p) => {
          commands.push(Command::Call(Call::ReadDescription {
            playlist: p.uri.clone(),
          }));
          let mut dialog = NameDialog::description("");
          dialog.wait = Some("Reading the description\u{2026}".to_owned());
          Active::Describe(p.uri, None, dialog)
        }
        Ask::Delete(p) => Active::Delete(p),
      });
    }
    let Some(active) = self.active.as_mut() else {
      return commands;
    };
    let close = match active {
      Active::Rename(uri, old, dialog) => match dialog.show(ctx, palette) {
        Answer::Open => false,
        Answer::Cancel => true,
        Answer::Confirm(name) => {
          if name != *old {
            commands.push(Command::Call(Call::RenamePlaylist {
              playlist: uri.clone(),
              name,
            }));
          }
          true
        }
      },
      Active::Describe(uri, held, dialog) => match dialog.show(ctx, palette) {
        Answer::Open => false,
        Answer::Cancel => true,
        Answer::Confirm(description) => {
          // Compared as the editor cleans a text, so opening it and pressing Save sends nothing.
          let same = held
            .as_ref()
            .is_none_or(|held| clean_to(held, MAX_DESCRIPTION).unwrap_or_default() == description);
          if !same {
            commands.push(Command::Call(Call::DescribePlaylist {
              playlist: uri.clone(),
              description,
            }));
          }
          true
        }
      },
      Active::Delete(playlist) => match confirm_delete(ctx, palette, playlist) {
        Verdict::Open => false,
        Verdict::Cancel => true,
        Verdict::Delete => {
          commands.push(Command::Call(Call::DeletePlaylist {
            playlist: playlist.uri.clone(),
            name: playlist.name.clone(),
          }));
          true
        }
      },
    };
    if close {
      self.active = None;
    }
    commands
  }
}

/// What the confirmation says after a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
  Open,
  Delete,
  Cancel,
}

/// Only the red button deletes. Enter does nothing (a keystroke meant for a text field must
/// never destroy a playlist) and Escape, a click outside and "Cancel" cancel, and win.
pub fn decide_delete(delete_clicked: bool, cancel: bool) -> Verdict {
  if cancel {
    Verdict::Cancel
  } else if delete_clicked {
    Verdict::Delete
  } else {
    Verdict::Open
  }
}

/// The wording of the confirmation: title, explanation and the red button's label.
pub fn delete_text(playlist: &Playlist) -> (String, &'static str, &'static str) {
  if playlist.owned {
    (
      format!("Delete {}?", playlist.name),
      "It leaves your library. Spotify keeps it for a while, so it can be restored from your account page.",
      "Delete",
    )
  } else {
    (
      format!("Remove {} from your library?", playlist.name),
      "The playlist stays on Spotify; you can follow it again at any time.",
      "Remove",
    )
  }
}

const WIDTH: f32 = 380.0;

fn confirm_delete(ctx: &Context, palette: &Palette, playlist: &Playlist) -> Verdict {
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
  let (title, body, button) = delete_text(playlist);
  let mut delete = false;
  let mut cancel = false;
  let modal = Modal::new(Id::unique("playlist-delete-confirm"))
    .backdrop_color(Color32::from_black_alpha(0xa6))
    .frame(frame)
    .show(ctx, |ui: &mut Ui| {
      ui.set_width(WIDTH - 50.0);
      ui.spacing_mut().item_spacing = vec2(10.0, 0.0);
      ui.add(
        egui::Label::new(
          RichText::new(title)
            .font(style::serif(24.0))
            .color(palette.text),
        )
        .wrap(),
      );
      ui.add_space(10.0);
      ui.add(
        egui::Label::new(
          RichText::new(body)
            .font(style::regular(13.0))
            .color(palette.text_2),
        )
        .wrap(),
      );
      ui.add_space(18.0);
      ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        delete = prefs::pill_button(ui, palette, button, true, prefs::Pill::Danger).clicked();
        cancel |= prefs::pill_button(ui, palette, "Cancel", true, prefs::Pill::Quiet).clicked();
      });
    });
  cancel |= modal.should_close();
  decide_delete(delete, cancel)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::egui_ui::demo;

  fn playlist(owned: bool) -> Playlist {
    Playlist {
      uri: "spotify:playlist:p".into(),
      name: "Night Drive".into(),
      owned,
    }
  }

  #[test]
  fn an_owned_playlist_offers_rename_description_and_delete_and_another_one_only_a_removal() {
    assert_eq!(
      items(true),
      [Item::Rename, Item::Describe, Item::Delete],
      "own"
    );
    assert_eq!(items(false), [Item::Leave], "followed or collaborative");
  }

  #[test]
  fn the_confirmation_says_delete_for_an_own_playlist_and_remove_for_another() {
    let (title, _, button) = delete_text(&playlist(true));
    assert_eq!((title.as_str(), button), ("Delete Night Drive?", "Delete"));
    let (title, _, button) = delete_text(&playlist(false));
    assert_eq!(
      (title.as_str(), button),
      ("Remove Night Drive from your library?", "Remove")
    );
  }

  #[test]
  fn only_the_red_button_deletes_and_a_cancel_in_the_same_frame_wins() {
    assert_eq!(decide_delete(false, false), Verdict::Open);
    assert_eq!(decide_delete(true, false), Verdict::Delete);
    assert_eq!(decide_delete(true, true), Verdict::Cancel);
    assert_eq!(decide_delete(false, true), Verdict::Cancel);
  }

  fn frame(
    ctx: &Context,
    palette: &Palette,
    dialogs: &mut Dialogs,
    events: Vec<egui::Event>,
  ) -> Vec<Command> {
    let input = egui::RawInput {
      screen_rect: Some(egui::Rect::from_min_size(
        egui::pos2(0.0, 0.0),
        vec2(800.0, 600.0),
      )),
      events,
      ..Default::default()
    };
    let mut done = Vec::new();
    let mut output = ctx.run_ui(input, |ui| {
      let _ = ui;
      done = dialogs.show(ui.ctx(), palette);
    });
    output.textures_delta.clear();
    done
  }

  #[test]
  fn enter_does_not_confirm_a_delete_and_escape_closes_it() {
    let ctx = Context::default();
    style::install(&ctx);
    let palette = Palette::NEUTRAL;
    let mut dialogs = Dialogs::default();
    ask(&ctx, Ask::Delete(playlist(true)));
    frame(&ctx, &palette, &mut dialogs, vec![]);
    assert!(dialogs.is_open());
    let key = |key, pressed| egui::Event::Key {
      key,
      physical_key: Some(key),
      pressed,
      repeat: false,
      modifiers: egui::Modifiers::NONE,
    };
    let done = frame(
      &ctx,
      &palette,
      &mut dialogs,
      vec![key(egui::Key::Enter, true), key(egui::Key::Enter, false)],
    );
    assert!(dialogs.is_open(), "Enter leaves the question open");
    assert!(done.is_empty());
    frame(
      &ctx,
      &palette,
      &mut dialogs,
      vec![key(egui::Key::Escape, true), key(egui::Key::Escape, false)],
    );
    assert!(!dialogs.is_open(), "Escape cancels");
  }

  /// The editor of "Night Drive", open after its request went out.
  fn describing() -> (Context, Dialogs) {
    let ctx = Context::default();
    style::install(&ctx);
    let mut dialogs = Dialogs::default();
    ask(&ctx, Ask::Describe(playlist(true)));
    let sent = frame(&ctx, &Palette::NEUTRAL, &mut dialogs, vec![]);
    let read = Command::Call(Call::ReadDescription {
      playlist: "spotify:playlist:p".into(),
    });
    assert_eq!(sent, vec![read], "Spotify is asked what it holds");
    // The field takes the focus one frame later.
    frame(&ctx, &Palette::NEUTRAL, &mut dialogs, vec![]);
    (ctx, dialogs)
  }

  fn press(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::Key {
      key,
      physical_key: Some(key),
      pressed: true,
      repeat: false,
      modifiers,
    }
  }

  fn text_of(dialogs: &Dialogs) -> &str {
    match dialogs.active.as_ref() {
      Some(Active::Describe(_, _, dialog)) => &dialog.text,
      _ => panic!("the editor is open"),
    }
  }

  #[test]
  fn a_description_that_is_not_read_yet_cannot_be_typed_over_or_saved() {
    let (ctx, mut dialogs) = describing();
    let attempt = |dialogs: &mut Dialogs| {
      let typed = frame(
        &ctx,
        &Palette::NEUTRAL,
        dialogs,
        vec![egui::Event::Text("x".into())],
      );
      let enter = vec![press(egui::Key::Enter, egui::Modifiers::NONE)];
      let saved = frame(&ctx, &Palette::NEUTRAL, dialogs, enter);
      assert!(typed.is_empty() && saved.is_empty(), "nothing is sent");
      assert_eq!(text_of(dialogs), "");
    };
    attempt(&mut dialogs);
    dialogs.description_read("spotify:playlist:p", Err("no connection".into()));
    attempt(&mut dialogs);
    assert!(dialogs.is_open(), "it says why, until it is closed");
  }

  #[test]
  fn the_description_editor_opens_with_the_real_text_and_saves_only_a_change_an_empty_one_too() {
    let real = "  Songs for the road, 1999 - 2004 ";
    let open = || {
      let (ctx, mut dialogs) = describing();
      dialogs.description_read("spotify:playlist:other", Ok("not mine".into()));
      dialogs.description_read("spotify:playlist:p", Ok(real.into()));
      frame(&ctx, &Palette::NEUTRAL, &mut dialogs, vec![]);
      frame(&ctx, &Palette::NEUTRAL, &mut dialogs, vec![]);
      assert_eq!(text_of(&dialogs), real);
      (ctx, dialogs)
    };
    let enter = || vec![press(egui::Key::Enter, egui::Modifiers::NONE)];
    let (ctx, mut dialogs) = open();
    let sent = frame(&ctx, &Palette::NEUTRAL, &mut dialogs, enter());
    assert!(sent.is_empty(), "unchanged");
    assert!(!dialogs.is_open());
    // Emptied on purpose: the empty text is saved.
    let (ctx, mut dialogs) = open();
    let wipe = vec![
      press(egui::Key::A, egui::Modifiers::COMMAND),
      press(egui::Key::Backspace, egui::Modifiers::NONE),
    ];
    frame(&ctx, &Palette::NEUTRAL, &mut dialogs, wipe);
    let sent = frame(&ctx, &Palette::NEUTRAL, &mut dialogs, enter());
    assert_eq!(
      sent,
      vec![Command::Call(Call::DescribePlaylist {
        playlist: "spotify:playlist:p".into(),
        description: String::new(),
      })]
    );
  }

  #[test]
  fn a_card_knows_whether_the_user_owns_it_and_what_the_open_page_says_about_it() {
    let ctx = Context::default();
    let mut view = Snapshot::default();
    let mut library = demo::library();
    library.owned = vec!["spotify:playlist:pl0".into()];
    view.library = Arc::new(library);
    share(&ctx, &view);
    let card = |uri: &str, kind| Card {
      kind,
      uri: uri.into(),
      name: "N".into(),
      sub: String::new(),
      image_url: None,
      pinned: false,
    };
    let own = playlist_of(&ctx, &card("spotify:playlist:pl0", CardKind::Playlist)).unwrap();
    assert!(own.owned);
    let other = playlist_of(&ctx, &card("spotify:playlist:pl1", CardKind::Playlist)).unwrap();
    assert!(!other.owned);
    assert!(
      playlist_of(&ctx, &card("spotify:playlist:unknown", CardKind::Playlist)).is_none(),
      "not in the library"
    );
    assert!(playlist_of(&ctx, &card("spotify:album:a", CardKind::Album)).is_none());
    assert!(playlist_of(&ctx, &card("spotify:user:me:folder:f", CardKind::Folder)).is_none());
  }
}

/// The library as the window last shared it (for menus that list folders).
pub fn library(ctx: &Context) -> Option<Arc<LibraryView>> {
  ctx
    .data(|data| data.get_temp::<Known>(known_id()))
    .map(|known| known.library)
}

/// What plays now, as the window last shared it.
pub fn playing(ctx: &Context) -> Option<String> {
  ctx
    .data(|data| data.get_temp::<Known>(known_id()))
    .and_then(|known| known.playing)
}

/// The songs of the playlist or album `uri` in a page the window holds, the live one first.
pub fn held_list(ctx: &Context, uri: &str) -> Option<Arc<CollectionView>> {
  let known: Known = ctx.data(|data| data.get_temp(known_id()))?;
  let held = &known.collections;
  let live = [&held.playlist, &held.album].into_iter().flatten();
  let cached = known.cached.iter().map(|cached| &cached.view);
  let found = live
    .chain(cached)
    .find(|view| view.len() > 0 && view.context_uri().as_deref() == Some(uri))
    .cloned();
  found
}
