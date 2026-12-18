//! Paints the track menu with egui's own popup and submenu machinery, in the house popup style
//! (the mock's `.morem`: the popup colour, a hairline, a 10 point radius, 6 points of padding,
//! rows with rounded hover fills). The popup opens at the pointer on a secondary click, flips and
//! clamps inside the window, closes on a click outside or Escape, and only one is open at a time.

use super::{entries, run, Act, Entry, Outcome, Place, Subject};
use crate::egui_ui::cache::Mark;
use crate::egui_ui::model::LibraryView;
use crate::egui_ui::style::{self, Palette};
use crate::egui_ui::widgets::{prefs, Icon};
use eframe::egui::epaint::Shadow;
use eframe::egui::menu::{MenuState, SubMenu};
use eframe::egui::style::StyleModifier;
use eframe::egui::{
  self, pos2, vec2, Color32, CornerRadius, Id, Margin, PointerButton, Popup, PopupCloseBehavior,
  Pos2, Rect, Response, ScrollArea, Sense, SetOpenCommand, Stroke, Ui, Vec2,
};
use std::time::Duration;

/// `.morem button`: 36 high, 12 of padding, a 16 px icon column and a 12 gap before the label.
const ROW: f32 = 36.0;
const PAD: f32 = 12.0;
const ICON: f32 = 17.0;
const LABEL_AT: f32 = PAD + ICON + 12.0;
const ARROW: f32 = 14.0;
/// The content width of the menu and of its submenus.
pub const WIDTH: f32 = 244.0;
const SUB_WIDTH: f32 = 264.0;
const LIST_HEIGHT: f32 = 260.0;
/// "Copied" shows this long before the menu closes.
const FLASH: f64 = 0.7;

/// What the menus draw with.
pub struct Env<'a> {
  pub palette: &'a Palette,
  /// Where the playlists to add to come from.
  pub library: &'a LibraryView,
}

fn popup_id(response: &Response) -> Id {
  Popup::default_response_id(response)
}

/// The menu of `response`'s row is open: the row stays marked while it is.
pub fn is_open(response: &Response) -> bool {
  Popup::is_id_open(&response.ctx, popup_id(response))
}

/// The state one opening keeps (the filter, the focus request, the copy flash) starts over.
fn reset(ctx: &egui::Context, id: Id) {
  ctx.data_mut(|data| {
    data.remove::<String>(id.with("filter"));
    data.remove::<bool>(id.with("focused"));
    data.remove::<f64>(id.with("copied"));
    data.remove::<Vec<String>>(added_id(id));
    data.remove::<usize>(level_id(id));
    data.remove::<Pos2>(id.with("at"));
    data.remove::<(Subject, Place)>(id.with("subject"));
  });
}

/// `.morem`'s look for the popup and every submenu it opens (they inherit this style).
pub fn popup_style(palette: Palette) -> StyleModifier {
  StyleModifier::new(move |style| {
    style.spacing.menu_margin = Margin::same(6);
    style.spacing.item_spacing = Vec2::ZERO;
    style.visuals.menu_corner_radius = CornerRadius::same(10);
    style.visuals.window_fill = palette.popup;
    style.visuals.window_stroke = Stroke::new(1.0, palette.hairline);
    style.visuals.popup_shadow = Shadow {
      offset: [0, 20],
      blur: 40,
      spread: 0,
      color: Color32::from_black_alpha(190),
    };
  })
}

/// The row's menu: opens on its secondary click (or, with `key`, from the keyboard beside the
/// row), and returns what was chosen. `build` says what the menu is for; it is called once per opening
/// (the first frame the menu is open) and its answer is kept until the menu opens again.
pub fn show(
  response: &Response,
  key: bool,
  env: &Env,
  build: impl FnOnce() -> (Subject, Place),
) -> Option<Outcome> {
  let ctx = &response.ctx;
  let id = popup_id(response);
  let open = Popup::is_id_open(ctx, id);
  // The press is read from the input, not the response: a label inside the row (a truncated
  // title) can take the hover from the row's own response while the pointer is still on it.
  let secondary = response.contains_pointer()
    && ctx.input(|input| input.pointer.button_clicked(PointerButton::Secondary));
  let command = if secondary || key {
    reset(ctx, id);
    if key {
      // From the keyboard the menu hangs beside the row, not at the pointer.
      let at = pos2(response.rect.left() + 56.0, response.rect.center().y);
      ctx.data_mut(|data| data.insert_temp(id.with("at"), at));
      Popup::open_id(ctx, id);
    }
    Some(SetOpenCommand::Bool(true))
  } else if response.clicked() {
    Some(SetOpenCommand::Bool(false))
  } else {
    None
  };
  if !open && command.is_none() {
    return None;
  }
  // A key opening placed the popup already; the memory keeps it open.
  let command = if key { None } else { command };
  let palette = *env.palette;
  let keyed: Option<Pos2> = ctx.data(|data| data.get_temp(id.with("at")));
  let popup = Popup::menu(response).open_memory(command);
  let inner = match keyed {
    Some(at) => popup.at_position(at),
    None => popup.at_pointer_fixed(),
  }
  .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
  .style(popup_style(palette))
  .gap(2.0)
  .show(|ui| {
    // What was right-clicked, frozen at the opening: the song playing, or a list under the
    // menu, may change while it is open, and the menu still acts on the one it was opened on.
    let frozen: Option<(Subject, Place)> = ui.data(|data| data.get_temp(id.with("subject")));
    let (subject, place) = frozen.unwrap_or_else(|| {
      let pair = build();
      ui.data_mut(|data| data.insert_temp(id.with("subject"), pair.clone()));
      pair
    });
    let tracks = tracks_of(&subject);
    ui.data_mut(|data| data.insert_temp(id.with("tracks"), tracks));
    let list = entries(&subject, &place);
    let act = body(ui, env, id, &place, &list, subject.heading())?;
    let mut outcome = run(&act, &subject, &place);
    if let Some(text) = outcome.copy.take() {
      ui.ctx().copy_text(text);
    }
    if let Some((url, name)) = outcome.show.take() {
      crate::egui_ui::widgets::open_image(ui.ctx(), &url, &name);
    }
    if let Some(request) = outcome.info.take() {
      crate::egui_ui::pages::track_info::ask(ui.ctx(), request);
    }
    Some(outcome)
  })?;
  inner.inner
}

/// A window narrower than this has no room for a submenu beside its parent (two popups, their
/// gap and a margin each side), so the submenu takes the parent's place.
const NARROW_BELOW: f32 = (WIDTH + 12.0) + (SUB_WIDTH + 12.0) + 2.0 + 16.0;

fn narrow(window_width: f32) -> bool {
  window_width < NARROW_BELOW
}

/// The entry (an index into the list) whose submenu replaces the list in a narrow window.
fn level_id(id: Id) -> Id {
  id.with("level")
}

/// Back from a drilled-in submenu: the list again, and the filter asks for focus afresh.
fn leave(ui: &Ui, id: Id) {
  ui.data_mut(|data| {
    data.remove::<usize>(level_id(id));
    data.remove::<bool>(id.with("focused"));
  });
}

/// The playlists added to in this opening of the menu (Ctrl+click keeps it open).
fn added_id(id: Id) -> Id {
  id.with("added")
}

/// A click that adds to a playlist with Ctrl held keeps the menu open, to add to the next one;
/// every other choice closes it (a copy waits to say "Copied" first).
pub fn keeps_open(act: &Act, ctrl: bool) -> bool {
  ctrl
    && matches!(
      act,
      Act::AddTo(_) | Act::AddNew { .. } | Act::RemoveFrom { .. }
    )
}

/// Remembers a playlist the menu added to; true the first time.
pub fn note_added(added: &mut Vec<String>, playlist: &str) -> bool {
  let first = !added.iter().any(|held| held == playlist);
  if first {
    added.push(playlist.to_owned());
  }
  first
}

/// What a playlist takes for the songs the menu acts on (`Subject::playlist_uri`): the one row's,
/// or each selected row's in order. A song file is its `spotify:local:` entry here, never `file://`.
fn tracks_of(subject: &Subject) -> Vec<String> {
  let one = |subject: &Subject| {
    subject
      .playlist_uri
      .clone()
      .filter(|uri| crate::egui_ui::model::can_add_to_playlist(uri))
  };
  if subject.group.is_empty() {
    one(subject).into_iter().collect()
  } else {
    subject
      .group
      .iter()
      .filter_map(|member| one(&member.subject))
      .collect()
  }
}

/// One playlist of an "Add to playlist" list, with its check mark from the membership record (full:
/// all the tracks are in, dim: some; unknown or none: off, full once added in this opening) and
/// its tooltip. Returns what a click on it means ([`pick_for`]). Shared by the menu and the
/// collection page's own picker.
pub fn playlist_row(
  ui: &mut Ui,
  palette: &Palette,
  id: Id,
  (uri, name): (&str, &str),
  label: &str,
  (tracks, added): (&[String], &[String]),
  record: Option<&crate::egui_ui::cache::Membership>,
) -> Option<Act> {
  let mark = record.map_or(Mark::Unknown, |record| record.mark(uri, tracks));
  let check = match mark {
    Mark::All => Check::Full,
    Mark::Some => Check::Dim,
    _ if added.iter().any(|held| held == uri) => Check::Full,
    _ => Check::Off,
  };
  let tip = match mark {
    Mark::All => "Already in it: click adds another copy, Ctrl+click takes it out",
    Mark::Some => "Some of them are in it: click adds the rest",
    _ => "",
  };
  let response = row_checked(ui, palette, id, (None, label), false, check);
  let response = if tip.is_empty() {
    response
  } else {
    response.on_hover_text(tip)
  };
  response.clicked().then(|| {
    let ctrl = ui.input(|input| input.modifiers.command);
    let missing = tracks
      .iter()
      .filter(|track| record.and_then(|record| record.contains(uri, track)) != Some(true))
      .cloned()
      .collect();
    pick_for(mark, (uri, name), tracks, missing, ctrl)
  })
}

/// What a playlist's check mark does when clicked, given what the record knows of it for the
/// menu's tracks (`all`): a playlist that holds them all gets them again on a plain click (Spotify
/// allows duplicates, and a track played from a playlist is always in it) and gives them up only
/// on Ctrl+click; one that holds some gets the missing ones, any other gets them all.
pub(super) fn pick_for(
  mark: Mark,
  (playlist, name): (&str, &str),
  all: &[String],
  missing: Vec<String>,
  ctrl: bool,
) -> Act {
  match mark {
    Mark::All if ctrl => Act::RemoveFrom {
      playlist: playlist.to_owned(),
      name: name.to_owned(),
    },
    Mark::All => Act::AddNew {
      playlist: playlist.to_owned(),
      uris: all.to_vec(),
    },
    Mark::Some => Act::AddNew {
      playlist: playlist.to_owned(),
      uris: missing,
    },
    Mark::Unknown | Mark::None => Act::AddTo(playlist.to_owned()),
  }
}

fn body(
  ui: &mut Ui,
  env: &Env,
  id: Id,
  place: &Place,
  list: &[Entry],
  heading: Option<String>,
) -> Option<Act> {
  ui.set_width(WIDTH);
  if let Some(text) = heading {
    ui.add_sized(
      vec2(WIDTH, 26.0),
      egui::Label::new(
        egui::RichText::new(text)
          .font(style::medium(12.0))
          .color(env.palette.text_2),
      ),
    );
  }
  let narrow = narrow(ui.ctx().content_rect().width());
  let level: Option<usize> = ui.data(|data| data.get_temp(level_id(id)));
  let drilled = level.and_then(|n| list.get(n)).filter(|_| narrow);
  let mut act = None;
  if let Some(entry) = drilled {
    act = drilled_ui(ui, env, id, place, entry);
  } else {
    let mut group = list.first().map_or(0, Entry::group);
    for (n, entry) in list.iter().enumerate() {
      if entry.group() != group {
        group = entry.group();
        divider(ui, env.palette);
      }
      let key = ui.scope_id().with(("entry", n));
      act = act.or(entry_ui(ui, env, id, key, (n, entry), place, narrow));
    }
  }
  if list.is_empty() {
    ui.label(
      egui::RichText::new("Nothing to do with this one.")
        .font(style::regular(13.0))
        .color(env.palette.text_2),
    );
  }
  // The copy keeps the menu a moment to say "Copied".
  if let Some(chosen) = act.as_ref() {
    let ctrl = ui.input(|input| input.modifiers.command);
    if keeps_open(chosen, ctrl) {
      match chosen {
        Act::AddTo(playlist) => {
          ui.data_mut(|data| {
            note_added(data.get_temp_mut_or_default(added_id(id)), playlist);
          });
        }
        // The picker's own "added" note would keep the mark on after the removal.
        Act::RemoveFrom { playlist, .. } => {
          ui.data_mut(|data| {
            data
              .get_temp_mut_or_default::<Vec<String>>(added_id(id))
              .retain(|held| held != playlist);
          });
        }
        _ => {}
      }
    } else if *chosen != Act::CopyLink {
      ui.close();
    }
  }
  act
}

/// A submenu shown in place of the list (narrow windows): "‹ Back" first, and Escape goes back
/// one level before it closes the menu.
fn drilled_ui(ui: &mut Ui, env: &Env, id: Id, place: &Place, entry: &Entry) -> Option<Act> {
  let escape = ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
  let back = row(
    ui,
    env.palette,
    ui.scope_id().with("back"),
    None,
    "‹ Back",
    false,
  );
  if escape || back.clicked() {
    leave(ui, id);
    return None;
  }
  divider(ui, env.palette);
  sub_body(ui, env, id, entry, place, true, true)
}

/// What an entry's submenu holds. `grab` lets the playlist filter take the keyboard focus;
/// `drilled` says it is drawn in the parent's place, so it keeps the parent's width.
fn sub_body(
  ui: &mut Ui,
  env: &Env,
  id: Id,
  entry: &Entry,
  place: &Place,
  grab: bool,
  drilled: bool,
) -> Option<Act> {
  let palette = env.palette;
  match entry {
    Entry::AddToPlaylist => playlists(ui, env, id, place, grab, drilled),
    Entry::GoToArtist(artists) => {
      ui.set_width(WIDTH);
      let mut act = None;
      for (at, artist) in artists.iter().enumerate() {
        let item = row(
          ui,
          palette,
          ui.scope_id().with(at),
          None,
          &artist.name,
          false,
        );
        if item.clicked() {
          act = Some(Act::Artist(at));
        }
      }
      act
    }
    Entry::Share { what, .. } => copy_row(ui, palette, id, what, drilled),
    _ => None,
  }
}

fn entry_ui(
  ui: &mut Ui,
  env: &Env,
  id: Id,
  key: Id,
  (n, entry): (usize, &Entry),
  place: &Place,
  narrow: bool,
) -> Option<Act> {
  let palette = env.palette;
  let tint = match entry {
    Entry::Like { liked: true } => palette.highlight,
    _ => palette.text_2,
  };
  let response = row(
    ui,
    palette,
    key,
    Some((entry.icon(), tint)),
    entry.label(),
    entry.has_submenu(),
  );
  if narrow && entry.has_submenu() {
    // No room beside the list: the submenu takes its place (`drilled_ui`).
    if response.clicked() {
      ui.data_mut(|data| data.insert_temp(level_id(id), n));
    }
    return None;
  }
  // Arrow keys landing on the row (focus on it, the pointer elsewhere) open its submenu without
  // entering it: the playlist filter must not take the focus then, or the arrows could not
  // walk on. Right or Enter enter it (egui focuses its first widget), a pointer opens it with
  // the filter focused.
  let by_arrow = ui.memory(|memory| memory.has_focus(response.id)) && !response.contains_pointer();
  match entry {
    Entry::AddToPlaylist | Entry::Share { .. } => submenu(ui, &response, |ui| {
      sub_body(ui, env, id, entry, place, !by_arrow, false)
    }),
    Entry::Like { .. } => response.clicked().then_some(Act::Like),
    Entry::PlayNext => response.clicked().then_some(Act::PlayNext),
    Entry::AddToQueue => response.clicked().then_some(Act::Queue),
    Entry::RemoveFromPlaylist => response.clicked().then_some(Act::RemoveFromPlaylist),
    Entry::RemoveFromQueue => response.clicked().then_some(Act::RemoveFromQueue),
    Entry::GoToArtist(artists) if artists.len() == 1 => {
      response.clicked().then_some(Act::Artist(0))
    }
    Entry::GoToArtist(_) => submenu(ui, &response, |ui| {
      sub_body(ui, env, id, entry, place, !by_arrow, false)
    }),
    Entry::GoToAlbum { .. } => response.clicked().then_some(Act::Album),
    Entry::TrackInfo => response.clicked().then_some(Act::Info),
    Entry::ShowCover { .. } => response.clicked().then_some(Act::ShowCover),
  }
}

/// The submenu of `response`'s row (the row opens it on hover, to the side with room).
fn submenu(
  ui: &mut Ui,
  response: &Response,
  content: impl FnOnce(&mut Ui) -> Option<Act>,
) -> Option<Act> {
  SubMenu::new().show(ui, response, content)?.inner
}

/// "Copy song link": says "Copied" for a moment after the copy, then closes the menu.
fn copy_row(ui: &mut Ui, palette: &Palette, id: Id, what: &str, drilled: bool) -> Option<Act> {
  ui.set_width(if drilled { WIDTH } else { WIDTH - 20.0 });
  let stamp = id.with("copied");
  let now = ui.input(|input| input.time);
  let at: Option<f64> = ui.data(|data| data.get_temp(stamp));
  let flashing = at.is_some_and(|at| now - at < FLASH);
  let (icon, label) = if flashing {
    (Icon::Check, "Copied".to_owned())
  } else {
    (Icon::Copy, format!("Copy {what} link"))
  };
  let tint = if flashing {
    palette.highlight_text
  } else {
    palette.text_2
  };
  let response = row(
    ui,
    palette,
    ui.scope_id().with("copy"),
    Some((icon, tint)),
    &label,
    false,
  );
  match at {
    Some(at) if flashing => ui
      .ctx()
      .request_repaint_after(Duration::from_secs_f64(FLASH - (now - at) + 0.02)),
    Some(_) => {
      ui.data_mut(|data| data.remove::<f64>(stamp));
      ui.close();
    }
    None => {}
  }
  if response.clicked() && !flashing {
    ui.data_mut(|data| data.insert_temp(stamp, now));
    return Some(Act::CopyLink);
  }
  None
}

/// The submenu of playlists: a filter on top, "New playlist" first, then the ones the track may
/// go to (the user's own and collaborative ones, not the page's own).
fn playlists(
  ui: &mut Ui,
  env: &Env,
  id: Id,
  place: &Place,
  grab: bool,
  drilled: bool,
) -> Option<Act> {
  let palette = env.palette;
  ui.set_width(if drilled { WIDTH } else { SUB_WIDTH });
  let filter_id = id.with("filter");
  let mut filter: String = ui.data(|data| data.get_temp(filter_id)).unwrap_or_default();
  let width = ui.available_width();
  let field = prefs::field(
    ui,
    palette,
    &mut filter,
    "Find a playlist",
    false,
    true,
    width,
  );
  let asked = id.with("focused");
  if !ui
    .data(|data| data.get_temp::<bool>(asked))
    .unwrap_or(false)
  {
    if grab {
      field.request_focus();
    }
    ui.data_mut(|data| data.insert_temp(asked, true));
  }
  ui.data_mut(|data| data.insert_temp(filter_id, filter.clone()));
  ui.add_space(6.0);
  let mut act = None;
  let tracks: Vec<String> = ui
    .data(|data| data.get_temp(id.with("tracks")))
    .unwrap_or_default();
  // "New playlist" builds from bare track ids: a local song would be lost, so it is not offered
  // while a local entry is among the songs.
  if tracks.iter().all(|uri| uri.starts_with("spotify:track:")) {
    let new = row(
      ui,
      palette,
      ui.scope_id().with("new"),
      Some((Icon::Plus, palette.text_2)),
      "New playlist",
      false,
    );
    if new.clicked() {
      act = Some(Act::NewPlaylist);
    }
  }
  let terms = filter.trim().to_lowercase();
  let own = match place {
    Place::Playlist { uri, .. } => Some(uri.as_str()),
    _ => None,
  };
  let mut any = false;
  let added: Vec<String> = ui
    .data(|data| data.get_temp(added_id(id)))
    .unwrap_or_default();
  let record = crate::egui_ui::cache::membership_of(ui.ctx());
  let mut listed: Vec<String> = Vec::new();
  ScrollArea::vertical()
    .max_height(LIST_HEIGHT)
    .auto_shrink([true, true])
    .show(ui, |ui| {
      for (card, folders) in env.library.playlist_paths_unique() {
        let wanted = env.library.editable.contains(&card.uri)
          && Some(card.uri.as_str()) != own
          && filter_matches(&terms, &card.name, &folders);
        if !wanted {
          continue;
        }
        any = true;
        listed.push(card.uri.clone());
        if let Some(chosen) = playlist_row(
          ui,
          palette,
          ui.scope_id().with(&card.uri),
          (&card.uri, &card.name),
          &filtered_label(&terms, &card.name, &folders),
          (&tracks, &added),
          record.as_deref(),
        ) {
          act = Some(chosen);
        }
      }
    });
  // The playlists in view are read first by the background reader.
  if let Some(record) = &record {
    record.want(listed);
  }
  if any {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
      ui.add_space(PAD);
      ui.label(
        egui::RichText::new("Ctrl+click adds and keeps this open")
          .font(style::regular(11.5))
          .color(palette.text_3),
      );
    });
  }
  if !any {
    ui.add_space(4.0);
    // The text starts where the rows' labels do.
    ui.horizontal(|ui| {
      ui.add_space(PAD);
      ui.label(
        egui::RichText::new(if terms.is_empty() {
          "You have no playlist to add to."
        } else {
          "No playlist matches."
        })
        .font(style::regular(12.0))
        .color(palette.text_2),
      );
    });
  }
  act
}

/// Whether a playlist matches the (lowercase, trimmed) filter: by its own name or by the name of
/// any folder it sits in, so typing a folder's name lists the playlists inside it.
fn filter_matches(terms: &str, name: &str, folders: &[&str]) -> bool {
  terms.is_empty()
    || name.to_lowercase().contains(terms)
    || folders
      .iter()
      .any(|folder| folder.to_lowercase().contains(terms))
}

/// The row's text: while filtering, a playlist in a folder says which (`Folder / Playlist`).
fn filtered_label(terms: &str, name: &str, folders: &[&str]) -> String {
  if terms.is_empty() || folders.is_empty() {
    return name.to_owned();
  }
  format!("{} / {name}", folders.join(" / "))
}

/// The hairline between two groups.
fn divider(ui: &mut Ui, palette: &Palette) {
  let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 9.0), Sense::hover());
  ui.painter().hline(
    rect.shrink2(vec2(4.0, 0.0)).x_range(),
    rect.center().y,
    Stroke::new(1.0, palette.hairline),
  );
}

/// One line: an icon (when it has one), the label, and an arrow when it opens a submenu. It fills
/// under the pointer, and while its submenu is open.
pub fn row(
  ui: &mut Ui,
  palette: &Palette,
  id: Id,
  icon: Option<(Icon, Color32)>,
  label: &str,
  arrow: bool,
) -> Response {
  row_checked(ui, palette, id, (icon, label), arrow, Check::Off)
}

/// The check mark at a row's right end: none, dim (some of the tracks are there) or full.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Check {
  Off,
  Dim,
  Full,
}

/// [`row`] with a check mark at its right end.
fn row_checked(
  ui: &mut Ui,
  palette: &Palette,
  id: Id,
  (icon, label): (Option<(Icon, Color32)>, &str),
  arrow: bool,
  check: Check,
) -> Response {
  let checked = check != Check::Off;
  let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
  let response = ui.interact(rect, id, Sense::click());
  let open = arrow
    && MenuState::from_ui(ui, |state, _| state.open_item) == Some(SubMenu::id_from_widget_id(id));
  if response.hovered() || ui.memory(|memory| memory.has_focus(id)) || open {
    ui.painter()
      .rect_filled(rect, CornerRadius::same(7), palette.raised);
  }
  let middle = rect.center().y;
  let label_at = if icon.is_some() { LABEL_AT } else { PAD };
  if let Some((icon, tint)) = icon {
    icon.paint(
      ui.painter(),
      Rect::from_center_size(
        pos2(rect.left() + PAD + ICON / 2.0, middle),
        vec2(ICON, ICON),
      ),
      tint,
    );
  }
  let galley = ui.painter().layout(
    label.to_owned(),
    style::regular(14.0),
    palette.text,
    rect.width() - label_at - PAD - if arrow || checked { ARROW + 8.0 } else { 0.0 },
  );
  if checked {
    Icon::Check.paint(
      ui.painter(),
      Rect::from_center_size(
        pos2(rect.right() - PAD - ARROW / 2.0, middle),
        vec2(ARROW, ARROW),
      ),
      if check == Check::Dim {
        palette.highlight_text.gamma_multiply(0.45)
      } else {
        palette.highlight_text
      },
    );
  }
  ui.painter().galley(
    pos2(rect.left() + label_at, middle - galley.size().y / 2.0),
    galley,
    palette.text,
  );
  if arrow {
    Icon::Forward.paint(
      ui.painter(),
      Rect::from_center_size(
        pos2(rect.right() - PAD - ARROW / 2.0, middle),
        vec2(ARROW, ARROW),
      ),
      palette.text_2,
    );
  }
  response
}

#[cfg(test)]
#[path = "draw_tests.rs"]
mod tests;
