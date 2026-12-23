//! Pages and the navigation history: the stack of opened pages behind the back and forward
//! buttons. Plain data with no `egui` in it, so the rules are tested here.

use crate::core::action::{Action, LibraryTarget, OpenTarget};
use serde::{Deserialize, Serialize};

/// A collection page's identity and what is known about it before its data arrives, so the page
/// can show its title and cover at once. Two targets are the same page when their ids are.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Target {
  /// A playlist's URI, the base62 id of an album, an artist or a show.
  pub id: String,
  pub title: String,
  /// The line under the title: "12 tracks", the artist and year.
  pub sub: String,
  pub image_url: Option<String>,
}

impl PartialEq for Target {
  fn eq(&self, other: &Target) -> bool {
    self.id == other.id
  }
}

impl Eq for Target {}

/// Where the content area is. Home and Library are the tabs; the others are collections the
/// next step fills in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Page {
  Home,
  Library,
  Playlist(Target),
  Album(Target),
  Artist(Target),
  LikedSongs,
  /// The Local files list: every song under the music folder (`runtime/local_library.rs`).
  LocalFiles,
  /// A folder of the music folder in the "Folders" view of the Local files page: its path
  /// relative to the music folder (`local_tree::LocalTree`), never empty (the top is `LocalFiles`).
  LocalFolder(String),
  Podcast(Target),
  /// The lyrics of the playing track.
  Lyrics,
  /// The audio visualizer, in the style the settings hold.
  Visualizer,
  /// The listening party: host one or join one.
  Party,
  /// The full results of a search: the trimmed query. Never saved as the last page.
  Search(String),
}

/// The tabs along the top.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
  Home,
  Library,
  Lyrics,
  Visualizer,
  Party,
}

impl Tab {
  pub const ALL: [Tab; 5] = [
    Tab::Home,
    Tab::Library,
    Tab::Lyrics,
    Tab::Visualizer,
    Tab::Party,
  ];

  pub fn label(self) -> &'static str {
    match self {
      Tab::Home => "Home",
      Tab::Library => "Library",
      Tab::Lyrics => "Lyrics",
      Tab::Visualizer => "Visualizer",
      Tab::Party => "Party",
    }
  }

  /// The page a click on the tab opens; `None` for a tab that is not built yet.
  pub fn page(self) -> Option<Page> {
    match self {
      Tab::Home => Some(Page::Home),
      Tab::Library => Some(Page::Library),
      Tab::Lyrics => Some(Page::Lyrics),
      Tab::Visualizer => Some(Page::Visualizer),
      Tab::Party => Some(Page::Party),
    }
  }
}

/// What a click on a tab does, given the page that is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabClick {
  /// Go to the tab's page as a history step (Back returns to where the click was made).
  Open(Page),
  /// The tab's own page is open: scroll it to the top (the Library also leaves its folder).
  ScrollTop,
  /// The tab opens nothing yet.
  Nothing,
}

impl Tab {
  /// A click on the tab from `current`: from a page reached through the Library (a playlist, an
  /// album, ...) the Library tab opens the Library's main page; on the tab's own page it scrolls
  /// to the top. Home and the other tabs follow the same rule.
  pub fn click(self, current: &Page) -> TabClick {
    match self.page() {
      None => TabClick::Nothing,
      Some(page) if page == *current => TabClick::ScrollTop,
      Some(page) => TabClick::Open(page),
    }
  }
}

impl Page {
  pub fn target(&self) -> Option<&Target> {
    match self {
      Page::Playlist(t) | Page::Album(t) | Page::Artist(t) | Page::Podcast(t) => Some(t),
      Page::Home
      | Page::Library
      | Page::LikedSongs
      | Page::LocalFiles
      | Page::LocalFolder(_)
      | Page::Lyrics
      | Page::Visualizer
      | Page::Party
      | Page::Search(_) => None,
    }
  }

  /// The page the next start opens when this one is open at exit. A search is only worth keeping
  /// while it is on screen (asking Spotify at launch for a forgotten query would be a surprise).
  pub fn remembered(&self) -> Page {
    match self {
      Page::Search(_) => Page::Home,
      other => other.clone(),
    }
  }

  /// The opened collection's cover, which tints the page (Home and Library are no collection).
  pub fn cover_url(&self) -> Option<&str> {
    self.target().and_then(|t| t.image_url.as_deref())
  }

  /// What the page is called above its title.
  pub fn kind(&self) -> &'static str {
    match self {
      Page::Home => "Home",
      Page::Library => "Library",
      Page::Playlist(_) => "Playlist",
      Page::Album(_) => "Album",
      Page::Artist(_) => "Artist",
      Page::LikedSongs | Page::LocalFiles => "Playlist",
      Page::LocalFolder(_) => "Folder",
      Page::Podcast(_) => "Podcast",
      Page::Lyrics => "Lyrics",
      Page::Visualizer => "Visualizer",
      Page::Party => "Party",
      Page::Search(_) => "Search",
    }
  }

  /// The engine action that fills the page's data, from the engine's own routing. `own_playlist`
  /// says the playlist is in the user's library (the engine opens other ones the way it opens a
  /// search result). The next step reads the answer from the engine's track table and the
  /// album, artist and show state.
  pub fn open_action(&self, own_playlist: bool) -> Option<Action> {
    Some(Action::Open(match self {
      Page::Playlist(t) => OpenTarget::Playlist {
        id: t.id.clone(),
        from_search: !own_playlist,
      },
      Page::Album(t) => OpenTarget::Album {
        id: t.id.clone(),
        from_search: false,
      },
      Page::Artist(t) => OpenTarget::Artist {
        id: t.id.clone(),
        name: t.title.clone(),
      },
      Page::Podcast(t) => OpenTarget::Show(t.id.clone()),
      Page::LikedSongs => return Some(Action::OpenLibrary(LibraryTarget::LikedSongs)),
      // The Local files list belongs to the runtime, not to an engine page: nothing to ask for.
      Page::Home
      | Page::Library
      | Page::LocalFiles
      | Page::LocalFolder(_)
      | Page::Lyrics
      | Page::Visualizer
      | Page::Party
      | Page::Search(_) => return None,
    }))
  }
}

/// The most pages the history keeps; the oldest ones drop off.
const LIMIT: usize = 100;

/// The pages opened so far and where the window is among them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct History {
  pages: Vec<Page>,
  /// The Library folders opened at each step (their URIs, outermost first); empty for every
  /// other page. Entering a folder is a step of its own, so Back goes up one level.
  folders: Vec<Vec<String>>,
  at: usize,
}

impl Default for History {
  fn default() -> Self {
    History::starting_at(Page::Home)
  }
}

impl History {
  /// A history of one page: the window's first one, from the last session.
  pub fn starting_at(page: Page) -> History {
    History {
      pages: vec![page],
      folders: vec![Vec::new()],
      at: 0,
    }
  }

  pub fn current(&self) -> &Page {
    &self.pages[self.at]
  }

  pub fn can_back(&self) -> bool {
    self.at > 0
  }

  pub fn can_forward(&self) -> bool {
    self.at + 1 < self.pages.len()
  }

  /// Opens `page` after the current one, dropping whatever lay ahead. Opening the page that is
  /// open does nothing. Returns whether the page changed.
  pub fn push(&mut self, page: Page) -> bool {
    if *self.current() == page {
      return false;
    }
    self.add(page, Vec::new());
    true
  }

  fn add(&mut self, page: Page, folders: Vec<String>) {
    self.pages.truncate(self.at + 1);
    self.folders.truncate(self.at + 1);
    self.pages.push(page);
    self.folders.push(folders);
    if self.pages.len() > LIMIT {
      self.pages.remove(0);
      self.folders.remove(0);
    }
    self.at = self.pages.len() - 1;
  }

  /// The folders the current step has open (only the Library has any).
  pub fn folders(&self) -> &[String] {
    &self.folders[self.at]
  }

  /// The Library opened a folder, went up or back to its root: a step of its own. Does nothing
  /// off the Library or when the path is the one already open.
  pub fn push_folders(&mut self, folders: Vec<String>) -> bool {
    if *self.current() != Page::Library || self.folders() == folders.as_slice() {
      return false;
    }
    self.add(Page::Library, folders);
    true
  }

  /// A playlist was deleted: its pages leave the history, so Back and Forward never land on it.
  /// When the open page was one, the history stands on the page before it (or the first left).
  /// Returns whether the open page changed.
  pub fn forget_playlist(&mut self, uri: &str) -> bool {
    self.forget_where(|page| matches!(page, Page::Playlist(target) if target.id == uri))
  }

  /// "Use local files" went off: the Local files page leaves the history the same way.
  pub fn forget_local_files(&mut self) -> bool {
    self.forget_where(|page| *page == Page::LocalFiles)
  }

  /// The "Folders" view went off: folder pages leave the history, and an open one gives way to
  /// the Local files list. Returns whether the open page changed.
  pub fn forget_local_folders(&mut self) -> bool {
    let open = matches!(self.current(), Page::LocalFolder(_));
    let forgot = self.forget_where(|page| matches!(page, Page::LocalFolder(_)));
    if open {
      self.push(Page::LocalFiles);
    }
    forgot
  }

  fn forget_where(&mut self, is: impl Fn(&Page) -> bool) -> bool {
    let was_open = is(self.current());
    if !self.pages.iter().any(&is) {
      return false;
    }
    let steps = std::mem::take(&mut self.pages)
      .into_iter()
      .zip(std::mem::take(&mut self.folders));
    let mut at = 0;
    for (index, (page, folders)) in steps.enumerate() {
      // Two steps that now stand side by side and show the same are one: Back must always move.
      let repeats = self.pages.last() == Some(&page) && self.folders.last() == Some(&folders);
      if !is(&page) && !repeats {
        self.pages.push(page);
        self.folders.push(folders);
      }
      if index == self.at {
        at = self.pages.len().saturating_sub(1);
      }
    }
    if self.pages.is_empty() {
      *self = History::default();
      return true;
    }
    self.at = at;
    was_open
  }

  pub fn back(&mut self) -> bool {
    let can = self.can_back();
    if can {
      self.at -= 1;
    }
    can
  }

  pub fn forward(&mut self) -> bool {
    let can = self.can_forward();
    if can {
      self.at += 1;
    }
    can
  }

  /// The tab the current page belongs to: a collection page is under Library (the mock's
  /// `playlist` route lights the Library tab however it was reached), Home and Library are themselves.
  pub fn tab(&self) -> Tab {
    if self.current().target().is_some()
      || matches!(
        self.current(),
        Page::LikedSongs | Page::LocalFiles | Page::LocalFolder(_)
      )
    {
      return Tab::Library;
    }
    self.pages[..=self.at]
      .iter()
      .rev()
      .find_map(|page| match page {
        Page::Home => Some(Tab::Home),
        Page::Library => Some(Tab::Library),
        Page::Lyrics => Some(Tab::Lyrics),
        Page::Visualizer => Some(Tab::Visualizer),
        Page::Party => Some(Tab::Party),
        _ => None,
      })
      .unwrap_or(Tab::Home)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn playlist(id: &str) -> Page {
    Page::Playlist(Target {
      id: id.into(),
      title: format!("List {id}"),
      sub: String::new(),
      image_url: None,
    })
  }

  fn path(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| (*part).to_owned()).collect()
  }

  #[test]
  fn a_search_page_is_never_the_page_the_next_start_opens() {
    assert_eq!(Page::Search("daft".into()).remembered(), Page::Home);
    assert_eq!(Page::Library.remembered(), Page::Library);
    assert_eq!(playlist("a").remembered(), playlist("a"));
    // Two searches are two pages; the same query is the page that is open.
    let mut history = History::default();
    assert!(history.push(Page::Search("a".into())));
    assert!(!history.push(Page::Search("a".into())));
    assert!(history.push(Page::Search("b".into())));
    assert_eq!(history.tab(), Tab::Home);
  }

  #[test]
  fn a_deleted_playlist_leaves_the_history_and_the_open_page_steps_back() {
    let mut history = History::default();
    history.push(playlist("a"));
    history.push(Page::Library);
    history.push(playlist("a"));
    history.push(playlist("b"));
    assert!(!history.forget_playlist("x"), "unknown: nothing");
    // On "b" while "a" goes: the open page stays "b".
    assert!(!history.forget_playlist("a"));
    assert_eq!(*history.current(), playlist("b"));
    assert!(history.back());
    assert_eq!(*history.current(), Page::Library);
    assert!(history.back());
    assert_eq!(*history.current(), Page::Home, "the pages of 'a' are gone");
    assert!(history.forward() && history.forward());
    assert_eq!(*history.current(), playlist("b"));
  }

  #[test]
  fn forgetting_a_page_between_two_equal_ones_leaves_one_step_so_back_always_moves() {
    let mut history = History::default();
    history.push(Page::Library);
    history.push_folders(path(&["f"]));
    history.push(Page::Home);
    history.push(playlist("a"));
    history.push(Page::Home);
    history.push(playlist("b"));
    assert!(!history.forget_playlist("a"));
    assert_eq!(*history.current(), playlist("b"));
    assert!(history.back());
    assert_eq!(*history.current(), Page::Home);
    assert!(history.back());
    // The Library in a folder and at its root are two steps, not one.
    assert_eq!(
      (history.current(), history.folders().len()),
      (&Page::Library, 1)
    );
    assert!(history.back());
    assert_eq!(
      (history.current(), history.folders().len()),
      (&Page::Library, 0)
    );
    // The open page is the one that goes, between two equal ones.
    let mut history = History::default();
    history.push(playlist("a"));
    history.push(Page::Home);
    assert!(history.back());
    assert!(history.forget_playlist("a"));
    assert_eq!(*history.current(), Page::Home);
    assert!(!history.can_back() && !history.can_forward());
  }

  #[test]
  fn deleting_the_open_playlist_lands_on_the_page_before_it() {
    let mut history = History::default();
    history.push(Page::Library);
    history.push(playlist("a"));
    assert!(history.forget_playlist("a"));
    assert_eq!(*history.current(), Page::Library);
    assert!(!history.can_forward());
    let mut only = History::starting_at(playlist("a"));
    assert!(only.forget_playlist("a"));
    assert_eq!(
      *only.current(),
      Page::Home,
      "an empty history starts over at Home"
    );
  }

  #[test]
  fn entering_folders_are_steps_back_goes_up_one_level_and_forward_re_enters() {
    let mut history = History::default();
    history.push(Page::Library);
    assert!(history.push_folders(path(&["a"])));
    assert!(history.push_folders(path(&["a", "b"])));
    assert_eq!(history.folders(), path(&["a", "b"]).as_slice());
    assert!(history.back());
    assert_eq!(history.folders(), path(&["a"]).as_slice());
    assert!(history.back());
    assert!(history.folders().is_empty());
    assert_eq!(*history.current(), Page::Library);
    assert!(history.back());
    assert_eq!(*history.current(), Page::Home);
    assert!(history.forward() && history.forward());
    assert_eq!(history.folders(), path(&["a"]).as_slice());
  }

  #[test]
  fn a_folder_step_needs_the_library_and_a_new_path() {
    let mut history = History::default();
    assert!(!history.push_folders(path(&["a"])), "Home has no folders");
    history.push(Page::Library);
    assert!(
      !history.push_folders(Vec::new()),
      "the root is already open"
    );
    assert!(history.push_folders(path(&["a"])));
    assert!(!history.push_folders(path(&["a"])));
    // Going to the root again is a step too: Back returns to the folder.
    assert!(history.push_folders(Vec::new()));
    assert!(history.back());
    assert_eq!(history.folders(), path(&["a"]).as_slice());
  }

  #[test]
  fn another_page_opened_inside_a_folder_comes_back_to_that_folder() {
    let mut history = History::default();
    history.push(Page::Library);
    history.push_folders(path(&["a"]));
    history.push(playlist("p"));
    assert!(history.folders().is_empty());
    assert!(history.back());
    assert_eq!(history.folders(), path(&["a"]).as_slice());
  }

  #[test]
  fn a_history_started_at_a_page_holds_just_that_page() {
    let history = History::starting_at(playlist("a"));
    assert_eq!(*history.current(), playlist("a"));
    assert!(!history.can_back() && !history.can_forward());
  }

  #[test]
  fn a_new_history_is_on_home_with_nowhere_to_go() {
    let history = History::default();
    assert_eq!(*history.current(), Page::Home);
    assert!(!history.can_back() && !history.can_forward());
  }

  #[test]
  fn pushing_opens_the_page_and_back_and_forward_walk_the_stack() {
    let mut history = History::default();
    assert!(history.push(Page::Library));
    assert!(history.push(playlist("a")));
    assert_eq!(*history.current(), playlist("a"));
    assert!(history.can_back() && !history.can_forward());
    assert!(history.back());
    assert_eq!(*history.current(), Page::Library);
    assert!(history.can_forward());
    assert!(history.forward());
    assert_eq!(*history.current(), playlist("a"));
    assert!(!history.forward());
    assert!(history.back() && history.back());
    assert_eq!(*history.current(), Page::Home);
    assert!(!history.back(), "back stops at the first page");
  }

  #[test]
  fn pushing_after_going_back_drops_the_forward_part() {
    let mut history = History::default();
    history.push(Page::Library);
    history.push(playlist("a"));
    history.back();
    history.push(playlist("b"));
    assert!(!history.can_forward());
    history.back();
    assert_eq!(*history.current(), Page::Library);
    history.forward();
    assert_eq!(*history.current(), playlist("b"));
  }

  #[test]
  fn pushing_the_open_page_again_changes_nothing() {
    let mut history = History::default();
    assert!(!history.push(Page::Home));
    history.push(playlist("a"));
    // The same playlist with another title (a card from another shelf) is the same page.
    let again = Page::Playlist(Target {
      id: "a".into(),
      title: "renamed".into(),
      sub: String::new(),
      image_url: Some("x".into()),
    });
    assert!(!history.push(again));
    history.back();
    assert!(
      history.can_forward(),
      "a refused push keeps the forward part"
    );
  }

  #[test]
  fn the_history_keeps_a_bounded_number_of_pages() {
    let mut history = History::default();
    for n in 0..300 {
      history.push(playlist(&n.to_string()));
    }
    assert!(history.pages.len() <= LIMIT);
    assert_eq!(*history.current(), playlist("299"));
    assert!(history.can_back());
  }

  #[test]
  fn a_collection_underlines_the_library_tab_as_the_mocks_playlist_route_does() {
    let mut history = History::default();
    history.push(playlist("a"));
    assert_eq!(history.tab(), Tab::Library);
    history.push(Page::Library);
    history.push(playlist("b"));
    assert_eq!(history.tab(), Tab::Library);
  }

  #[test]
  fn a_collection_page_asks_the_engine_for_its_data_and_home_and_library_ask_for_nothing() {
    assert_eq!(
      playlist("spotify:playlist:a").open_action(true),
      Some(Action::Open(OpenTarget::Playlist {
        id: "spotify:playlist:a".into(),
        from_search: false
      }))
    );
    assert!(matches!(
      playlist("x").open_action(false),
      Some(Action::Open(OpenTarget::Playlist {
        from_search: true,
        ..
      }))
    ));
    assert_eq!(
      Page::LikedSongs.open_action(false),
      Some(Action::OpenLibrary(LibraryTarget::LikedSongs))
    );
    assert_eq!(Page::Home.open_action(false), None);
    assert_eq!(Page::Library.open_action(false), None);
  }

  #[test]
  fn the_library_tab_from_a_playlist_opens_the_library_and_back_returns_to_the_playlist() {
    let mut history = History::default();
    history.push(Page::Library);
    history.push(playlist("a"));
    let click = Tab::Library.click(history.current());
    assert_eq!(click, TabClick::Open(Page::Library));
    if let TabClick::Open(page) = click {
      history.push(page);
    }
    assert_eq!(*history.current(), Page::Library);
    assert!(history.back());
    assert_eq!(*history.current(), playlist("a"));
  }

  #[test]
  fn a_tab_clicked_on_its_own_page_scrolls_to_the_top() {
    assert_eq!(Tab::Library.click(&Page::Library), TabClick::ScrollTop);
    assert_eq!(Tab::Home.click(&Page::Home), TabClick::ScrollTop);
    assert_eq!(Tab::Home.click(&Page::Library), TabClick::Open(Page::Home));
    assert_eq!(
      Tab::Library.click(&Page::LikedSongs),
      TabClick::Open(Page::Library)
    );
  }

  #[test]
  fn home_library_and_lyrics_tabs_open_pages_and_the_lyrics_page_lights_its_own_tab() {
    assert_eq!(Tab::Home.page(), Some(Page::Home));
    assert_eq!(Tab::Library.page(), Some(Page::Library));
    assert_eq!(Tab::Lyrics.page(), Some(Page::Lyrics));
    assert_eq!(Tab::Visualizer.page(), Some(Page::Visualizer));
    assert_eq!(Tab::Party.page(), Some(Page::Party));
    let mut history = History::default();
    history.push(Page::Lyrics);
    assert_eq!(history.tab(), Tab::Lyrics);
    assert_eq!(Page::Lyrics.open_action(false), None);
  }

  #[test]
  fn the_local_files_page_asks_the_engine_for_nothing_and_lights_the_library_tab() {
    assert_eq!(Page::LocalFiles.open_action(false), None);
    assert_eq!(Page::LocalFiles.target(), None);
    let mut history = History::default();
    history.push(Page::Library);
    history.push(Page::LocalFiles);
    assert_eq!(history.tab(), Tab::Library);
    assert_eq!(
      Tab::Library.click(&Page::LocalFiles),
      TabClick::Open(Page::Library)
    );
    // It is remembered as the last page like any other.
    assert_eq!(Page::LocalFiles.remembered(), Page::LocalFiles);
  }

  #[test]
  fn turning_local_files_off_takes_its_page_out_of_the_history() {
    let mut history = History::default();
    history.push(Page::Library);
    history.push(Page::LocalFiles);
    assert!(history.forget_local_files(), "the open page changed");
    assert_eq!(*history.current(), Page::Library);
    assert!(!history.can_forward());
    assert!(!history.forget_local_files(), "nothing left to forget");
  }

  #[test]
  fn leaving_the_folders_view_takes_folder_pages_out_and_lands_on_the_list() {
    let folder = |path: &str| Page::LocalFolder(path.to_owned());
    let mut history = History::default();
    history.push(Page::Library);
    history.push(Page::LocalFiles);
    history.push(folder("a"));
    history.push(folder("a/b"));
    assert!(history.forget_local_folders(), "the open page changed");
    assert_eq!(*history.current(), Page::LocalFiles);
    assert!(!history.can_forward());
    assert!(history.back() && *history.current() == Page::Library);
    assert!(history.forward() && *history.current() == Page::LocalFiles);
    assert!(!history.forget_local_folders(), "nothing left to forget");
    // A folder page further back is dropped too, and the open page stays.
    let mut history = History::default();
    history.push(folder("a"));
    history.push(Page::Library);
    assert!(!history.forget_local_folders());
    assert_eq!(*history.current(), Page::Library);
    assert!(!history.back() || *history.current() != folder("a"));
    assert_eq!(Page::LocalFolder("a".into()).kind(), "Folder");
    assert_eq!(history.tab(), Tab::Home);
  }
}
