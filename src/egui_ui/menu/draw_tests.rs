use super::*;
use crate::egui_ui::demo;
use std::cell::{Cell, RefCell};

/// A window of `width` with one row whose menu (Add to playlist, Like, Add to queue, Go to
/// artist, Go to album, Share) is driven by injected key events.
struct Rig {
  ctx: egui::Context,
  width: f32,
  popup: Cell<Option<Id>>,
  /// The uri `build` answers with; a test changes it under an open menu.
  uri: RefCell<String>,
  /// What the last frame's menu chose.
  chosen: RefCell<Option<Outcome>>,
}

impl Rig {
  fn new(width: f32) -> Rig {
    let ctx = egui::Context::default();
    style::install(&ctx);
    let rig = Rig {
      ctx,
      width,
      popup: Cell::new(None),
      uri: RefCell::new("spotify:track:abc123".into()),
      chosen: RefCell::new(None),
    };
    // The menu opens from the keyboard (the Menu key), then settles.
    rig.frame(vec![], true);
    for _ in 0..3 {
      rig.frame(vec![], false);
    }
    rig
  }

  fn frame(&self, events: Vec<egui::Event>, key_open: bool) {
    let library = LibraryView::default();
    let input = egui::RawInput {
      screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(self.width, 700.0))),
      events,
      ..Default::default()
    };
    let mut output = self.ctx.run_ui(input, |ui| {
      let (rect, _) = ui.allocate_exact_size(vec2(200.0, 36.0), Sense::hover());
      let response = ui.interact(rect, Id::unique("row"), Sense::click());
      self.popup.set(Some(popup_id(&response)));
      let env = Env {
        palette: &Palette::NEUTRAL,
        library: &library,
      };
      let outcome = show(&response, key_open, &env, || {
        let mut track = demo::track("Song", "Someone", 7);
        track.uri = Some(self.uri.borrow().clone());
        track.album_id = Some("alb".into());
        (Subject::of_track(&track, false), Place::Liked)
      });
      if outcome.is_some() {
        *self.chosen.borrow_mut() = outcome;
      }
    });
    output.textures_delta.clear();
  }

  /// A key press, then three frames for the menu to react.
  fn press(&self, key: egui::Key) {
    let event = |pressed| egui::Event::Key {
      key,
      physical_key: Some(key),
      pressed,
      repeat: false,
      modifiers: egui::Modifiers::NONE,
    };
    self.frame(vec![event(true), event(false)], false);
    for _ in 0..3 {
      self.frame(vec![], false);
    }
  }

  fn type_text(&self, text: &str) {
    self.frame(vec![egui::Event::Text(text.into())], false);
    self.frame(vec![], false);
  }

  fn popup(&self) -> Id {
    self.popup.get().expect("a frame ran")
  }

  fn filter(&self) -> String {
    self
      .ctx
      .data(|data| data.get_temp::<String>(self.popup().with("filter")))
      .unwrap_or_default()
  }

  fn is_open(&self) -> bool {
    Popup::is_id_open(&self.ctx, self.popup())
  }

  fn level(&self) -> Option<usize> {
    self
      .ctx
      .data(|data| data.get_temp::<usize>(level_id(self.popup())))
  }

  fn focused(&self) -> Option<Id> {
    self.ctx.memory(|memory| memory.focused())
  }
}

#[test]
fn a_window_narrower_than_both_popups_side_by_side_is_narrow() {
  assert!(narrow(360.0));
  assert!(narrow(NARROW_BELOW - 1.0));
  assert!(!narrow(NARROW_BELOW));
  assert!(!narrow(1200.0));
}

#[test]
fn arrow_keys_walk_past_add_to_playlist_without_the_filter_taking_the_focus() {
  let rig = Rig::new(1200.0);
  assert!(rig.is_open());
  rig.press(egui::Key::ArrowDown);
  let first = rig.focused();
  assert!(first.is_some(), "the first Down focuses a row");
  // The submenu may be showing; letters still must not land in its filter.
  rig.type_text("zz");
  assert_eq!(rig.filter(), "");
  rig.press(egui::Key::ArrowDown);
  rig.press(egui::Key::ArrowDown);
  assert_ne!(rig.focused(), first, "Down moves on past Add to playlist");
  rig.type_text("zz");
  assert_eq!(rig.filter(), "");
}

#[test]
fn right_opens_the_playlist_submenu_and_the_filter_takes_the_typing() {
  let rig = Rig::new(1200.0);
  rig.press(egui::Key::ArrowDown);
  rig.press(egui::Key::ArrowRight);
  rig.type_text("zz");
  assert_eq!(rig.filter(), "zz");
}

#[test]
fn a_narrow_window_shows_the_submenu_in_place_with_back_and_escape_goes_back_first() {
  let rig = Rig::new(360.0);
  rig.press(egui::Key::ArrowDown);
  rig.press(egui::Key::Enter);
  assert_eq!(rig.level(), Some(0), "Add to playlist replaced the list");
  // Escape: back to the list, the menu stays; Escape again closes it.
  rig.press(egui::Key::Escape);
  assert_eq!(rig.level(), None);
  assert!(rig.is_open());
  rig.press(egui::Key::Escape);
  assert!(!rig.is_open());
}

#[test]
fn a_wide_window_keeps_the_submenu_beside_the_list() {
  let rig = Rig::new(1200.0);
  rig.press(egui::Key::ArrowDown);
  rig.press(egui::Key::Enter);
  assert_eq!(rig.level(), None);
  assert!(rig.is_open());
}

#[test]
fn only_a_ctrl_click_on_a_playlist_keeps_the_menu_open() {
  let add = Act::AddTo("spotify:playlist:p".into());
  assert!(keeps_open(&add, true));
  assert!(!keeps_open(&add, false));
  assert!(!keeps_open(&Act::Like, true));
  assert!(!keeps_open(&Act::NewPlaylist, true));
}

#[test]
fn a_playlist_added_to_is_noted_once_per_opening() {
  let mut added = Vec::new();
  assert!(note_added(&mut added, "spotify:playlist:a"));
  assert!(!note_added(&mut added, "spotify:playlist:a"));
  assert!(note_added(&mut added, "spotify:playlist:b"));
  assert_eq!(added, ["spotify:playlist:a", "spotify:playlist:b"]);
}

#[test]
fn a_folder_name_in_the_filter_matches_the_playlists_inside_it() {
  assert!(filter_matches("work", "Alpha", &["Work stuff"]));
  assert!(filter_matches("alp", "Alpha", &["Work"]));
  assert!(!filter_matches("zzz", "Alpha", &["Work"]));
  assert!(filter_matches("", "Alpha", &[]));
}

#[test]
fn a_playlist_in_folders_names_them_while_filtering_only() {
  assert_eq!(
    filtered_label("w", "Alpha", &["Work", "Deep"]),
    "Work / Deep / Alpha"
  );
  assert_eq!(filtered_label("", "Alpha", &["Work"]), "Alpha");
  assert_eq!(filtered_label("w", "Alpha", &[]), "Alpha");
}

#[test]
fn the_menu_acts_on_the_song_it_was_opened_on_even_if_the_song_changes_meanwhile() {
  let rig = Rig::new(1200.0);
  assert!(rig.is_open());
  // The playing song moves on under the open menu; the next frames build the new one.
  *rig.uri.borrow_mut() = "spotify:track:other".into();
  rig.frame(vec![], false);
  // Add to queue is the fourth entry (Add to playlist, Like, Play next, Add to queue).
  for _ in 0..4 {
    rig.press(egui::Key::ArrowDown);
  }
  rig.press(egui::Key::Enter);
  let chosen = rig.chosen.borrow_mut().take().expect("a choice was made");
  let queued = chosen.commands.iter().any(|command| {
    format!("{command:?}").contains("abc123") && !format!("{command:?}").contains("other")
  });
  assert!(queued, "the command carries the first song: {chosen:?}");
}
