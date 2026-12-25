//! The "Folders" view of the Local files page (Preferences > Library > Local files > Show as): the
//! music folder's folders as they are on disk, one page each. A page is the collection page of the
//! songs below the folder (play, shuffle, filter and the menus all work on those), its subfolders
//! as folder tiles above the table, and in the table only the songs lying directly in it.
//!
//! The pages are made from the published list and its [`LocalTree`], once per scan or per folder
//! opened ([`FolderPage::build`]), never per frame. *Why one list with a mask and not two
//! lists:* the rows of the table, the "more" menu, the selection and the add-to-playlist picker
//! all index the same view, so Play, a filter and a row click cannot disagree about what a row is.

use super::card::{Grid, Tile};
use super::collection::{meta_line, Hero};
use super::{library, quiet, Pick};
use crate::egui_ui::cache::Covers;
use crate::egui_ui::local_tree::{folder_of, LocalTree};
use crate::egui_ui::model::{Card, CardKind, CollectionView, Kind, LocalState, Snapshot};
use crate::egui_ui::nav::Page;
use crate::egui_ui::style::{self, Palette};
use crate::egui_ui::widgets::Icon;
use eframe::egui::{RichText, Ui};
use std::sync::Arc;

/// One folder of the music folder, ready to draw.
pub struct FolderPage {
  /// What it was made from, so a new scan or another folder is noticed by identity.
  tree: Arc<LocalTree>,
  flat: Arc<CollectionView>,
  requested: String,
  /// The folder shown: the one asked for, or its nearest parent that is still there.
  pub path: String,
  /// Every song in the folder and below it (Play, Shuffle, the filter and the menus act on it).
  pub below: Arc<CollectionView>,
  /// Per song of `below`: it lies directly in the folder (the table shows only these, unless a
  /// filter is typed).
  pub direct: Vec<bool>,
  /// The subfolders, as tiles.
  pub tiles: Vec<Card>,
}

impl FolderPage {
  /// The page of `requested` (a path below the music folder, `""` for the top) under `key`, the
  /// key its collection page state and table go by.
  pub fn build(
    tree: &Arc<LocalTree>,
    flat: &Arc<CollectionView>,
    requested: &str,
    key: &str,
  ) -> FolderPage {
    let path = tree.nearest(requested).to_owned();
    let direct_ids = tree.direct(&path);
    let mut tracks = Vec::new();
    let mut direct = Vec::new();
    for &index in tree.below(&path) {
      if let Some(song) = flat.tracks.get(index as usize) {
        tracks.push(song.clone());
        direct.push(direct_ids.binary_search(&index).is_ok());
      }
    }
    let below = CollectionView {
      kind: Kind::Local,
      key: key.to_owned(),
      title: title_of(&path),
      total: tracks.len() as u32,
      tracks,
      ..CollectionView::default()
    };
    FolderPage {
      tiles: tree.subs(&path).iter().map(|sub| tree.tile(sub)).collect(),
      tree: Arc::clone(tree),
      flat: Arc::clone(flat),
      requested: requested.to_owned(),
      path,
      below: Arc::new(below),
      direct,
    }
  }

  fn is_for(&self, tree: &Arc<LocalTree>, flat: &Arc<CollectionView>, requested: &str) -> bool {
    Arc::ptr_eq(&self.tree, tree) && Arc::ptr_eq(&self.flat, flat) && self.requested == requested
  }

  /// The page has subfolders to show above its table (and none of its own songs to be told
  /// "nothing here" about).
  pub fn only_folders(&self) -> bool {
    !self.tiles.is_empty() && !self.direct.contains(&true)
  }

  /// The title block: the folder's name and, under it, what lies below it. The top is the Local
  /// files page again, with the scan's line until the list is complete.
  pub fn hero(&self, snapshot: &Snapshot, kind: &'static str) -> Hero {
    let top = self.path.is_empty();
    let ready = snapshot.local.state == LocalState::Ready;
    Hero {
      kind,
      title: title_of(&self.path),
      line: if ready || !top {
        meta_line(&self.below)
      } else {
        snapshot.local.line()
      },
      // A subfolder's `playlist-cover` file, else its songs' mosaic; the top level keeps its glyph.
      image_url: self.tree.cover(&self.path).map(str::to_owned),
      glyph: Some(Icon::Folder),
      round: false,
      description: if top {
        snapshot.local.folder.clone()
      } else {
        String::new()
      },
    }
  }

  /// The way up: the parent's card (opens the parent's page) and its name.
  fn up(&self) -> Option<(Card, String)> {
    if self.path.is_empty() {
      return None;
    }
    let parent = LocalTree::parent(&self.path);
    if parent.is_empty() {
      let card = Card {
        kind: CardKind::Playlist,
        uri: library::LOCAL_URI.to_owned(),
        name: LOCAL_NAME.to_owned(),
        sub: String::new(),
        image_url: None,
        pinned: false,
      };
      return Some((card, LOCAL_NAME.to_owned()));
    }
    Some((self.tree.tile(parent), LocalTree::name(parent)))
  }
}

const LOCAL_NAME: &str = "Local files";

fn title_of(path: &str) -> String {
  if path.is_empty() {
    LOCAL_NAME.to_owned()
  } else {
    LocalTree::name(path)
  }
}

/// The page of the Local files page `page` in the "Folders" view, from `cache` or newly made;
/// `None` for any other page, and while the list is not published.
pub fn page_for(
  page: &Page,
  key: &str,
  snapshot: &Snapshot,
  cache: &mut Option<Arc<FolderPage>>,
) -> Option<Arc<FolderPage>> {
  let requested = match page {
    Page::LocalFiles => "",
    Page::LocalFolder(path) => path.as_str(),
    _ => return None,
  };
  let flat = snapshot.collections.local.as_ref()?;
  let tree = &snapshot.local.tree;
  if let Some(held) = cache
    .as_ref()
    .filter(|held| held.is_for(tree, flat, requested))
  {
    return Some(Arc::clone(held));
  }
  let made = Arc::new(FolderPage::build(tree, flat, requested, key));
  *cache = Some(Arc::clone(&made));
  Some(made)
}

/// The key of a folder page's collection state and table: one per folder.
pub fn key_of(path: &str) -> String {
  format!("{}:{path}", crate::egui_ui::model::LOCAL_KEY)
}

/// The way up ("‹ Local files · Folder") above the title, and the page it leads to.
pub fn crumb(ui: &mut Ui, palette: &Palette, folder: &FolderPage, picks: &mut Vec<Pick>) {
  let Some((card, parent)) = folder.up() else {
    return;
  };
  ui.horizontal(|ui| {
    if ui
      .link(RichText::new(format!("‹ {parent}")).font(style::regular(13.0)))
      .clicked()
    {
      picks.push(Pick::Open(card));
    }
    quiet(ui, palette, &format!("·  {}", title_of(&folder.path)));
  });
}

/// Every song below the folder `path`, as its own page lists them, without opening it (the play
/// button of its tile). Its own cache: the open folder's page stays made.
pub fn below_of(path: &str, snapshot: &Snapshot) -> Option<Arc<CollectionView>> {
  let page = Page::LocalFolder(path.to_owned());
  page_for(&page, &key_of(path), snapshot, &mut None).map(|folder| Arc::clone(&folder.below))
}

/// The subfolders as tiles, the Library's own grid and tile. Returns the path of the folder whose
/// play button was pressed.
pub fn tiles(
  ui: &mut Ui,
  palette: &Palette,
  covers: &Covers,
  folder: &FolderPage,
  picks: &mut Vec<Pick>,
) -> Option<String> {
  if folder.tiles.is_empty() {
    return None;
  }
  let mut play = None;
  let grid = Grid::new(ui.available_width(), Tile::Grid);
  ui.add_space(4.0);
  for row in 0..grid.rows(folder.tiles.len()) {
    grid.row(ui, row, folder.tiles.len(), |ui, index| {
      let card = &folder.tiles[index];
      let out = super::card::tile(ui, palette, covers, card, grid.width, Tile::Grid, false);
      if out.play {
        play = folder_of(&card.uri).map(str::to_owned);
      }
      if out.open {
        picks.push(Pick::Open(card.clone()));
      }
    });
  }
  play
}

/// The page a folder card (`local:folder:<path>`) opens.
pub fn page_of(card: &Card) -> Option<Page> {
  folder_of(&card.uri).map(|path| Page::LocalFolder(path.to_owned()))
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::egui_ui::link::Command;
  use crate::egui_ui::model::LocalStatus;
  use crate::egui_ui::pages::collection::{play_all, State};
  use crate::egui_ui::pages::table::{self, Sort};
  use eframe::egui::{self, pos2, vec2, Rect};

  const MARLOWE: &str = "The%20Marlowe%20Set";
  const INES: &str = "Ines%20Calder";

  /// The demo list and the tree of its URIs, as the runtime publishes them.
  fn published() -> Snapshot {
    let mut snapshot = Snapshot::default();
    crate::egui_ui::offline::seed_local(&mut snapshot, "ready");
    snapshot
  }

  fn page(snapshot: &Snapshot, requested: &str) -> FolderPage {
    let flat = snapshot.collections.local.as_ref().unwrap();
    FolderPage::build(&snapshot.local.tree, flat, requested, &key_of(requested))
  }

  fn uris(view: &CollectionView) -> Vec<String> {
    view.tracks.iter().filter_map(|t| t.uri.clone()).collect()
  }

  #[test]
  fn the_top_level_has_a_tile_per_folder_and_the_songs_lying_in_the_music_folder() {
    let snapshot = published();
    let top = page(&snapshot, "");
    assert_eq!(top.tiles.len(), 8);
    assert!(top.tiles.iter().all(|tile| tile.kind == CardKind::Folder));
    assert!(top
      .tiles
      .iter()
      .all(|tile| !tile.uri.starts_with("spotify:")));
    let names: Vec<&str> = top.tiles.iter().map(|tile| tile.name.as_str()).collect();
    let mut sorted = names.clone();
    sorted.sort_by_key(|name| name.to_lowercase());
    assert_eq!(names, sorted, "by name, ignoring case");
    // Every song is below the top; three lie directly in it.
    assert_eq!(top.below.tracks.len(), 120);
    assert_eq!(top.direct.iter().filter(|direct| **direct).count(), 3);
    let counted: u32 = top
      .tiles
      .iter()
      .map(|tile| tile.sub.split(' ').next().unwrap().parse::<u32>().unwrap())
      .sum();
    assert_eq!(counted, 117, "a tile counts everything below its folder");
    assert!(!top.only_folders());
  }

  #[test]
  fn a_folder_page_shows_its_subfolders_and_the_songs_beside_them() {
    let snapshot = published();
    let ines = page(&snapshot, INES);
    assert_eq!(ines.path, INES);
    assert!(!ines.tiles.is_empty());
    assert_eq!(ines.direct.iter().filter(|direct| **direct).count(), 3);
    assert!(ines.below.tracks.len() > 3);
    assert_eq!(ines.below.key, "local:Ines%20Calder");
    // The way up from a folder of the top level is the Local files tile.
    let (card, name) = ines.up().unwrap();
    assert_eq!(
      (card.uri.as_str(), name.as_str()),
      (library::LOCAL_URI, "Local files")
    );
    let album = ines.tiles[0].clone();
    let inner = page(&snapshot, folder_of(&album.uri).unwrap());
    let (card, name) = inner.up().unwrap();
    assert_eq!(page_of(&card), Some(Page::LocalFolder(INES.to_owned())));
    assert_eq!(name, "Ines Calder");
    assert!(inner.tiles.is_empty() && !inner.only_folders());
    assert!(page(&snapshot, "").up().is_none());
  }

  #[test]
  fn a_level_with_only_subfolders_has_no_songs_of_its_own() {
    let snapshot = published();
    let marlowe = page(&snapshot, MARLOWE);
    assert!(marlowe.only_folders());
    assert!(marlowe.direct.iter().all(|direct| !direct));
  }

  #[test]
  fn play_and_shuffle_of_a_folder_take_every_song_below_it_in_the_lists_order() {
    let snapshot = published();
    let flat = snapshot.collections.local.as_ref().unwrap();
    let ines = page(&snapshot, INES);
    let expected: Vec<String> = flat
      .tracks
      .iter()
      .filter_map(|t| t.uri.clone())
      .filter(|uri| uri.starts_with(&format!("file:///demo/Music/{INES}/")))
      .collect();
    assert!(expected.len() > ines.direct.iter().filter(|d| **d).count());
    assert_eq!(uris(&ines.below), expected);
    assert_eq!(
      play_all(&ines.below, false),
      vec![crate::egui_ui::link::Command::act(
        crate::core::action::Action::PlayUris {
          uris: expected.clone(),
          offset: Some(0)
        }
      )]
    );
    // Shuffle is the same songs, once each.
    let crate::egui_ui::link::Command::Act(action) = &play_all(&ines.below, true)[0] else {
      panic!("a command");
    };
    let crate::core::action::Action::PlayUris { uris: mixed, .. } = &**action else {
      panic!("{action:?}");
    };
    let (mut mixed, mut all) = (mixed.clone(), expected);
    mixed.sort();
    all.sort();
    assert_eq!(mixed, all);
  }

  #[test]
  fn the_table_lists_the_songs_lying_in_the_folder_and_a_filter_searches_everything_below() {
    let snapshot = published();
    let ines = page(&snapshot, INES);
    let info = Arc::new(crate::egui_ui::model::InfoView::default());
    let mut shown = crate::egui_ui::pages::collection::test_shown();
    let rows = shown.rows(&ines.below, &info, Sort::default(), "", Some(&ines.direct));
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|&row| ines.direct[row]));
    // A typed filter ignores the mask: the songs of the albums below are found too.
    let title = ines.below.tracks[ines.direct.iter().rposition(|d| !d).unwrap()]
      .name
      .clone();
    let rows = shown.rows(
      &ines.below,
      &info,
      Sort::default(),
      &title,
      Some(&ines.direct),
    );
    assert!(rows.iter().any(|&row| !ines.direct[row]), "{title}");
    // And a click plays the songs of the page it was made on, in the table's order.
    let rows = shown
      .rows(&ines.below, &info, Sort::default(), "", Some(&ines.direct))
      .to_vec();
    let commands = table::play(&ines.below, &rows, 1, false, Sort::default());
    let crate::egui_ui::link::Command::Act(action) = &commands[0] else {
      panic!("{commands:?}");
    };
    let crate::core::action::Action::PlayUris { uris, offset } = &**action else {
      panic!("{action:?}");
    };
    assert_eq!((uris.len(), *offset), (3, Some(1)));
  }

  #[test]
  fn a_folder_that_is_gone_shows_its_nearest_parent_and_else_the_top() {
    let snapshot = published();
    let gone = format!("{INES}/Album%20gone");
    assert_eq!(page(&snapshot, &gone).path, INES);
    assert_eq!(page(&snapshot, "Nowhere/Deeper").path, "");
    assert_eq!(page(&snapshot, "Nowhere").below.tracks.len(), 120);
  }

  #[test]
  fn a_page_is_made_once_per_scan_and_folder_not_per_frame() {
    let snapshot = published();
    let mut cache = None;
    let key = key_of(INES);
    let open = Page::LocalFolder(INES.to_owned());
    let first = page_for(&open, &key, &snapshot, &mut cache).unwrap();
    let again = page_for(&open, &key, &snapshot, &mut cache).unwrap();
    assert!(Arc::ptr_eq(&first, &again));
    let other = page_for(&Page::LocalFiles, &key_of(""), &snapshot, &mut cache).unwrap();
    assert!(!Arc::ptr_eq(&first, &other));
    // A rescan publishes a new list and tree: the page is made again.
    let mut rescanned = snapshot.clone();
    rescanned.local = Arc::new((*rescanned.local).clone());
    let newer = page_for(&Page::LocalFiles, &key_of(""), &rescanned, &mut cache).unwrap();
    assert!(
      Arc::ptr_eq(&other, &newer),
      "the same list and tree, the same page"
    );
    let fresh = published();
    let newest = page_for(&Page::LocalFiles, &key_of(""), &fresh, &mut cache).unwrap();
    assert!(!Arc::ptr_eq(&other, &newest));
    assert!(page_for(&Page::Home, "", &fresh, &mut cache).is_none());
  }

  /// The texts the page paints for `page`, with the disk view on or off.
  fn texts_of(snapshot: &Snapshot, page: &Page, folders: bool) -> Vec<String> {
    let ctx = egui::Context::default();
    crate::egui_ui::style::install(&ctx);
    let mut state = State::default();
    let mut texts = Vec::new();
    for _ in 0..3 {
      let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 900.0))),
        ..Default::default()
      };
      let mut output = ctx.run_ui(input, |ui| {
        crate::egui_ui::pages::collection::show(
          ui,
          page,
          snapshot,
          (&mut state, folders),
          &Covers::off(),
          &Palette::NEUTRAL,
          &mut Vec::new(),
          &mut Vec::new(),
        );
      });
      texts.clear();
      fn walk(shape: &egui::epaint::Shape, texts: &mut Vec<String>) {
        match shape {
          egui::epaint::Shape::Text(text) => texts.push(text.galley.text().to_owned()),
          egui::epaint::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, texts)),
          _ => {}
        }
      }
      for clipped in &output.shapes {
        walk(&clipped.shape, &mut texts);
      }
      output.textures_delta.clear();
    }
    texts
  }

  #[test]
  fn the_folders_view_draws_tiles_above_the_table_and_the_one_list_is_as_before() {
    let snapshot = published();
    let top = texts_of(&snapshot, &Page::LocalFiles, true);
    for wanted in [
      "Local files",
      "Play",
      "Shuffle",
      "Ines Calder",
      "Hush Parade",
      "/demo/Music",
    ] {
      assert!(top.iter().any(|t| t == wanted), "{wanted:?} in {top:?}");
    }
    assert!(top.iter().any(|t| t.starts_with("120 songs")), "{top:?}");
    let tiles = |texts: &[String]| {
      texts
        .iter()
        .filter(|t| t.ends_with(" songs") && !t.contains('·') && t.starts_with(char::is_numeric))
        .count()
    };
    assert_eq!(tiles(&top), 8, "a count under each folder tile: {top:?}");
    // One list: no folder tile, every song in the table, as the page was.
    let flat = texts_of(&snapshot, &Page::LocalFiles, false);
    assert_eq!(tiles(&flat), 0, "{flat:?}");
    assert!(flat.iter().any(|t| t.starts_with("120 songs")));
    // A folder page: crumb, its own title and its subfolders; a level of only folders says
    // nothing about being empty.
    let marlowe = texts_of(&snapshot, &Page::LocalFolder(MARLOWE.to_owned()), true);
    assert!(marlowe.iter().any(|t| t == "‹ Local files"), "{marlowe:?}");
    assert!(marlowe.iter().any(|t| t == "The Marlowe Set"));
    assert!(marlowe.iter().any(|t| t == "Album 1"), "{marlowe:?}");
    assert!(!marlowe.iter().any(|t| t == "Nothing here yet."));
  }

  #[test]
  fn a_folders_picture_is_on_its_tile_its_page_and_its_tint_and_the_top_and_one_list_have_none() {
    let mut snapshot = published();
    let key = "foldercover:7:file:///demo/Music/Ines%20Calder/playlist-cover.png";
    let mut tree = LocalTree::build(
      "file:///demo/Music",
      &snapshot.collections.local.as_ref().unwrap().tracks,
    );
    tree.set_covers([
      (INES.to_owned(), key.to_owned()),
      (
        "".to_owned(),
        "foldercover:7:file:///demo/Music/playlist-cover.png".to_owned(),
      ),
    ]);
    let mut status = (*snapshot.local).clone();
    status.tree = Arc::new(tree);
    snapshot.local = Arc::new(status);
    let top = page(&snapshot, "");
    let tile = top.tiles.iter().find(|t| t.name == "Ines Calder").unwrap();
    assert_eq!(tile.image_url.as_deref(), Some(key));
    assert!(top.tiles.iter().filter(|t| t.image_url.is_some()).count() == 1);
    assert_eq!(top.hero(&snapshot, "Folder").image_url, None);
    let ines = page(&snapshot, INES);
    assert_eq!(
      ines.hero(&snapshot, "Folder").image_url.as_deref(),
      Some(key)
    );
    assert!(
      ines.tiles.iter().all(|t| t.image_url.is_none()),
      "not inherited"
    );
    assert_eq!(
      crate::egui_ui::pages::opened_cover(&Page::LocalFolder(INES.to_owned()), &snapshot)
        .as_deref(),
      Some(key)
    );
    assert_eq!(
      crate::egui_ui::pages::opened_cover(&Page::LocalFiles, &snapshot),
      None
    );
    // One list: the page's hero never looks at the tree.
    let content = crate::egui_ui::pages::collection::content_of(&Page::LocalFiles, &snapshot);
    let hero = crate::egui_ui::pages::collection::hero(&Page::LocalFiles, &content, &snapshot);
    assert_eq!(hero.image_url, None);
    // Drawing the pages with a picture that cannot load (no cover workers) shows the glyph and
    // does not panic.
    assert!(!texts_of(&snapshot, &Page::LocalFolder(INES.to_owned()), true).is_empty());
    assert!(!texts_of(&snapshot, &Page::LocalFiles, true).is_empty());
  }

  /// A window over one page: frames are drawn with the pointer where the test puts it.
  struct Window {
    ctx: egui::Context,
    state: State,
    page: Page,
    picks: Vec<Pick>,
    commands: Vec<Command>,
    /// Where each text of the last frame was painted.
    texts: Vec<(String, egui::Pos2)>,
  }

  impl Window {
    fn new(page: Page) -> Window {
      let ctx = egui::Context::default();
      crate::egui_ui::style::install(&ctx);
      Window {
        ctx,
        state: State::default(),
        page,
        picks: Vec::new(),
        commands: Vec::new(),
        texts: Vec::new(),
      }
    }

    fn frame(&mut self, snapshot: &Snapshot, events: Vec<egui::Event>) {
      let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 900.0))),
        events,
        ..Default::default()
      };
      let ctx = self.ctx.clone();
      let mut output = ctx.run_ui(input, |ui| {
        crate::egui_ui::pages::collection::show(
          ui,
          &self.page,
          snapshot,
          (&mut self.state, true),
          &Covers::off(),
          &Palette::NEUTRAL,
          &mut self.picks,
          &mut self.commands,
        );
      });
      self.texts = output
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
          egui::epaint::Shape::Text(text) => Some((text.galley.text().to_owned(), text.pos)),
          _ => None,
        })
        .collect();
      output.textures_delta.clear();
    }

    fn at(&self, wanted: &str) -> egui::Pos2 {
      let found = self.texts.iter().find(|(text, _)| text == wanted);
      found
        .unwrap_or_else(|| panic!("{wanted:?} in {:?}", self.texts))
        .1
    }

    /// Hovers `pos` until what fades in there is in, then clicks.
    fn click(&mut self, snapshot: &Snapshot, pos: egui::Pos2) {
      for _ in 0..20 {
        self.frame(snapshot, vec![egui::Event::PointerMoved(pos)]);
      }
      let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
      };
      self.frame(snapshot, vec![button(true)]);
      self.frame(snapshot, vec![button(false)]);
    }

    /// The first two tiles give the tile's left edge and width; returns the centre of the first
    /// one's play button and a point of its cover beside it.
    fn first_tile(&mut self, snapshot: &Snapshot) -> (egui::Pos2, egui::Pos2) {
      self.frame(snapshot, Vec::new());
      self.frame(snapshot, Vec::new());
      let tiles = &page_for_test(snapshot, &self.page).tiles;
      let (first, second) = (self.at(&tiles[0].name), self.at(&tiles[1].name));
      assert_eq!(first.y, second.y, "one row");
      let width = second.x - first.x - Tile::Grid.gap_x();
      let bottom = first.y - 9.0;
      (
        pos2(first.x + width - 30.0, bottom - 30.0),
        pos2(first.x + 30.0, bottom - width + 30.0),
      )
    }
  }

  fn page_for_test(snapshot: &Snapshot, page: &Page) -> Arc<FolderPage> {
    page_for(page, "", snapshot, &mut None).unwrap()
  }

  #[test]
  fn the_play_button_of_a_folder_tile_plays_it_as_its_page_does_without_opening_it() {
    let snapshot = published();
    let mut top = Window::new(Page::LocalFiles);
    let (button, beside) = top.first_tile(&snapshot);
    let tile = page_for_test(&snapshot, &top.page).tiles[0].clone();
    let folder = page_of(&tile).unwrap();

    top.click(&snapshot, button);
    assert!(top.picks.is_empty(), "the folder is not opened");
    let pressed = std::mem::take(&mut top.commands);

    // The Play button of the folder's own page.
    let mut own = Window::new(folder.clone());
    own.frame(&snapshot, Vec::new());
    own.frame(&snapshot, Vec::new());
    own.click(&snapshot, own.at("Play") + vec2(4.0, 4.0));
    assert!(!pressed.is_empty());
    assert_eq!(pressed, own.commands);
    let below = page_for_test(&snapshot, &folder).below.clone();
    assert_eq!(pressed, play_all(&below, false));

    // The window shows the first song at once, though the folder's page was never opened.
    let now = std::time::Instant::now();
    let mut layer = crate::egui_ui::predict::Layer::default();
    for command in &pressed {
      layer.press(&snapshot, command, now);
    }
    let mut shown = snapshot.clone();
    layer.around(&mut shown, |_| {}, now);
    let item = shown
      .playback
      .item
      .as_ref()
      .and_then(|item| item.uri.clone());
    assert_eq!(item, uris(&below).first().cloned());

    top.click(&snapshot, beside);
    assert!(top.commands.is_empty(), "{:?}", top.commands);
    assert!(matches!(top.picks.as_slice(), [Pick::Open(card)] if *card == tile));
  }

  #[test]
  fn a_sorted_folder_plays_every_song_below_it_from_its_tile_and_its_page() {
    let snapshot = published();
    let sort = Sort {
      column: table::Column::Title,
      ascending: true,
    };
    let mut top = Window::new(Page::LocalFiles);
    top.state.remembered.insert("local".to_owned(), sort);
    let (button, _) = top.first_tile(&snapshot);
    let folder = page_of(&page_for_test(&snapshot, &top.page).tiles[0]).unwrap();
    let below = page_for_test(&snapshot, &folder).below.clone();
    top.click(&snapshot, button);

    let mut own = Window::new(folder);
    own.state.remembered.insert("local".to_owned(), sort);
    own.frame(&snapshot, Vec::new());
    own.frame(&snapshot, Vec::new());
    own.click(&snapshot, own.at("Play") + vec2(4.0, 4.0));
    assert_eq!(top.commands, own.commands);
    let crate::egui_ui::link::Command::Act(action) = &own.commands[0] else {
      panic!("{:?}", own.commands);
    };
    let crate::core::action::Action::PlayUris { uris: played, .. } = &**action else {
      panic!("{action:?}");
    };
    assert_eq!(played.len(), below.tracks.len());
    assert_ne!(*played, uris(&below), "in the sorted order");
  }
}
