//! The collection pages (the mock's `renderPlaylist`): a playlist, an album, an artist, a show and
//! the liked songs. A cover hero, the actions, then the track table with a sticky header.
//!
//! Where the content comes from: the page asks the engine for its data when it opens
//! (`nav::Page::open_action`) and reads a snapshot of the page from disk at the same time
//! (`Command::Restore`), so a page opened before shows at once, marked stale, and the engine's
//! answer replaces it quietly. [`content_of`] picks between the two by the page's key: the
//! engine's content counts only for the page it belongs to, so a header is never drawn over
//! another page's rows.

use super::card_menu;
use super::local_folders::{self, FolderPage};
use super::name_dialog::{Answer, NameDialog};
use super::table::{self, Sort};
use super::{heading, scroll, Pick};
use crate::core::action::{Action, ListTarget};
use crate::core::app::{SwitchStart, LIKED_TARGET, LOCAL_TARGET};
use crate::egui_ui::cache::{Covers, Size};
use crate::egui_ui::catalogue::count_label;
use crate::egui_ui::collections::page_key;
use crate::egui_ui::edit;
use crate::egui_ui::glyphs;
use crate::egui_ui::link::{Call, Command};
use crate::egui_ui::menu;
use crate::egui_ui::model::{Card, CardKind, CollectionView, Kind, LocalState, Snapshot};
use crate::egui_ui::nav::Page;
use crate::egui_ui::style::{self, mix, Palette};
use crate::egui_ui::toast::Notice;
use crate::egui_ui::widgets::select;
use crate::egui_ui::widgets::{cover, dnd, image_menu, prefs, Icon, IconButton, Tone};
use eframe::egui::epaint::Shadow;
use eframe::egui::{
  self, pos2, vec2, Align, Area, Color32, CornerRadius, Frame, Id, Key, Layout, Margin, Order,
  Rect, RichText, Sense, Stroke, Ui,
};
use std::collections::BTreeMap;
use std::sync::Arc;

/// The window width under which the hero's cover and title shrink (the mock's 1000 px rule).
const NARROW: f32 = 720.0;
/// What a page shows now.
pub enum Content<'a> {
  /// The engine's own content for this page.
  Live(&'a Arc<CollectionView>),
  /// A snapshot from an earlier session (or earlier in this one) that the engine has yet to confirm.
  Cached(&'a Arc<CollectionView>),
  /// Nothing yet: the page shows what the card that opened it knew.
  Empty,
}

impl Content<'_> {
  pub fn view(&self) -> Option<&Arc<CollectionView>> {
    match self {
      Content::Live(view) | Content::Cached(view) => Some(view),
      Content::Empty => None,
    }
  }
}

/// A page's kind and key: a playlist's URI, the id of an album, an artist or a show, `liked`.
pub fn key_of(page: &Page) -> Option<(Kind, String)> {
  match page {
    Page::Playlist(t) => Some((Kind::Playlist, t.id.clone())),
    Page::Album(t) => Some((Kind::Album, t.id.clone())),
    Page::Artist(t) => Some((Kind::Artist, t.id.clone())),
    Page::Podcast(t) => Some((Kind::Podcast, t.id.clone())),
    Page::LikedSongs => Some((Kind::Liked, "liked".to_owned())),
    Page::LocalFiles => Some((Kind::Local, crate::egui_ui::model::LOCAL_KEY.to_owned())),
    Page::LocalFolder(path) => Some((Kind::Local, super::local_folders::key_of(path))),
    Page::Home
    | Page::Library
    | Page::Lyrics
    | Page::Visualizer
    | Page::Party
    | Page::Search(_) => None,
  }
}

/// The key a page's sort is remembered under in `settings.yml` (`collection_sorts`):
/// `playlist:<uri>`, `album:<id>`, `artist:<id>`, `podcast:<id>`, `liked`.
pub fn sort_key(page: &Page) -> Option<String> {
  let (kind, key) = key_of(page)?;
  let kind = match kind {
    Kind::Playlist => "playlist",
    Kind::Album => "album",
    Kind::Artist => "artist",
    Kind::Podcast => "podcast",
    Kind::Liked => return Some("liked".to_owned()),
    Kind::Local => return Some("local".to_owned()),
  };
  Some(format!("{kind}:{key}"))
}

/// The content of `page`: the engine's when its slot holds this page, else the snapshot read
/// from disk for it (stale unless the window runs offline), else nothing. The engine's content
/// counts only once it has rows or says it is complete, so a header with no rows yet does not
/// hide a snapshot that has them.
pub fn content_of<'a>(page: &Page, view: &'a Snapshot) -> Content<'a> {
  let Some((kind, key)) = key_of(page) else {
    return Content::Empty;
  };
  let live = view.collections.slot(kind).filter(|held| held.key == key);
  let cached = view
    .cached
    .iter()
    .find(|cached| cached.view.kind == kind && cached.view.key == key);
  match (live, cached) {
    (Some(live), Some(cached)) if live.len() == 0 && cached.view.len() > 0 => {
      if cached.stale {
        Content::Cached(&cached.view)
      } else {
        Content::Live(&cached.view)
      }
    }
    (Some(live), _) => Content::Live(live),
    (None, Some(cached)) if cached.stale => Content::Cached(&cached.view),
    (None, Some(cached)) => Content::Live(&cached.view),
    (None, None) => Content::Empty,
  }
}

/// The command that reads the page's snapshot from disk.
pub fn restore_command(page: &Page) -> Option<Command> {
  let (kind, key) = key_of(page)?;
  page_key(kind, &key).map(Command::Restore)
}

/// What the page remembers between frames.
#[derive(Default)]
pub struct State {
  /// The page this state belongs to; another page starts it over.
  key: Option<(Kind, String)>,
  sort: Sort,
  /// The sort `settings.yml` holds for this page: a `sort` that differs from it is saved.
  stored: Sort,
  /// Every page's remembered sort (`settings.yml`, `collection_sorts`), fed by the window when
  /// they change; a page opens with its own. Only the view is ordered: the playlist itself is never
  /// reordered on Spotify.
  pub remembered: BTreeMap<String, Sort>,
  filter: String,
  /// The row that was clicked (an index into the view).
  selected: Option<usize>,
  /// The rows shown for the view, sort and filter below (rebuilt only when one of them changes).
  shown: Shown,
  /// The row count the next page was last asked for, so one length asks once.
  asked_at: usize,
  /// The album footer asked for its first track's details (once per page).
  footer_asked: bool,
  popup: Option<Popup>,
  /// The song the open playlist picker adds, kept from the press that opened it: the list may
  /// change while the picker is open.
  picker_song: Option<String>,
  /// The "Rename playlist" dialog while it is open.
  renaming: Option<NameDialog>,
  picker_filter: String,
  /// Playlists added to in this opening of the picker (Ctrl+click keeps it open).
  picker_added: Vec<String>,
  /// A press on the button that closed the popup swallows the click that follows it.
  swallow: bool,
  /// An artist's Popular list shows ten rows instead of five.
  popular_more: bool,
  /// The artist shelves that show every card instead of one row.
  shelves_open: Vec<&'static str>,
  /// The artist's About text shows in full.
  about_open: bool,
  /// The Play (`false`) or Shuffle (`true`) button was pressed this frame: it plays once the
  /// shown order is known.
  play_pressed: Option<bool>,
  /// The folder page of the Local files "Folders" view that is open (made once per folder and
  /// scan, see `local_folders`).
  folder: Option<Arc<FolderPage>>,
}

/// An empty row cache, for the tests of the pages that sit on this table.
#[cfg(test)]
pub(super) fn test_shown() -> Shown {
  Shown::default()
}

#[derive(Default)]
pub(super) struct Shown {
  view: Option<Arc<CollectionView>>,
  /// The dates the rows were ordered with (the engine's, by playlist position).
  info: Option<Arc<crate::egui_ui::model::InfoView>>,
  sort: Sort,
  filter: String,
  rows: Vec<usize>,
}

impl Shown {
  pub(super) fn rows(
    &mut self,
    view: &Arc<CollectionView>,
    info: &Arc<crate::egui_ui::model::InfoView>,
    sort: Sort,
    filter: &str,
    direct: Option<&[bool]>,
  ) -> &[usize] {
    // The dates only matter to a sort by them: any other order keeps its rows when they arrive.
    let dated = sort.column == table::Column::Added;
    let same = self
      .view
      .as_ref()
      .is_some_and(|held| Arc::ptr_eq(held, view))
      && (!dated
        || self
          .info
          .as_ref()
          .is_some_and(|held| Arc::ptr_eq(held, info)))
      && self.sort == sort
      && self.filter == filter;
    if !same {
      let added = table::added_dates(view, info);
      self.rows = table::order(view, sort, filter, &added);
      // A folder page lists only the songs lying in the folder itself, until a filter is typed:
      // then it searches everything below.
      if let (Some(direct), true) = (direct, filter.trim().is_empty()) {
        self
          .rows
          .retain(|&row| direct.get(row).copied().unwrap_or(false));
      }
      self.info = Some(Arc::clone(info));
      self.view = Some(Arc::clone(view));
      self.sort = sort;
      self.filter = filter.to_owned();
    }
    &self.rows
  }
}

/// The open popup: the "more" menu, or the playlist picker for a row (which the table lights).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Popup {
  More(Rect),
  Add(usize, Rect),
}

impl State {
  /// A popup of the page is open (Escape closes it).
  pub fn has_popup(&self) -> bool {
    self.popup.is_some()
  }

  /// The "add to playlist" picker of row `index` opens under `anchor` (the row's button). The
  /// search page's song table has no page of its own and borrows this picker.
  pub(super) fn open_picker(&mut self, view: &CollectionView, index: usize, anchor: Rect) {
    // A press on the button that closed the picker is not a request for another.
    if std::mem::take(&mut self.swallow) {
      self.popup = None;
    } else {
      self.popup = Some(Popup::Add(index, anchor));
      self.picker_song = view.playlist_uri(index);
      self.picker_filter.clear();
      self.picker_added.clear();
    }
  }

  /// The row the open picker belongs to (the table keeps that row lit).
  pub(super) fn picker_row(&self) -> Option<usize> {
    match self.popup {
      Some(Popup::Add(row, _)) => Some(row),
      _ => None,
    }
  }

  /// The list of the page changed (an edit, a reload): the selection, the clicked row and the
  /// picker's row go with their songs. *Why:* they are row numbers, and a number means another
  /// song after a move, so Delete or Enter would hit the wrong one.
  fn follow(&mut self, ctx: &egui::Context, view: &Arc<CollectionView>, table: Id) {
    let Some(old) = self.shown.view.as_ref() else {
      return;
    };
    if Arc::ptr_eq(old, view) || old.kind != view.kind || old.key != view.key {
      return;
    }
    let marked = select::with(ctx, |selection| selection.count(table)) > 0;
    if !marked && self.selected.is_none() && self.popup.is_none() {
      return;
    }
    let to = table::follow(old, view);
    select::with(ctx, |selection| selection.remap(table, |row, _| to(row)));
    self.selected = self.selected.and_then(&to);
    if let Some(Popup::Add(row, _)) = self.popup.as_mut() {
      *row = to(*row).unwrap_or(usize::MAX);
    }
  }

  fn sync(&mut self, page: &Page) {
    let key = key_of(page);
    if self.key != key {
      let sort = sort_key(page)
        .and_then(|name| self.remembered.get(&name).copied())
        .unwrap_or_default();
      *self = State {
        key,
        sort,
        stored: sort,
        remembered: std::mem::take(&mut self.remembered),
        ..State::default()
      };
    }
  }

  /// The command that saves the page's sort, once it differs from the one stored for it.
  fn remember_sort(&mut self, page: &Page) -> Option<Command> {
    if self.sort == self.stored {
      return None;
    }
    let key = sort_key(page)?;
    self.stored = self.sort;
    if self.sort.is_original() {
      self.remembered.remove(&key);
    } else {
      self.remembered.insert(key.clone(), self.sort);
    }
    Some(Command::RememberSort(key, self.sort))
  }
}

/// What the hero shows.
pub struct Hero {
  pub kind: &'static str,
  pub title: String,
  pub line: String,
  pub image_url: Option<String>,
  /// A glyph on the cover when there is no picture (liked songs).
  pub glyph: Option<Icon>,
  /// The picture is a circle (an artist).
  pub round: bool,
  /// What the playlist says about itself (plain text), shown muted under the title.
  pub description: String,
}

/// How many lines of the description the hero shows; the whole text is on hover.
const DESCRIPTION_LINES: usize = 3;

/// "1 h 31 min" / "42 min" for the rows' total time.
pub fn long_duration(ms: u64) -> String {
  let minutes = (ms as f64 / 60_000.0).round() as u64;
  if minutes >= 60 {
    format!("{} h {} min", minutes / 60, minutes % 60)
  } else {
    format!("{minutes} min")
  }
}

/// The line under the title: counts, the total time, who made it.
pub fn meta_line(view: &CollectionView) -> String {
  // Summed straight off the rows: this runs every frame, so it must not build a `Line` each.
  let total: u64 = if view.kind == Kind::Podcast {
    view.episodes.iter().map(|e| e.duration_ms).sum()
  } else {
    view.tracks.iter().map(|t| t.duration_ms).sum()
  };
  // The time is the loaded rows' sum, true only once they are all there.
  let time = (!view.has_more && total > 0).then(|| long_duration(total));
  let n = view.total.max(view.len() as u32);
  let parts: Vec<Option<String>> = match view.kind {
    Kind::Playlist => vec![
      Some(count_label(n, "track", "tracks")),
      time,
      (!view.owner.is_empty()).then(|| format!("by {}", view.owner)),
    ],
    Kind::Album => vec![
      Some(count_label(n, "track", "tracks")),
      time,
      (!view.owner.is_empty()).then(|| view.owner.clone()),
      (!view.year.is_empty()).then(|| view.year.clone()),
    ],
    Kind::Artist => vec![
      (!view.albums.is_empty())
        .then(|| count_label(view.albums.len() as u32, "release", "releases")),
      (!view.related.is_empty()).then(|| {
        count_label(
          view.related.len() as u32,
          "similar artist",
          "similar artists",
        )
      }),
      (!view.tracks.is_empty())
        .then(|| count_label(view.tracks.len() as u32, "top track", "top tracks")),
    ],
    Kind::Liked | Kind::Local => vec![Some(count_label(n, "song", "songs")), time],
    Kind::Podcast => vec![
      (!view.owner.is_empty()).then(|| view.owner.clone()),
      Some(count_label(n, "episode", "episodes")),
    ],
  };
  parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

/// The title, line and cover of a page: the engine's facts once there are some, else what the
/// card that opened the page knew.
pub fn hero(page: &Page, content: &Content, snapshot: &Snapshot) -> Hero {
  let view = content.view();
  match page {
    Page::LikedSongs => Hero {
      kind: page.kind(),
      title: "Liked Songs".to_owned(),
      line: view.map_or_else(
        || crate::egui_ui::catalogue::liked_line(snapshot.library.liked_total),
        |view| meta_line(view),
      ),
      image_url: None,
      glyph: Some(Icon::HeartFilled),
      round: false,
      description: String::new(),
    },
    Page::LocalFiles => Hero {
      kind: page.kind(),
      title: "Local files".to_owned(),
      // Once the list is complete the line counts songs and time; until then it says what the
      // scan is doing (or why there is nothing).
      line: match (snapshot.local.state, view) {
        (LocalState::Ready, Some(view)) => meta_line(view),
        _ => snapshot.local.line(),
      },
      image_url: None,
      glyph: Some(Icon::Folder),
      round: false,
      description: snapshot.local.folder.clone(),
    },
    other => {
      let target = other.target();
      let title = view
        .map(|view| view.title.clone())
        .filter(|title| !title.is_empty())
        .or_else(|| target.map(|t| t.title.clone()))
        .unwrap_or_default();
      Hero {
        kind: other.kind(),
        line: view.map_or_else(
          || target.map(|t| t.sub.clone()).unwrap_or_default(),
          |view| meta_line(view),
        ),
        title,
        image_url: view
          .and_then(|view| view.image_url.clone())
          .or_else(|| other.cover_url().map(str::to_owned)),
        glyph: None,
        round: other.kind() == "Artist",
        description: view
          .map(|view| view.description.clone())
          .unwrap_or_default(),
      }
    }
  }
}

/// The commands behind the Play and Shuffle buttons: the whole page plays from its start, and
/// shuffle is switched on first.
///
/// The Local files list shuffles itself instead: `SetShuffle` reaches Spotify's shuffle when no
/// local song is playing yet, and a decoded queue is only shuffled by the engine when its own
/// shuffle was already on (the first song would still be the list's first). So the window sends
/// the songs in a random order and leaves every shuffle switch alone.
pub fn play_all(view: &CollectionView, shuffle: bool) -> Vec<Command> {
  let mut commands = play_all_seeded(view, shuffle, clock_seed());
  commands.extend(table::rest(view, Sort::default(), "", &commands));
  commands
}

fn play_all_seeded(view: &CollectionView, shuffle: bool, seed: u64) -> Vec<Command> {
  if view.kind == Kind::Local && shuffle {
    let uris = shuffled(table::uris_of(view), seed);
    return vec![Command::act(Action::PlayUris { uris, offset: None })];
  }
  let mut commands = Vec::new();
  if shuffle {
    commands.push(Command::act(Action::SetShuffle(true)));
  }
  if let Some(mixed) = table::mixed_first(view, shuffle) {
    commands.push(mixed);
    return commands;
  }
  match view.context_uri() {
    Some(uri) => commands.push(Command::act(Action::PlayContext { uri, offset: None })),
    None => {
      let all: Vec<usize> = (0..view.len()).collect();
      let playable: Vec<usize> = (0..view.len())
        .filter(|&at| view.line(at).is_some_and(|line| line.is_playable()))
        .collect();
      // Shuffle: from a random song, as a list with a context starts.
      let at = match playable.len() as u64 {
        songs if shuffle && songs > 0 => playable[(seed % songs) as usize],
        _ => 0,
      };
      commands.extend(table::play(view, &all, at, true, Sort::default()));
    }
  }
  commands
}

/// The Play and Shuffle buttons of a page: the list in the order the table shows it (`shown`,
/// from `table::order`, the order the rows are drawn in). A list in its own order plays its
/// context as before (`play_all`); a sorted or filtered one plays the shown rows from the first
/// playable one, as a click on that row would, and with Shuffle from a random one of them.
pub fn play_shown(
  view: &CollectionView,
  shown: &[usize],
  sort: Sort,
  filtered: bool,
  shuffle: bool,
) -> Vec<Command> {
  play_shown_seeded(view, shown, sort, filtered, shuffle, clock_seed())
}

fn play_shown_seeded(
  view: &CollectionView,
  shown: &[usize],
  sort: Sort,
  filtered: bool,
  shuffle: bool,
  seed: u64,
) -> Vec<Command> {
  // Under "spotagui controls playback" the list's own order is played as a list too.
  let reordered = !sort.is_original() || filtered || table::controls();
  let playable: Vec<usize> = (0..shown.len())
    .filter(|&at| view.line(shown[at]).is_some_and(|line| line.is_playable()))
    .collect();
  if !reordered
    || playable.is_empty()
    || view.kind == Kind::Podcast
    || (view.kind == Kind::Local && shuffle)
  {
    return play_all_seeded(view, shuffle, seed);
  }
  let mut commands = Vec::new();
  if shuffle {
    commands.push(Command::act(Action::SetShuffle(true)));
  }
  if let Some(mixed) =
    table::mixed_first_shown(view, shown, Some(table::sort_criteria(sort)), shuffle)
  {
    commands.push(mixed);
    return commands;
  }
  let at = if shuffle {
    playable[(seed % playable.len() as u64) as usize]
  } else {
    playable[0]
  };
  commands.extend(table::play(view, shown, at, true, sort));
  commands
}

/// The Play (or Shuffle) button of a folder of the "Folders" view, and the play button on its
/// tile: every song below the folder in the page's sort, not just the rows its table lists.
fn play_folder(
  view: &CollectionView,
  info: &crate::egui_ui::model::InfoView,
  sort: Sort,
  shuffle: bool,
) -> Vec<Command> {
  let all = table::order(view, sort, "", &table::added_dates(view, info));
  play_shown(view, &all, sort, false, shuffle)
}

/// What the empty Local files page says, by how the scan stands.
pub fn local_empty_text(status: &crate::egui_ui::model::LocalStatus) -> String {
  match status.state {
    LocalState::NoFolder => {
      "No music folder is set. Choose one in Preferences, under Library.".to_owned()
    }
    LocalState::NotScanned => {
      "The music folder has not been scanned yet. Press Rescan in Preferences, under Library, \
       Local files."
        .to_owned()
    }
    LocalState::Scanning { .. } => "Looking for songs…".to_owned(),
    LocalState::Missing => format!(
      "The folder {} was not found. Choose another in Preferences, under Library.",
      status.folder
    ),
    LocalState::Empty => format!(
      "No songs found in {}. Supported files: mp3, flac, ogg, m4a, aac, wav.",
      status.folder
    ),
    LocalState::Ready => "Nothing here yet.".to_owned(),
  }
}

/// A seed from the clock, for a shuffle that should differ every time.
fn clock_seed() -> u64 {
  std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .map_or(0x9e37_79b9_7f4a_7c15, |since| {
      since.as_nanos() as u64 ^ (since.as_secs() << 32)
    })
}

/// `items` in a random order for `seed` (Fisher-Yates over a small xorshift generator: the order
/// only has to look random, and a fixed seed makes it testable).
fn shuffled(mut items: Vec<String>, seed: u64) -> Vec<String> {
  let mut state = seed | 1;
  let mut next = move || {
    state ^= state << 13;
    state ^= state >> 7;
    state ^= state << 17;
    state
  };
  for at in (1..items.len()).rev() {
    items.swap(at, (next() % (at as u64 + 1)) as usize);
  }
  items
}

/// The room above the table: the action row (18 above a 40 point pill, 14 below).
const ACTIONS_BLOCK: f32 = 18.0 + 40.0 + 14.0;
/// How many placeholder rows a page with nothing cached shows.
const SKELETON_ROWS: usize = 9;

/// Placeholder rows in the table's own area, as high as real rows and starting where the real
/// table starts (under the actions and the header), so the page does not move when it fills.
fn skeleton(ui: &mut Ui, palette: &Palette, artist: bool) {
  ui.add_space(ACTIONS_BLOCK);
  if !artist {
    ui.add_space(table::HEAD);
  }
  let fill = palette.raised.gamma_multiply(0.55);
  for _ in 0..SKELETON_ROWS {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), table::ROW), Sense::hover());
    if !ui.is_rect_visible(rect) {
      continue;
    }
    let cover = egui::Rect::from_min_size(
      egui::pos2(rect.left() + 10.0, rect.center().y - 19.0),
      vec2(38.0, 38.0),
    );
    ui.painter().rect_filled(cover, CornerRadius::same(6), fill);
    let words = rect.left() + 10.0 + 38.0 + 12.0;
    for (dy, width) in [(-9.0, 180.0), (9.0, 110.0)] {
      let bar = egui::Rect::from_min_size(
        egui::pos2(words, rect.center().y + dy - 4.0),
        vec2(width, 8.0),
      );
      ui.painter().rect_filled(bar, CornerRadius::same(4), fill);
    }
  }
}

/// The button that keeps the page in the library: an album or show is saved, an artist followed.
pub fn save_command(view: &CollectionView) -> Option<Command> {
  let id = view.key.clone();
  let action = match (view.kind, view.saved) {
    (Kind::Album, false) => Action::SaveAlbum(id),
    (Kind::Album, true) => Action::UnsaveAlbum(id),
    (Kind::Artist, false) => Action::FollowArtist(id),
    (Kind::Artist, true) => Action::UnfollowArtist(id),
    (Kind::Podcast, false) => Action::SaveShow(id),
    (Kind::Podcast, true) => Action::UnsaveShow(id),
    _ => return None,
  };
  Some(Command::act(action))
}

/// The "more" menu's "Add all to queue": the loaded tracks, at most this many.
const QUEUE_ALL: usize = 100;

fn queue_all(view: &CollectionView) -> Vec<Command> {
  let mut commands: Vec<Command> = (0..view.len().min(QUEUE_ALL))
    .filter_map(|index| table::queue(view, index))
    .collect();
  commands.extend(cut_notice(view, commands.len()));
  commands
}

/// Says that not the whole list was added, and how much was.
fn cut_notice(view: &CollectionView, added: usize) -> Option<Command> {
  let all = view.len().max(view.total as usize);
  (added > 0 && all > QUEUE_ALL.min(view.len()))
    .then(|| Command::Notice(Box::new(Notice::plain(format!("Added the first {added}")))))
}

/// The "more" menu's "Play next": the same loaded tracks, in front of the queue in page order.
fn play_next_all(view: &CollectionView) -> Vec<Command> {
  let rows: Vec<usize> = (0..view.len().min(QUEUE_ALL)).collect();
  let mut commands: Vec<Command> = table::queue_next(view, &rows).into_iter().collect();
  let added = match commands.first() {
    Some(Command::Call(crate::egui_ui::link::Call::QueueNext(tracks))) => tracks.len(),
    _ => 0,
  };
  commands.extend(cut_notice(view, added));
  commands
}

/// The engine's request for the next page, when the table shows its last rows and this length
/// has not been asked yet.
pub fn next_page(
  view: &CollectionView,
  built_to: usize,
  shown: usize,
  asked_at: &mut usize,
) -> Option<Command> {
  let target = match view.kind {
    Kind::Playlist => ListTarget::PlaylistTracks,
    Kind::Liked => ListTarget::SavedTracks,
    Kind::Podcast => ListTarget::ShowEpisodes,
    Kind::Album | Kind::Artist | Kind::Local => return None,
  };
  let len = view.len();
  if !view.has_more || built_to + 10 < shown || *asked_at == len {
    return None;
  }
  *asked_at = len;
  Some(Command::act(Action::LoadMore(target)))
}

#[allow(clippy::too_many_arguments)]
pub fn show(
  ui: &mut Ui,
  page: &Page,
  snapshot: &Snapshot,
  (state, folders): (&mut State, bool),
  covers: &Covers,
  palette: &Palette,
  picks: &mut Vec<Pick>,
  commands: &mut Vec<Command>,
) {
  state.sync(page);
  let key = key_of(page).map(|(_, key)| key).unwrap_or_default();
  // The "Folders" view of the Local files page: the page of the folder, over the songs below it.
  let folder = folders
    .then(|| local_folders::page_for(page, &key, snapshot, &mut state.folder))
    .flatten();
  let content = match &folder {
    Some(folder) => Content::Live(&folder.below),
    None => content_of(page, snapshot),
  };
  let hero = match &folder {
    Some(folder) => folder.hero(snapshot, page.kind()),
    None => hero(page, &content, snapshot),
  };
  scroll(ui, &format!("collection-{key}"), |ui| {
    if let Some(folder) = &folder {
      local_folders::crumb(ui, palette, folder, picks);
    }
    let renamable = matches!(page, Page::Playlist(_))
      && content
        .view()
        .is_some_and(|view| can_rename(snapshot, &view.key));
    ui.data_mut(|data| data.insert_temp(Id::unique("hero-renamable"), renamable));
    hero_ui(ui, palette, covers, &hero);
    if ui
      .data_mut(|data| data.remove_temp::<bool>(Id::unique("hero-rename-clicked")))
      .is_some()
    {
      state.renaming = Some(NameDialog::new(
        "Rename playlist",
        "Rename",
        "Playlist name",
        &hero.title,
      ));
    }
    let Some(view) = content.view() else {
      // Nothing cached yet: placeholder rows where the table will be, so nothing moves when the
      // rows arrive. The strip's pill says it is loading.
      skeleton(ui, palette, hero.kind == "Artist");
      return;
    };
    let pinned = snapshot
      .library
      .playlist_cards()
      .iter()
      .find(|card| card.uri == view.key && view.kind == Kind::Playlist)
      .map(|card| card.pinned);
    let table_id = Id::unique(("collection-table", &key));
    state.follow(ui.ctx(), view, table_id);
    actions(ui, palette, view, pinned, state, commands);
    // A new filter ends the selection: rows it hides must not be acted on unseen.
    if state.shown.filter != state.filter {
      select::with(ui.ctx(), |selection| selection.clear());
    }
    let filtering = !state.filter.trim().is_empty();
    if let Some(folder) = folder.as_ref().filter(|_| !filtering) {
      let played = local_folders::tiles(ui, palette, covers, folder, picks);
      if let Some(below) = played.and_then(|path| local_folders::below_of(&path, snapshot)) {
        commands.extend(play_folder(&below, &snapshot.info, state.sort, false));
      }
    }
    let shown = state.shown.rows(
      view,
      &snapshot.info,
      state.sort,
      &state.filter,
      folder.as_ref().map(|folder| folder.direct.as_slice()),
    );
    if let Some(shuffle) = state.play_pressed.take() {
      let start = if folder.is_some() && !filtering {
        play_folder(view, &snapshot.info, state.sort, shuffle)
      } else {
        play_shown(view, shown, state.sort, filtering, shuffle)
      };
      let rest = table::rest(view, state.sort, &state.filter, &start);
      commands.extend(start.into_iter().chain(rest));
    }
    let artist = view.kind == Kind::Artist;
    let mut add_to = None;
    // A folder that only has subfolders shows no empty table, nor a line saying it is empty.
    let tiles_only = !filtering && folder.as_ref().is_some_and(|folder| folder.only_folders());
    if shown.is_empty() {
      // An artist with no top tracks simply has no Popular; its shelves follow.
      let nothing = !artist || filtering || (view.albums.is_empty() && view.related.is_empty());
      if nothing && !tiles_only {
        let text = if !filtering {
          if view.kind == Kind::Local {
            local_empty_text(&snapshot.local)
          } else {
            "Nothing here yet.".to_owned()
          }
        } else {
          format!("No track matches “{}”.", state.filter.trim())
        };
        ui.add_space(8.0);
        ui.label(
          RichText::new(text)
            .font(style::regular(14.0))
            .color(palette.text_2),
        );
      }
    } else {
      // An artist's Popular: five rows, ten after "See more"; play still queues the whole list.
      let all = shown;
      let shown = if artist {
        heading(ui, palette, "Popular", false);
        &all[..super::artist::popular_rows(all.len(), state.popular_more, filtering)]
      } else {
        all
      };
      let playing = snapshot
        .playback
        .item
        .as_ref()
        .and_then(|item| Some((item.uri.as_deref()?, item.is_playing)));
      // Enter plays the clicked row, unless a text field is being typed in.
      let typing = ui.memory(|memory| memory.focused().is_some());
      let enter = !typing && ui.input(|input| input.key_pressed(Key::Enter));
      // The menu key (or Shift+F10) opens the menu of the clicked row.
      let menu_key = !typing
        && ui.input(|input| {
          input.key_pressed(Key::Menu) || (input.modifiers.shift && input.key_pressed(Key::F10))
        });
      // Delete, Ctrl+C, Ctrl+X, Ctrl+V over the page act on the selected rows.
      let keys =
        crate::egui_ui::widgets::clip::pressed(ui.ctx(), ui.rect_contains_pointer(ui.clip_rect()));
      let added = table::added_dates(view, &snapshot.info);
      let props = table::Props {
        view,
        shown,
        added: &added,
        sort: state.sort,
        liked: &snapshot.liked,
        // A snapshot from disk carries the hearts of when it was saved; the engine's own
        // content takes them from the live marks.
        liked_in_page: matches!(content, Content::Cached(_)).then_some(view.liked.as_slice()),
        keep: match state.popup {
          Some(Popup::Add(row, _)) => Some(row),
          _ => None,
        },
        playing,
        library: &snapshot.library,
        id: table_id,
        menu_key,
        // Ctrl+A over the page selects the rows shown.
        select_all: select::select_all_pressed(ui.ctx(), ui.rect_contains_pointer(ui.clip_rect())),
        keys: &keys,
        reorder: view.kind == Kind::Playlist
          && view.editable
          && state.sort.is_original()
          && state.filter.trim().is_empty()
          && matches!(content, Content::Live(_)),
      };
      let table_top = ui.cursor().top();
      let out = table::show(ui, palette, covers, &props, &mut state.selected);
      commands.extend(out.commands);
      // A click below the rows (on the page, not on a row) ends the selection.
      let empty = ui.clip_rect().intersect(egui::Rect::from_x_y_ranges(
        ui.max_rect().x_range(),
        ui.cursor().top()..=f32::MAX,
      ));
      if ui.rect_contains_pointer(empty) && ui.input(|input| input.pointer.primary_clicked()) {
        select::with(ui.ctx(), |selection| selection.clear());
      }
      // An own playlist takes tracks dropped anywhere on its table (appended).
      if view.kind == Kind::Playlist && view.editable {
        let area =
          egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), table_top..=ui.cursor().top())
            .intersect(ui.clip_rect());
        let inside = ui.rect_contains_pointer(area);
        let released = ui.input(|input| input.pointer.any_released());
        if let Some(tracks) = dnd::payload(ui.ctx()).filter(|_| inside && released) {
          commands.extend(drop_commands(
            view,
            &tracks,
            table_gap(&props, out.drop_gap),
          ));
        }
      }
      picks.extend(out.open.into_iter().map(Pick::Open));
      if out.reset_sort {
        state.sort = Sort::default();
      }
      if let Some(column) = out.sort {
        state.sort = state.sort.clicked(column);
      }
      add_to = out.add_to;
      let reordered = !state.sort.is_original() || !state.filter.trim().is_empty();
      let play_at = out.play.or_else(|| {
        enter
          .then(|| {
            state
              .selected
              .and_then(|row| shown.iter().position(|&index| index == row))
          })
          .flatten()
      });
      if let Some(at) = play_at {
        let start = table::play(view, all, at, reordered, state.sort);
        let rest = table::rest(view, state.sort, &state.filter, &start);
        commands.extend(start.into_iter().chain(rest));
      }
      if artist
        && !filtering
        && super::artist::can_expand(all.len())
        && super::artist::see_more(ui, palette, state.popular_more)
      {
        state.popular_more = !state.popular_more;
      }
      let live = matches!(content, Content::Live(_));
      if live {
        commands.extend(next_page(
          view,
          out.built_to,
          shown.len(),
          &mut state.asked_at,
        ));
      }
    }
    if view.kind == Kind::Artist {
      super::artist::sections(ui, palette, covers, view, &mut state.shelves_open, picks);
      super::artist::about(ui, palette, view, &mut state.about_open);
    }
    if view.kind == Kind::Album {
      album_footer(
        ui,
        palette,
        snapshot,
        view,
        &mut state.footer_asked,
        commands,
      );
    }
    if let Some((index, anchor)) = add_to {
      state.open_picker(view, index, anchor);
    }
    popups(ui, palette, snapshot, view, state, commands);
    rename_dialog(ui.ctx(), palette, view, state, commands);
  });
  commands.extend(state.remember_sort(page));
}

/// The small footer under an album's tracks: release date, label and copyright lines. Spotify
/// gives them with a track's details, so the page asks for the first track's once and shows the
/// lines when they arrive.
fn album_footer(
  ui: &mut Ui,
  palette: &Palette,
  snapshot: &Snapshot,
  view: &CollectionView,
  asked: &mut bool,
  commands: &mut Vec<Command>,
) {
  let Some(uri) = view
    .tracks
    .iter()
    .filter_map(|track| track.uri.as_deref())
    .find(|uri| uri.starts_with("spotify:track:"))
  else {
    return;
  };
  let Some(details) = snapshot.info.details_of(uri) else {
    if !std::mem::replace(asked, true) {
      commands.push(Command::Call(crate::egui_ui::link::Call::TrackDetails {
        uri: uri.to_owned(),
      }));
    }
    return;
  };
  let lines = super::track_info::album_footer(details);
  if lines.is_empty() {
    return;
  }
  ui.add_space(18.0);
  for (n, line) in lines.iter().enumerate() {
    ui.add(
      egui::Label::new(
        RichText::new(line)
          .font(style::regular(if n == 0 { 12.5 } else { 11.5 }))
          .color(if n == 0 {
            palette.text_2
          } else {
            palette.text_3
          }),
      )
      .wrap(),
    );
  }
  ui.add_space(12.0);
}

/// Under this page width (a window of about 480 less the page's gutters) the hero stacks its
/// picture above the title, for every kind of page.
const STACK_BELOW: f32 = 440.0;

fn hero_stacked(width: f32) -> bool {
  width < STACK_BELOW
}

/// `.hero`: the cover and, bottom aligned beside it, the kind, the title and the line, on a
/// wash of the page's highlight that fades out at the top and the bottom.
fn hero_ui(ui: &mut Ui, palette: &Palette, covers: &Covers, hero: &Hero) {
  let narrow = ui.available_width() < NARROW;
  let side = if narrow { 150.0 } else { 200.0 };
  // The wash is painted first (a placeholder shape that is filled in once the height is known).
  let wash = ui.painter().add(egui::Shape::Noop);
  let top = ui.cursor().top() - 6.0;
  // `.hero{padding:34px 24px 22px; margin:-6px -20px 0}` in a page with a 6 point top inset.
  ui.add_space(14.0);
  let picture = |ui: &mut Ui| {
    let rect = cover(
      ui,
      palette,
      covers,
      hero.image_url.as_deref(),
      Size::Large,
      side,
      if hero.round { side / 2.0 } else { 18.0 },
      true,
    );
    // A glyph hero (a folder) whose picture cannot be shown has none: nothing to open.
    let drawn = hero
      .image_url
      .as_deref()
      .filter(|url| hero.glyph.is_none() || covers.get(url, Size::Large).is_some());
    image_menu(ui, palette, rect, drawn, &hero.title);
    if let (None, Some(glyph)) = (drawn, hero.glyph) {
      glyph.paint(
        ui.painter(),
        Rect::from_center_size(rect.center(), vec2(side * 0.444, side * 0.444)),
        palette.highlight,
      );
    }
  };
  if hero_stacked(ui.available_width()) {
    // Too narrow for a title beside the picture: the picture on top, the title below it at the
    // full width.
    ui.vertical(|ui| {
      ui.spacing_mut().item_spacing.y = 16.0;
      ui.horizontal(|ui| {
        ui.add_space(4.0);
        picture(ui);
      });
      let width = ui.available_width().max(60.0);
      hero_text(ui, palette, hero, 0.0, true, width);
    });
  } else {
    ui.horizontal_top(|ui| {
      ui.spacing_mut().item_spacing.x = 26.0;
      ui.add_space(4.0);
      picture(ui);
      let width = ui.available_width().max(60.0);
      hero_text(ui, palette, hero, side, narrow, width);
    });
  }
  ui.add_space(22.0);
  // The wash: transparent, the highlight at 13% from 55% of the way down, transparent again.
  let area = ui.clip_rect();
  let rect = Rect::from_min_max(
    pos2(area.left(), top),
    pos2(area.right(), ui.cursor().top()),
  );
  let mid = palette.highlight.gamma_multiply(0.13);
  let mut mesh = egui::Mesh::default();
  let stops = [
    (0.0, Color32::TRANSPARENT),
    (0.55, mid),
    (1.0, Color32::TRANSPARENT),
  ];
  for (at, colour) in stops {
    let y = rect.top() + rect.height() * at;
    mesh.colored_vertex(pos2(rect.left(), y), colour);
    mesh.colored_vertex(pos2(rect.right(), y), colour);
  }
  for row in 0..2u32 {
    let i = row * 2;
    mesh.add_triangle(i, i + 1, i + 2);
    mesh.add_triangle(i + 1, i + 3, i + 2);
  }
  ui.painter().set(wash, egui::Shape::mesh(mesh));
}

/// The description laid out muted in at most [`DESCRIPTION_LINES`] lines, ending in an ellipsis
/// when it is longer; `None` for no description.
fn describe(
  ui: &Ui,
  text: &str,
  font: &egui::FontId,
  width: f32,
) -> Option<std::sync::Arc<egui::Galley>> {
  if text.trim().is_empty() {
    return None;
  }
  // PLACEHOLDER: the colour is the one the caller paints with (muted), not baked in white.
  let mut job = egui::text::LayoutJob::simple(
    text.trim().to_owned(),
    font.clone(),
    Color32::PLACEHOLDER,
    width,
  );
  job.wrap.max_rows = DESCRIPTION_LINES;
  job.wrap.break_anywhere = false;
  Some(ui.painter().layout_job(job))
}

/// The kind, the title and the line, laid out top down but pushed down so that their bottom is the cover's.
fn hero_text(ui: &mut Ui, palette: &Palette, hero: &Hero, side: f32, narrow: bool, width: f32) {
  let kind_font = style::regular(12.6);
  let title_font = style::serif(if narrow { 44.8 } else { 61.6 });
  let line_font = style::regular(14.0);
  let height = |text: &str, font: &egui::FontId| {
    ui.painter()
      .layout(text.to_owned(), font.clone(), Color32::WHITE, width)
      .size()
      .y
  };
  // `h1{line-height:.95; margin:6px 0 10px}`: the box is 0.95 of the font size per line.
  let title_h = height(&glyphs::readable(&hero.title), &title_font);
  let lines = (title_h / title_font.size).round().max(1.0);
  let title_box = lines * title_font.size * 0.95;
  let description_font = style::regular(13.0);
  let description = describe(ui, &hero.description, &description_font, width);
  let description_h = description
    .as_ref()
    .map_or(0.0, |galley| galley.size().y + 8.0);
  let used = height(hero.kind, &kind_font)
    + 6.0
    + title_box
    + 10.0
    + description_h
    + height(&hero.line, &line_font);
  ui.vertical(|ui| {
    ui.set_width(width);
    ui.spacing_mut().item_spacing.y = 0.0;
    ui.add_space((side - used - 2.0).max(0.0));
    ui.label(
      RichText::new(hero.kind)
        .font(kind_font)
        .color(palette.text_2),
    );
    ui.add_space(6.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, title_box), Sense::hover());
    let galley = ui.painter().layout(
      glyphs::readable(&hero.title).into_owned(),
      title_font,
      palette.text,
      width,
    );
    // The line box is shorter than the glyphs: centre the text in it.
    let dy = (title_box - galley.size().y) / 2.0;
    // The title of an own playlist is a button: a click on the words asks to rename it.
    if ui.data(|data| data.get_temp::<bool>(Id::unique("hero-renamable"))) == Some(true) {
      let own = Rect::from_min_size(rect.left_top() + vec2(0.0, dy), galley.size());
      let response = ui
        .interact(own, Id::unique("hero-title"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Rename");
      if response.clicked() {
        ui.data_mut(|data| data.insert_temp(Id::unique("hero-rename-clicked"), true));
      }
    }
    ui.painter()
      .galley(rect.left_top() + vec2(0.0, dy), galley, palette.text);
    ui.add_space(10.0);
    if let Some(galley) = description {
      let (rect, response) = ui.allocate_exact_size(galley.size(), Sense::hover());
      ui.painter().galley(rect.left_top(), galley, palette.text_2);
      // The text is cut at a few lines; hovering shows all of it.
      response.on_hover_text(&hero.description);
      ui.add_space(8.0);
    }
    ui.label(
      RichText::new(&hero.line)
        .font(line_font)
        .color(palette.text_2),
    );
  });
}

/// A pill button of the hero's action row: 40 high, 20 of padding, an icon and a word.
fn pill(
  ui: &mut Ui,
  palette: &Palette,
  icon: Option<Icon>,
  label: &str,
  look: Look,
) -> egui::Response {
  let colour = if look == Look::Primary {
    palette.on_accent
  } else {
    palette.text
  };
  let galley = ui
    .painter()
    .layout_no_wrap(label.to_owned(), style::semibold(14.0), colour);
  let icon_room = if icon.is_some() { 18.0 + 8.0 } else { 0.0 };
  let width = 20.0 + icon_room + galley.size().x + 20.0;
  let (rect, _) = ui.allocate_exact_size(vec2(width, 40.0), Sense::hover());
  let id = Id::unique(("collection-pill", label));
  let response = ui.interact(rect, id, Sense::click());
  let hover = ui
    .ctx()
    .animate_bool_with_time(id.with("hover"), response.hovered(), 0.12);
  match look {
    Look::Primary => {
      let fill = mix(palette.accent, Color32::WHITE, 0.1 * hover);
      ui.painter().rect_filled(rect, CornerRadius::same(99), fill);
    }
    Look::Secondary => {
      let fill = mix(palette.raised_hover, Color32::WHITE, 0.07 * hover);
      ui.painter().rect_filled(rect, CornerRadius::same(99), fill);
    }
    Look::Outline => {
      let fill = mix(Color32::TRANSPARENT, palette.raised, hover);
      ui.painter().rect(
        rect,
        CornerRadius::same(99),
        fill,
        Stroke::new(1.0, mix(palette.hairline, palette.text_2, hover)),
        egui::StrokeKind::Inside,
      );
    }
  }
  if let Some(icon) = icon {
    icon.paint(
      ui.painter(),
      Rect::from_center_size(
        pos2(rect.left() + 20.0 + 9.0, rect.center().y),
        vec2(18.0, 18.0),
      ),
      colour,
    );
  }
  ui.painter().galley(
    pos2(
      rect.left() + 20.0 + icon_room,
      rect.center().y - galley.size().y / 2.0,
    ),
    galley,
    colour,
  );
  response
}

/// How an action pill looks: the accent call to action, the filled secondary, or an outline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Look {
  Primary,
  Secondary,
  Outline,
}

/// `.acts`: Play, Shuffle, the keep-in-library button, the "more" menu, and the filter at the right.
fn actions(
  ui: &mut Ui,
  palette: &Palette,
  view: &Arc<CollectionView>,
  pinned: Option<bool>,
  state: &mut State,
  commands: &mut Vec<Command>,
) {
  ui.add_space(18.0);
  ui.horizontal_wrapped(|ui| {
    ui.spacing_mut().item_spacing = vec2(10.0, 8.0);
    // Both play the rows in the order the table shows them (`play_shown`, once that is known).
    if pill(ui, palette, Some(Icon::Play), "Play", Look::Primary).clicked() {
      state.play_pressed = Some(false);
    }
    if view.kind != Kind::Podcast
      && pill(ui, palette, Some(Icon::Shuffle), "Shuffle", Look::Secondary).clicked()
    {
      state.play_pressed = Some(true);
    }
    match (view.kind, pinned) {
      (Kind::Playlist, Some(pinned)) => {
        let tone = if pinned { Tone::On } else { Tone::Plain };
        let button = IconButton::new(Icon::Pin, 34.0, 20.0, tone)
          .show(ui, palette, Id::unique("collection-pin"))
          .on_hover_text(if pinned {
            "Unpin"
          } else {
            "Pin to Home and Library"
          });
        if button.clicked() {
          commands.push(Command::act(Action::SetPlaylistPinned {
            uri: view.key.clone(),
            pinned: !pinned,
          }));
        }
      }
      (Kind::Artist, _) => {
        // Text only: an outline to follow, the filled secondary once followed.
        let (label, look) = if view.saved {
          ("Following", Look::Secondary)
        } else {
          ("Follow", Look::Outline)
        };
        if pill(ui, palette, None, label, look)
          .on_hover_text(if view.saved {
            "Following · click to unfollow"
          } else {
            "Follow"
          })
          .clicked()
        {
          commands.extend(save_command(view));
        }
      }
      (Kind::Album | Kind::Podcast, _) => {
        let tone = if view.saved { Tone::Liked } else { Tone::Plain };
        let (icon, tip) = match (view.kind, view.saved) {
          (_, true) => (Icon::HeartFilled, "In your library · click to remove"),
          (_, false) => (Icon::Heart, "Save to your library"),
        };
        let button = IconButton::new(icon, 34.0, 20.0, tone)
          .show(ui, palette, Id::unique("collection-save"))
          .on_hover_text(tip);
        if button.clicked() {
          commands.extend(save_command(view));
        }
      }
      _ => {}
    }
    let more = IconButton::new(Icon::More, 34.0, 20.0, Tone::Plain)
      .show(ui, palette, Id::unique("collection-more"))
      .on_hover_text("More options");
    if more.clicked() {
      if state.swallow {
        state.swallow = false;
      } else if matches!(state.popup, Some(Popup::More(_))) {
        state.popup = None;
      } else {
        state.popup = Some(Popup::More(more.rect));
      }
    }
    // `.acts .field{margin-left:auto}`: the filter goes to the right edge when it fits.
    let fits = ui.available_size_before_wrap().x >= FILTER_WIDTH;
    // How many rows are selected (and that a long list holds only the pages loaded so far).
    let count = select::with(ui.ctx(), |selection| {
      selection.count(Id::unique(("collection-table", &view.key)))
    });
    if let Some(text) = selection_text(count, view) {
      ui.label(
        RichText::new(text)
          .font(style::regular(12.5))
          .color(palette.text_2),
      );
    }
    let field = |ui: &mut Ui, state: &mut State| {
      super::library::filter_field(
        ui,
        palette,
        &mut state.filter,
        match view.kind {
          Kind::Playlist => "Filter in playlist",
          Kind::Album => "Filter in album",
          Kind::Podcast => "Filter episodes",
          _ => "Filter songs",
        },
        FILTER_ID,
        Some("Ctrl+F"),
      );
    };
    if !has_filter(view.kind) {
      // An artist's Popular is five rows: nothing to filter.
    } else if fits {
      ui.with_layout(Layout::right_to_left(Align::Center), |ui| field(ui, state));
    } else {
      field(ui, state);
    }
  });
  ui.add_space(14.0);
}

/// "5 selected"; for a long list that has not loaded every page, how many are loaded (Ctrl+A
/// selects those).
fn selection_text(count: usize, view: &CollectionView) -> Option<String> {
  if count == 0 {
    return None;
  }
  if view.has_more && count >= view.len() {
    return Some(format!(
      "{count} selected · {} of {} loaded",
      view.len(),
      view.total
    ));
  }
  Some(format!("{count} selected"))
}

pub(super) const FILTER_ID: &str = "collection-filter";

/// Whether the page has a filter field (and so a Ctrl+F): not an artist's short Popular list.
pub(super) fn has_filter(kind: Kind) -> bool {
  kind != Kind::Artist
}
/// The room the filter pill needs to sit at the right edge of the action row.
const FILTER_WIDTH: f32 = 262.0;

/// The gap a drop lands at: the table's line, or `None` when the table is sorted or filtered
/// (rows then have no place of their own).
fn table_gap(props: &table::Props, gap: Option<usize>) -> Option<usize> {
  gap.filter(|_| props.reorder)
}

/// What dropping `tracks` on the table of the own playlist `view` does. In the playlist's own
/// order a drag out of the same table moves its rows to the line, and tracks from elsewhere go in
/// at the line, which `edit::gap_place` turns into a place of Spotify's list (those it already
/// holds are not added silently: a notice offers "Add anyway").
/// Sorted or filtered, the rows have no place of their own: a hint says so and nothing is sent.
pub fn drop_commands(
  view: &CollectionView,
  tracks: &dnd::Tracks,
  gap: Option<usize>,
) -> Vec<Command> {
  let Some(gap) = gap else {
    return vec![Command::Notice(Box::new(Notice::plain(
      "Clear the sort and the filter to place tracks in this playlist",
    )))];
  };
  if table::is_own_drag(view, tracks) {
    let rows = tracks
      .from
      .as_ref()
      .map(|from| from.rows.clone())
      .unwrap_or_default();
    return table::move_calls(view, &rows, gap)
      .into_iter()
      .map(Command::Call)
      .collect();
  }
  // What the playlist holds, by what a playlist takes (a local row counts by its entry).
  let held: std::collections::HashSet<String> = (0..view.tracks.len())
    .filter_map(|row| view.playlist_uri(row))
    .collect();
  let (already, new): (Vec<String>, Vec<String>) = tracks
    .uris
    .iter()
    .cloned()
    .partition(|uri| held.contains(uri.as_str()));
  // The last line of a whole list is Spotify's end, which hidden items may put further down.
  let end = gap >= view.tracks.len() && !view.has_more;
  let position = (!end).then(|| edit::gap_place(view, gap));
  let add = |uris: Vec<String>| {
    Command::Call(Call::AddTracksAt {
      playlist: view.key.clone(),
      uris,
      position,
    })
  };
  let mut out = Vec::new();
  if !new.is_empty() {
    out.push(add(new));
  }
  if !already.is_empty() {
    let text = if out.is_empty() {
      format!("Already in {}", view.title)
    } else {
      format!("{} already there", already.len())
    };
    out.push(Command::Notice(Box::new(Notice {
      text,
      action: Some(("Add anyway".to_owned(), vec![add(already)])),
    })));
  }
  out
}

/// Whether the playlist is one of the library's (a playlist opened from a search or a link may
/// not be, and has nothing to rename or leave).
fn in_library(snapshot: &Snapshot, uri: &str) -> bool {
  snapshot
    .library
    .playlist_cards()
    .iter()
    .any(|card| card.uri == uri)
}

/// The "Rename playlist" dialog, when open: a confirmed name renames the playlist (the title
/// follows at once, the engine settles it).
fn rename_dialog(
  ctx: &egui::Context,
  palette: &Palette,
  view: &CollectionView,
  state: &mut State,
  commands: &mut Vec<Command>,
) {
  let Some(dialog) = state.renaming.as_mut() else {
    return;
  };
  match dialog.show(ctx, palette) {
    Answer::Open => {}
    Answer::Cancel => state.renaming = None,
    Answer::Confirm(name) => {
      state.renaming = None;
      if name != view.title {
        commands.push(Command::Call(Call::RenamePlaylist {
          playlist: view.key.clone(),
          name,
        }));
      }
    }
  }
}

/// Only the user's own playlist: Spotify refuses a new name for one the user may only add to
/// (`LibraryView::editable` holds those too).
fn can_rename(snapshot: &Snapshot, playlist: &str) -> bool {
  snapshot.library.owned.iter().any(|uri| uri == playlist)
}

/// The "Switch context" line of this page's "..." menu, with the card menu's wording, condition
/// and command: its start is what the page's Play button sends now (the shown order of a sorted
/// or filtered list). `None` where the page is no target or is what plays.
fn switch_line(
  snapshot: &Snapshot,
  view: &CollectionView,
  state: &State,
) -> Option<(&'static str, Command)> {
  let (uri, name, kind) = match view.kind {
    Kind::Playlist | Kind::Album if !view.from_search => {
      let uri = view.context_uri()?;
      let cards = snapshot.library.playlist_cards();
      let known = cards.iter().find(|card| card.uri == uri);
      let name = known.map_or(&view.title, |card| &card.name).clone();
      let kind = if view.kind == Kind::Album {
        CardKind::Album
      } else {
        CardKind::Playlist
      };
      (uri, name, kind)
    }
    Kind::Liked if !view.from_search => (
      LIKED_TARGET.to_owned(),
      "Liked Songs".to_owned(),
      CardKind::Playlist,
    ),
    Kind::Local if view.key == crate::egui_ui::model::LOCAL_KEY => (
      LOCAL_TARGET.to_owned(),
      "Local files".to_owned(),
      CardKind::Playlist,
    ),
    _ => return None,
  };
  if !card_menu::switch_offered(card_menu::playing_identity(snapshot).as_deref(), &uri) {
    return None;
  }
  let shown = &state.shown.rows;
  let filtered = !state.filter.trim().is_empty();
  let mut play = play_shown(view, shown, state.sort, filtered, false);
  play.extend(table::rest(view, state.sort, &state.filter, &play));
  let start = switch_start(play)?;
  let label = card_menu::switch_label(&uri, kind);
  let preview = card_menu::switch_preview(view, shown.iter().copied());
  Some((label, card_menu::switch_command(uri, name, start, preview)))
}

/// What a Play button's commands start, to be run later.
fn switch_start(commands: Vec<Command>) -> Option<SwitchStart> {
  let mut start = None;
  for command in commands {
    match command {
      Command::Act(action) => match *action {
        Action::PlayContext { .. } => start = Some(SwitchStart::Context),
        Action::PlayUris { uris, offset } => start = Some(SwitchStart::Uris(uris, offset)),
        _ => {}
      },
      Command::Call(Call::PlayMixed(play)) => start = Some(SwitchStart::Mixed(play)),
      Command::Call(Call::PlaySorted(list)) => {
        start = Some(SwitchStart::Sorted(Box::new(list), None));
      }
      Command::Call(Call::SortedRest(rest)) => {
        if let Some(SwitchStart::Sorted(_, held)) = start.as_mut() {
          *held = Some(rest);
        }
      }
      _ => {}
    }
  }
  start
}

/// The open popup, drawn above the page: the "more" menu or the playlist picker.
fn popups(
  ui: &mut Ui,
  palette: &Palette,
  snapshot: &Snapshot,
  view: &CollectionView,
  state: &mut State,
  commands: &mut Vec<Command>,
) {
  let Some(open) = state.popup else { return };
  let ctx = ui.ctx().clone();
  let (anchor, width) = match open {
    Popup::More(anchor) => (anchor, menu::MENU_WIDTH),
    Popup::Add(_, anchor) => (anchor, 280.0),
  };
  let frame = Frame::new()
    .fill(palette.popup)
    .stroke(Stroke::new(1.0, palette.hairline))
    .corner_radius(10.0)
    .inner_margin(Margin::same(6))
    .shadow(Shadow {
      offset: [0, 20],
      blur: 40,
      spread: 0,
      color: Color32::from_black_alpha(190),
    });
  let mut close = false;
  // The row picker hangs from the button's right end (its buttons sit at the page's right edge),
  // above the button when the room below is short; the "more" menu hangs from its left.
  let room = ctx.content_rect().bottom() - anchor.bottom();
  let above = room < 340.0 && matches!(open, Popup::Add(..));
  let (pivot, at) = match (open, above) {
    (Popup::More(_), _) => (
      egui::Align2::LEFT_TOP,
      anchor.left_bottom() + vec2(0.0, 6.0),
    ),
    (_, false) => (
      egui::Align2::RIGHT_TOP,
      anchor.right_bottom() + vec2(0.0, 6.0),
    ),
    (_, true) => (
      egui::Align2::RIGHT_BOTTOM,
      anchor.right_top() - vec2(0.0, 6.0),
    ),
  };
  let area = Area::new(Id::unique("collection-popup"))
    .order(Order::Foreground)
    .pivot(pivot)
    .fixed_pos(at)
    .constrain(true)
    .show(&ctx, |ui| {
      frame.show(ui, |ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing.y = 2.0;
        match open {
          Popup::More(_) => {
            // The context menu's own rows: the same icons, fill and spacing.
            ui.spacing_mut().item_spacing.y = 0.0;
            let more_row = |ui: &mut Ui, icon: Icon, label: &str| {
              menu::menu_row(
                ui,
                palette,
                Id::unique(("collection-menu", label)),
                Some((icon, palette.text_2)),
                label,
                false,
              )
              .clicked()
            };
            if let Some((label, command)) = switch_line(snapshot, view, state) {
              if more_row(ui, Icon::Next, label) {
                commands.push(command);
                close = true;
              }
            }
            if more_row(ui, Icon::AddToQueue, "Add all to queue") {
              commands.extend(queue_all(view));
              close = true;
            }
            if view.kind != Kind::Podcast && more_row(ui, Icon::Next, "Play next") {
              commands.extend(play_next_all(view));
              close = true;
            }
            // A playlist opened from a link or a search can be followed from its page.
            if view.kind == Kind::Playlist
              && !in_library(snapshot, &view.key)
              && more_row(ui, Icon::Heart, "Follow")
            {
              let id = view.key.rsplit(':').next().unwrap_or(&view.key).to_owned();
              commands.push(Command::act(Action::FollowPlaylist(id)));
              close = true;
            }
            // Rename, Edit description and Delete (Remove from library for a playlist that is
            // not the user's own), for a playlist of the library; the dialogs are the shell's.
            if view.kind == Kind::Playlist && in_library(snapshot, &view.key) {
              let playlist = super::playlist_manage::Playlist {
                uri: view.key.clone(),
                name: view.title.clone(),
                owned: snapshot.library.owned.contains(&view.key),
              };
              let ctx = ui.ctx().clone();
              close |= super::playlist_manage::page_items(&ctx, &playlist, |item| {
                more_row(ui, item.icon(), item.label())
              });
            }
            if view.kind == Kind::Local {
              // A folder on this computer has no link to copy; it can be read again instead.
              if more_row(ui, Icon::Repeat, "Rescan music folder") {
                commands.push(Command::Load(crate::egui_ui::link::Load::LocalFiles));
                close = true;
              }
            } else if more_row(ui, Icon::Copy, "Copy link") {
              ui.ctx().copy_text(link_of(view));
              close = true;
            }
          }
          Popup::Add(..) => {
            if let Some(chosen) = picker(
              ui,
              palette,
              snapshot,
              view,
              state.picker_song.as_deref(),
              (&mut state.picker_filter, &mut state.picker_added),
            ) {
              commands.extend(chosen.commands);
              close = !chosen.keep_open;
            }
          }
        }
      })
    });
  let rect = area.response.rect;
  let (pressed, at, escape) = ctx.input(|input| {
    (
      input.pointer.any_pressed(),
      input.pointer.interact_pos(),
      input.key_pressed(Key::Escape),
    )
  });
  // A click opens a popup on its release, so the press of an opening click is long past.
  if escape || (pressed && at.is_some_and(|p| !rect.contains(p))) {
    close = true;
    state.swallow = at.is_some_and(|p| anchor.contains(p));
  }
  if close {
    state.popup = None;
  }
}

/// The open picker, if any, for a table whose rows are `view` (see [`State::open_picker`]).
pub(super) fn show_picker(
  ui: &mut Ui,
  palette: &Palette,
  snapshot: &Snapshot,
  view: &CollectionView,
  state: &mut State,
  commands: &mut Vec<Command>,
) {
  popups(ui, palette, snapshot, view, state, commands);
}

/// The link Spotify shows for the page.
pub fn link_of(view: &CollectionView) -> String {
  let kind = match view.kind {
    Kind::Playlist => "playlist",
    Kind::Album => "album",
    Kind::Artist => "artist",
    Kind::Podcast => "show",
    Kind::Liked => return "https://open.spotify.com/collection/tracks".to_owned(),
    // A folder on this computer has no address; the page offers no link.
    Kind::Local => return String::new(),
  };
  let id = view.key.rsplit(':').next().unwrap_or(&view.key);
  format!("https://open.spotify.com/{kind}/{id}")
}

/// What a click in the picker sends, and whether Ctrl keeps the picker open for the next one.
struct Chosen {
  commands: Vec<Command>,
  keep_open: bool,
}

/// The playlists a track may go to, filtered by what is typed, with the menu's check marks and
/// click rules (`menu::playlist_row`); returns what the picked one sends.
fn picker(
  ui: &mut Ui,
  palette: &Palette,
  snapshot: &Snapshot,
  view: &CollectionView,
  song: Option<&str>,
  (filter, added): (&mut String, &mut Vec<String>),
) -> Option<Chosen> {
  let library = &snapshot.library;
  let terms = filter.trim().to_lowercase();
  let choices: Vec<&Card> = library
    .playlist_cards()
    .into_iter()
    .filter(|card| library.editable.contains(&card.uri) && card.uri != view.key)
    .filter(|card| terms.is_empty() || card.name.to_lowercase().contains(&terms))
    .collect();
  ui.label(
    RichText::new("Add to playlist")
      .font(style::medium(11.9))
      .color(palette.text_2),
  );
  ui.add_space(4.0);
  prefs::field(
    ui,
    palette,
    filter,
    "Find a playlist",
    false,
    true,
    ui.available_width(),
  );
  ui.add_space(4.0);
  if choices.is_empty() {
    ui.label(
      RichText::new(if terms.is_empty() {
        "You have no playlist to add to."
      } else {
        "No playlist matches."
      })
      .font(style::regular(12.0))
      .color(palette.text_2),
    );
    return None;
  }
  let tracks: Vec<String> = song.iter().map(|uri| (*uri).to_owned()).collect();
  let record = crate::egui_ui::cache::membership_of(ui.ctx());
  let listed: Vec<String> = choices.iter().map(|card| card.uri.clone()).collect();
  let mut picked = None;
  egui::ScrollArea::vertical()
    .max_height(260.0)
    .auto_shrink([true, true])
    .show(ui, |ui| {
      ui.spacing_mut().item_spacing.y = 0.0;
      for card in choices {
        if let Some(act) = menu::playlist_row(
          ui,
          palette,
          Id::unique(("collection-menu", &card.uri)),
          (&card.uri, &card.name),
          &card.name,
          (&tracks, added),
          record.as_deref(),
        ) {
          picked = Some(act);
        }
      }
    });
  if let Some(record) = &record {
    record.want(listed);
  }
  let act = picked?;
  let keep_open = menu::keeps_open(&act, ui.input(|input| input.modifiers.command));
  if keep_open {
    if let menu::Act::AddTo(playlist) = &act {
      menu::note_added(added, playlist);
    }
  }
  let subject = menu::Subject {
    playlist_uri: song.map(str::to_owned),
    ..menu::Subject::default()
  };
  let place = menu::Place::Playlist {
    uri: view.key.clone(),
    editable: view.editable,
    position: None,
  };
  Some(Chosen {
    commands: menu::run(&act, &subject, &place).commands,
    keep_open,
  })
}

#[cfg(test)]
mod description_tests {
  use super::*;

  #[test]
  fn a_long_description_is_cut_at_three_lines() {
    let ctx = egui::Context::default();
    style::install(&ctx);
    let long = "A mix of the songs you keep coming back to, from the quiet ones to the loud ones, with a few you forgot. ".repeat(6);
    let mut rows = (0, 0);
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
      let font = style::regular(13.0);
      let one_line = describe(ui, "Short", &font, 300.0).unwrap();
      let cut = describe(ui, &long, &font, 300.0).unwrap();
      rows = (one_line.rows.len(), cut.rows.len());
      assert!(describe(ui, "   ", &font, 300.0).is_none());
    });
    output.textures_delta.clear();
    assert_eq!(rows, (1, DESCRIPTION_LINES));
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  fn own_playlist() -> CollectionView {
    let tracks = (1..=4)
      .map(|n| demo::track(&format!("t{n}"), "x", n))
      .collect();
    CollectionView {
      kind: Kind::Playlist,
      key: "spotify:playlist:mine".into(),
      title: "Mine".into(),
      editable: true,
      tracks,
      ..CollectionView::default()
    }
  }

  #[test]
  fn only_an_own_playlist_can_be_renamed_not_one_the_user_may_only_add_to() {
    let mut snapshot = Snapshot::default();
    let library = Arc::make_mut(&mut snapshot.library);
    library.editable = vec!["own".into(), "shared".into()];
    library.owned = vec!["own".into()];
    assert!(can_rename(&snapshot, "own"));
    assert!(!can_rename(&snapshot, "shared"));
  }

  #[test]
  fn a_change_of_the_list_moves_the_selection_the_cursor_and_the_picker_with_their_songs() {
    let old = Arc::new(own_playlist());
    let mut moved = (*old).clone();
    edit::move_block(&mut moved.tracks, 0, 1, 3);
    let new = Arc::new(moved);
    let ctx = egui::Context::default();
    let id = Id::unique("t");
    let mut state = State::default();
    state.shown.view = Some(Arc::clone(&old));
    state.selected = Some(0);
    state.open_picker(&old, 0, Rect::NOTHING);
    let song = old.playlist_uri(0);
    select::with(&ctx, |selection| {
      let key = |row| old.playlist_uri(row).unwrap();
      selection.apply(id, select::Mode::Replace, &[0, 1, 2], 0, key);
    });
    state.follow(&ctx, &new, id);
    let rows = |ctx: &egui::Context| select::with(ctx, |s| s.ordered(id, &[0, 1, 2]));
    assert_eq!(rows(&ctx), [2]);
    assert_eq!(state.selected, Some(2));
    assert_eq!(state.picker_row(), Some(2));
    assert_eq!(state.picker_song, song);
    // The song leaves the list: nothing is selected, the picker still adds it.
    let mut without = (*new).clone();
    without.tracks.truncate(2);
    without.positions = Some(vec![0, 1]);
    state.shown.view = Some(Arc::clone(&new));
    state.follow(&ctx, &Arc::new(without), id);
    assert!(rows(&ctx).is_empty());
    assert_eq!(state.selected, None);
    assert_eq!(state.picker_song, song);
  }

  #[test]
  fn a_drop_among_hidden_items_names_spotifys_place_and_the_last_line_its_end() {
    let mut view = own_playlist();
    view.tracks.truncate(3);
    view.positions = Some(vec![0, 2, 3]);
    let other = dnd::Tracks::one("spotify:track:elsewhere", "Else", None);
    let place = |view: &CollectionView, gap| match drop_commands(view, &other, Some(gap)).as_slice()
    {
      [Command::Call(Call::AddTracksAt { position, .. })] => *position,
      other => panic!("{other:?}"),
    };
    assert_eq!(place(&view, 1), Some(2));
    assert_eq!(place(&view, 3), None);
    view.has_more = true;
    assert_eq!(place(&view, 3), Some(4), "more rows follow this one");
  }

  fn dragged(view: &CollectionView, rows: &[usize], own: bool) -> dnd::Tracks {
    let uris = rows
      .iter()
      .map(|&row| view.tracks[row].uri.clone().unwrap())
      .collect();
    dnd::Tracks {
      uris,
      label: "x".into(),
      image_url: None,
      from: own.then(|| dnd::Origin {
        list: table::PLAYLIST_LIST,
        rows: rows.to_vec(),
      }),
    }
  }

  #[test]
  fn dropping_rows_of_the_playlist_on_itself_moves_them() {
    let view = own_playlist();
    let commands = drop_commands(&view, &dragged(&view, &[0], true), Some(3));
    assert!(matches!(
      commands.as_slice(),
      [Command::Call(Call::MovePlaylistItems {
        from: 0,
        count: 1,
        insert_before: 3,
        ..
      })]
    ));
  }

  #[test]
  fn dropping_other_tracks_inserts_them_at_the_line_and_never_appends() {
    let view = own_playlist();
    let other = dnd::Tracks::one("spotify:track:elsewhere", "Else", None);
    let commands = drop_commands(&view, &other, Some(2));
    assert_eq!(
      commands,
      vec![Command::Call(Call::AddTracksAt {
        playlist: view.key.clone(),
        uris: vec!["spotify:track:elsewhere".into()],
        position: Some(2),
      })]
    );
  }

  #[test]
  fn a_track_the_playlist_already_holds_is_not_added_silently() {
    let view = own_playlist();
    let held = view.tracks[1].uri.clone().unwrap();
    // From the queue (not this table): offered again with "Add anyway".
    let tracks = dnd::Tracks::one(&held, "t2", None);
    let commands = drop_commands(&view, &tracks, Some(0));
    match commands.as_slice() {
      [Command::Notice(notice)] => {
        assert_eq!(notice.text, "Already in Mine");
        let (label, sends) = notice.action.as_ref().expect("an action");
        assert_eq!(label, "Add anyway");
        assert_eq!(sends.len(), 1);
      }
      other => panic!("expected one notice, got {other:?}"),
    }
    // A mixed drop adds the new one and reports the other.
    let mut mixed = dnd::Tracks::one(&held, "t2", None);
    mixed.uris.push("spotify:track:new".into());
    let commands = drop_commands(&view, &mixed, Some(0));
    assert_eq!(commands.len(), 2);
    assert!(matches!(commands[1], Command::Notice(_)));
  }

  #[test]
  fn a_drop_on_a_sorted_or_filtered_table_only_says_why_nothing_happened() {
    let view = own_playlist();
    let commands = drop_commands(&view, &dragged(&view, &[0], true), None);
    assert!(matches!(commands.as_slice(), [Command::Notice(_)]));
  }

  use crate::egui_ui::cache::PageKey;
  use crate::egui_ui::demo;
  use crate::egui_ui::model::{Cached, Collections};
  use crate::egui_ui::nav::Target;

  fn page(kind: &str, id: &str) -> Page {
    let target = Target {
      id: id.into(),
      title: "From the card".into(),
      sub: "12 tracks".into(),
      image_url: Some("https://example.org/c.jpg".into()),
    };
    match kind {
      "album" => Page::Album(target),
      "artist" => Page::Artist(target),
      "podcast" => Page::Podcast(target),
      _ => Page::Playlist(target),
    }
  }

  #[test]
  fn a_sorted_playlist_opens_again_in_its_remembered_sort_and_the_own_order_forgets_it() {
    let mix = page("playlist", "spotify:playlist:mix");
    let other = page("playlist", "spotify:playlist:other");
    let recent = Sort {
      column: table::Column::Added,
      ascending: false,
    };
    let mut state = State::default();
    state.sync(&mix);
    assert_eq!(state.sort, Sort::default());
    assert!(state.remember_sort(&mix).is_none());

    state.sort = recent;
    let saved = state.remember_sort(&mix);
    assert!(
      matches!(&saved, Some(Command::RememberSort(key, sort)) if key == "playlist:spotify:playlist:mix" && *sort == recent)
    );
    // Saved once: the next frame has nothing new to write.
    assert!(state.remember_sort(&mix).is_none());

    // Another playlist opens in its own order; coming back restores the sort.
    state.sync(&other);
    assert_eq!(state.sort, Sort::default());
    state.sync(&mix);
    assert_eq!(state.sort, recent);

    // Back to the playlist's own order: the entry goes.
    state.sort = Sort::default();
    assert!(
      matches!(state.remember_sort(&mix), Some(Command::RememberSort(_, sort)) if sort.is_original())
    );
    state.sync(&other);
    state.sync(&mix);
    assert_eq!(state.sort, Sort::default());
  }

  #[test]
  fn the_remembered_sorts_fed_from_the_settings_decide_how_a_page_opens() {
    let mut state = State::default();
    let descending_title = Sort {
      column: table::Column::Title,
      ascending: false,
    };
    state
      .remembered
      .insert("album:abc".to_owned(), descending_title);
    state.sync(&page("album", "abc"));
    assert_eq!(state.sort, descending_title);
    assert_eq!(sort_key(&Page::LikedSongs).as_deref(), Some("liked"));
  }

  fn view_of(kind: Kind, key: &str, rows: usize) -> CollectionView {
    CollectionView {
      kind,
      key: key.into(),
      title: "Engine title".into(),
      tracks: (0..rows)
        .map(|n| demo::track(&format!("Song {n}"), "Artist", n as u32))
        .collect(),
      total: rows as u32,
      ..CollectionView::default()
    }
  }

  fn snapshot(live: Option<CollectionView>, cached: Option<(CollectionView, bool)>) -> Snapshot {
    let mut snapshot = Snapshot::default();
    if let Some(live) = live {
      let kind = live.kind;
      let mut slots = Collections::default();
      *slots.slot_mut(kind) = Some(Arc::new(live));
      snapshot.collections = Arc::new(slots);
    }
    if let Some((view, stale)) = cached {
      snapshot.cached = Arc::new(Cached::push(&[], view, stale));
    }
    snapshot
  }

  /// The user's complaint: a long own playlist scrolled past its first page; a move is dropped
  /// and the engine reloads it page by page. The page must stay where it is, whatever the
  /// publisher shows meanwhile. `later` lets the hold run out between the frames (the control).
  fn offset_after_a_reload(later: bool) -> (f32, f32) {
    use crate::core::app::{App, TrackTableContext};
    use crate::egui_ui::cache::Pages;
    use crate::egui_ui::link::Shared;
    use crate::egui_ui::publish::Publisher;
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    style::install(&ctx);
    let shared = Shared::new(ctx.clone());
    let pages = Pages::open(
      dir.path().to_path_buf(),
      1 << 20,
      std::time::Duration::from_millis(1),
    );
    let mut publisher = Publisher::new(Arc::clone(&shared), Arc::new(pages));
    let mut app = App::default();
    let rows = |app: &mut App, n: usize, more: bool| {
      *app.all_playlists_mut() = vec![crate::core::test_helpers::playlist_info(
        "a", "Mine", "me", false,
      )];
      let tracks = (0..n)
        .map(|n| demo::track(&format!("Song {n}"), "Artist", n as u32))
        .collect();
      app.set_track_table(tracks, TrackTableContext::MyPlaylists);
      app.playlist_track_table_id = rspotify::model::PlaylistId::from_id("a").ok();
      app.playlist_tracks = Some(crate::core::pagination::Paged {
        items: Vec::new(),
        offset: 0,
        limit: 100,
        total: 0,
        next: more.then(|| "next".to_owned()),
        previous: None,
      });
      app.note_display_changes();
    };
    let open = page("playlist", "spotify:playlist:a");
    let mut state = State::default();
    let mut time = 1.0;
    let ui_id = std::cell::Cell::new(None);
    let seen = std::cell::Cell::new(-1.0f32);
    let mut frame = |events: Vec<egui::Event>| {
      time += 0.1;
      let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 700.0))),
        time: Some(time),
        events,
        ..Default::default()
      };
      let snapshot = shared.snapshot();
      let mut output = ctx.run_ui(input, |ui| {
        ui_id.set(Some(ui.make_persistent_id(egui::IdSalt::new((
          "page-scroll",
          "collection-spotify:playlist:a",
        )))));
        let (mut picks, mut commands) = (Vec::new(), Vec::new());
        show(
          ui,
          &open,
          &snapshot,
          (&mut state, false),
          &Covers::off(),
          &Palette::NEUTRAL,
          &mut picks,
          &mut commands,
        );
        seen.set(
          egui::scroll_area::State::load(ui.ctx(), ui_id.get().unwrap())
            .map_or(-1.0, |state| state.clamped_offset().y),
        );
      });
      output.textures_delta.clear();
    };
    let mut now = std::time::Instant::now();
    rows(&mut app, 300, false);
    publisher.publish(&app, now);
    frame(vec![]);
    frame(vec![egui::Event::PointerMoved(pos2(300.0, 300.0))]);
    for _ in 0..4 {
      frame(vec![egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -3000.0),
        modifiers: egui::Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
      }]);
    }
    for _ in 0..40 {
      frame(vec![]);
    }
    let before = seen.get();
    // The drop: the engine reads the playlist again, 100 rows a page.
    for n in [100, 200] {
      rows(&mut app, n, true);
      publisher.publish(&app, now);
      if later {
        now += crate::egui_ui::publish::RELOAD_HOLD * 2;
        publisher.publish(&app, now);
      }
      for _ in 0..3 {
        frame(vec![]);
      }
    }
    rows(&mut app, 300, false);
    publisher.publish(&app, now);
    for _ in 0..40 {
      frame(vec![]);
    }
    (before, seen.get())
  }

  #[test]
  fn a_playlist_reload_after_a_drop_leaves_the_page_scrolled_where_it_was() {
    let (before, after) = offset_after_a_reload(false);
    assert!(before > 3000.0, "scrolled past the first page: {before}");
    assert!((after - before).abs() < 1.0, "{before} -> {after}");
  }

  #[test]
  fn without_the_hold_the_partial_reload_throws_the_page_up_the_list() {
    // The control: a reload whose hold ran out shows the short list and the offset clamps.
    let (before, after) = offset_after_a_reload(true);
    assert!(after < before - 100.0, "{before} -> {after}");
  }

  #[test]
  fn a_page_shows_the_engines_content_for_its_key_and_otherwise_its_snapshot_then_nothing() {
    let open = page("playlist", "spotify:playlist:a");
    let live = view_of(Kind::Playlist, "spotify:playlist:a", 3);
    let old = view_of(Kind::Playlist, "spotify:playlist:a", 2);
    let both = snapshot(Some(live.clone()), Some((old.clone(), true)));
    assert!(matches!(content_of(&open, &both), Content::Live(v) if v.len() == 3));
    let only_cached = snapshot(None, Some((old.clone(), true)));
    assert!(matches!(content_of(&open, &only_cached), Content::Cached(v) if v.len() == 2));
    // Offline the snapshot is all there will be, so it is not stale.
    let offline = snapshot(None, Some((old, false)));
    assert!(matches!(content_of(&open, &offline), Content::Live(_)));
    assert!(matches!(
      content_of(&open, &Snapshot::default()),
      Content::Empty
    ));
    // The engine's slot holds another playlist: this page has nothing of the engine's.
    let other = snapshot(Some(view_of(Kind::Playlist, "spotify:playlist:b", 9)), None);
    assert!(matches!(content_of(&open, &other), Content::Empty));
  }

  #[test]
  fn an_engine_answer_with_no_rows_yet_does_not_hide_a_snapshot_that_has_them() {
    let open = page("playlist", "spotify:playlist:a");
    let empty = view_of(Kind::Playlist, "spotify:playlist:a", 0);
    let old = view_of(Kind::Playlist, "spotify:playlist:a", 4);
    let snapshot = snapshot(Some(empty), Some((old, true)));
    assert!(matches!(content_of(&open, &snapshot), Content::Cached(v) if v.len() == 4));
  }

  #[test]
  fn each_page_kind_looks_in_its_own_slot_and_the_liked_songs_have_a_fixed_key() {
    let album = page("album", "alb");
    let snapshot = snapshot(Some(view_of(Kind::Album, "alb", 2)), None);
    assert!(matches!(content_of(&album, &snapshot), Content::Live(_)));
    // The same id as a playlist is another page.
    assert!(matches!(
      content_of(&page("playlist", "alb"), &snapshot),
      Content::Empty
    ));
    assert_eq!(
      key_of(&Page::LikedSongs),
      Some((Kind::Liked, "liked".to_owned()))
    );
    assert_eq!(key_of(&Page::Home), None);
  }

  #[test]
  fn opening_a_page_reads_its_snapshot_under_the_key_the_engines_view_is_saved_under() {
    assert_eq!(
      restore_command(&page("podcast", "show1")),
      Some(Command::Restore(PageKey::Podcast("show1".into())))
    );
    assert_eq!(
      restore_command(&Page::LikedSongs),
      Some(Command::Restore(PageKey::Liked))
    );
    assert_eq!(restore_command(&Page::Library), None);
  }

  #[test]
  fn the_hero_uses_the_engines_title_when_it_has_one_and_the_cards_until_then() {
    let open = page("album", "alb");
    let snap = Snapshot::default();
    let before = hero(&open, &Content::Empty, &snap);
    assert_eq!(
      (before.title.as_str(), before.line.as_str()),
      ("From the card", "12 tracks")
    );
    assert_eq!(
      before.image_url.as_deref(),
      Some("https://example.org/c.jpg")
    );
    let mut full = view_of(Kind::Album, "alb", 2);
    full.owner = "Oku".into();
    full.year = "2021".into();
    let full = Arc::new(full);
    let after = hero(&open, &Content::Live(&full), &snap);
    assert_eq!(after.title, "Engine title");
    assert_eq!(after.line, "2 tracks · 5 min · Oku · 2021");
  }

  #[test]
  fn the_meta_line_counts_tracks_and_adds_the_time_only_once_every_row_is_loaded() {
    let mut view = view_of(Kind::Playlist, "p", 24);
    view.owner = "you".into();
    for track in &mut view.tracks {
      track.duration_ms = 230_000;
    }
    assert_eq!(meta_line(&view), "24 tracks · 1 h 32 min · by you");
    view.has_more = true;
    view.total = 300;
    assert_eq!(meta_line(&view), "300 tracks · by you");
    assert_eq!(long_duration(2_520_000), "42 min");
  }

  #[test]
  fn play_starts_the_context_and_shuffle_switches_shuffle_on_first() {
    let view = view_of(Kind::Album, "alb", 3);
    assert_eq!(
      play_all(&view, false),
      vec![Command::act(Action::PlayContext {
        uri: "spotify:album:alb".into(),
        offset: None
      })]
    );
    let shuffled = play_all(&view, true);
    assert_eq!(shuffled[0], Command::act(Action::SetShuffle(true)));
    assert_eq!(shuffled.len(), 2);
    // The liked songs have no context: their tracks play as listed, in the engine's sorted
    // session.
    let liked = view_of(Kind::Liked, "liked", 3);
    assert!(matches!(
      play_all(&liked, false).as_slice(),
      [Command::Call(Call::PlaySorted(start))] if start.offset == 0 && start.context.is_none()
    ));
  }

  #[test]
  fn shuffle_on_a_page_without_a_context_starts_at_a_random_song() {
    let liked = view_of(Kind::Liked, "liked", 40);
    let starts: std::collections::HashSet<usize> = (0..20)
      .filter_map(|seed| match &play_all_seeded(&liked, true, seed)[1] {
        Command::Call(Call::PlaySorted(start)) => Some(start.offset),
        _ => None,
      })
      .collect();
    assert!(starts.len() > 5, "{starts:?}");
  }

  #[test]
  fn a_start_of_a_loading_page_says_what_it_lacks_and_a_whole_one_does_not() {
    let mut liked = view_of(Kind::Liked, "liked", 3);
    assert_eq!(play_all(&liked, false).len(), 1);
    liked.has_more = true;
    assert!(matches!(
      play_all(&liked, false).as_slice(),
      [Command::Call(Call::PlaySorted(_)), Command::Call(Call::SortedRest(rest))]
        if rest.list == "liked"
    ));
  }

  #[test]
  fn adding_a_long_list_says_how_many_were_added() {
    let notice = |commands: &[Command]| match commands.last() {
      Some(Command::Notice(notice)) => Some(notice.text.clone()),
      _ => None,
    };
    let mut view = view_of(Kind::Playlist, "p", 250);
    for commands in [queue_all(&view), play_next_all(&view)] {
      assert_eq!(notice(&commands).as_deref(), Some("Added the first 100"));
    }
    // Not all of it is loaded yet.
    view.tracks.truncate(50);
    assert_eq!(
      notice(&queue_all(&view)).as_deref(),
      Some("Added the first 50")
    );
    let short = view_of(Kind::Playlist, "p", 100);
    assert_eq!(notice(&queue_all(&short)), None);
    assert_eq!(notice(&play_next_all(&short)), None);
  }

  fn local_view(rows: usize) -> CollectionView {
    let mut view = demo::local_page();
    view.tracks.truncate(rows);
    view.total = rows as u32;
    view
  }

  #[test]
  fn the_local_page_plays_its_songs_by_uri_and_never_as_a_context() {
    let view = local_view(4);
    let all: Vec<String> = view
      .tracks
      .iter()
      .filter_map(|track| track.uri.clone())
      .collect();
    assert_eq!(view.context_uri(), None);
    assert_eq!(
      play_all(&view, false),
      vec![Command::act(Action::PlayUris {
        uris: all.clone(),
        offset: Some(0)
      })]
    );
  }

  #[test]
  fn shuffle_on_the_local_page_sends_every_song_in_a_random_order_and_touches_no_shuffle_switch() {
    let view = local_view(30);
    let all = table::uris_of(&view);
    let commands = play_all_seeded(&view, true, 7);
    let [Command::Act(action)] = commands.as_slice() else {
      panic!("one command, no SetShuffle: {commands:?}");
    };
    let Action::PlayUris { uris, offset } = &**action else {
      panic!("{action:?}");
    };
    assert_eq!(*offset, None);
    assert_ne!(uris, &all, "the order changed");
    let mut sorted = uris.clone();
    sorted.sort();
    let mut expected = all.clone();
    expected.sort();
    assert_eq!(sorted, expected, "every song once");
    // Another seed, another order; the same seed, the same one.
    assert_ne!(&shuffled(all.clone(), 8), uris);
    assert_eq!(&shuffled(all, 7), uris);
  }

  #[test]
  fn a_row_of_the_local_page_plays_the_shown_songs_from_that_row() {
    let view = local_view(5);
    // Sorted or filtered: the shown order is what plays, from the clicked row.
    let shown = [3, 1, 4];
    let commands = table::play(&view, &shown, 1, true, Sort::default());
    let expected: Vec<String> = shown
      .iter()
      .filter_map(|&at| view.tracks[at].uri.clone())
      .collect();
    assert_eq!(
      commands,
      vec![Command::act(Action::PlayUris {
        uris: expected,
        offset: Some(1)
      })]
    );
    // Untouched, too: a folder is no context, so never `PlayTrackInContext`.
    let all: Vec<usize> = (0..5).collect();
    let plain = table::play(&view, &all, 2, false, Sort::default());
    assert!(matches!(
      plain.as_slice(),
      [Command::Act(action)] if matches!(**action, Action::PlayUris { offset: Some(2), .. })
    ));
  }

  #[test]
  fn the_local_page_has_its_own_key_a_live_slot_and_no_saved_snapshot() {
    assert_eq!(
      key_of(&Page::LocalFiles),
      Some((Kind::Local, "local".to_owned()))
    );
    assert_eq!(restore_command(&Page::LocalFiles), None);
    assert_eq!(page_key(Kind::Local, "local"), None);
    let live = snapshot(Some(local_view(3)), None);
    assert!(matches!(
      content_of(&Page::LocalFiles, &live),
      Content::Live(view) if view.len() == 3
    ));
    // An emptied folder shows no rows, not the rows of an older snapshot.
    let empty = snapshot(Some(local_view(0)), None);
    assert!(matches!(
      content_of(&Page::LocalFiles, &empty),
      Content::Live(view) if view.len() == 0
    ));
  }

  #[test]
  fn the_local_hero_says_what_the_scan_does_until_the_list_is_complete() {
    use crate::egui_ui::model::LocalStatus;
    let mut snapshot = snapshot(Some(local_view(3)), None);
    snapshot.local = Arc::new(LocalStatus {
      enabled: true,
      folder: "/music".into(),
      state: LocalState::Scanning { done: 1, total: 3 },
      songs: 3,
      ..LocalStatus::default()
    });
    let content = content_of(&Page::LocalFiles, &snapshot);
    let hero = hero(&Page::LocalFiles, &content, &snapshot);
    assert_eq!(hero.title, "Local files");
    assert_eq!(hero.line, "Reading 1 of 3 songs…");
    assert_eq!(hero.description, "/music");
    snapshot.local = Arc::new(LocalStatus {
      state: LocalState::Ready,
      ..(*snapshot.local).clone()
    });
    let content = content_of(&Page::LocalFiles, &snapshot);
    assert!(hero_line(&content, &snapshot).starts_with("3 songs"));
  }

  fn hero_line(content: &Content, snapshot: &Snapshot) -> String {
    hero(&Page::LocalFiles, content, snapshot).line
  }

  #[test]
  fn the_empty_local_page_says_why_it_is_empty() {
    use crate::egui_ui::model::LocalStatus;
    let say = |state, folder: &str| {
      local_empty_text(&LocalStatus {
        enabled: true,
        folder: folder.into(),
        state,
        songs: 0,
        ..LocalStatus::default()
      })
    };
    assert!(say(LocalState::NoFolder, "").contains("Preferences"));
    assert!(say(LocalState::Missing, "/gone").contains("/gone was not found"));
    assert!(say(LocalState::Empty, "/bare").contains("No songs found in /bare"));
    assert_eq!(
      say(LocalState::Scanning { done: 0, total: 0 }, "/m"),
      "Looking for songs…"
    );
  }

  #[test]
  fn the_keep_button_saves_or_removes_an_album_follows_an_artist_and_saves_a_show() {
    let mut album = view_of(Kind::Album, "alb", 1);
    assert_eq!(
      save_command(&album),
      Some(Command::act(Action::SaveAlbum("alb".into())))
    );
    album.saved = true;
    assert_eq!(
      save_command(&album),
      Some(Command::act(Action::UnsaveAlbum("alb".into())))
    );
    let artist = view_of(Kind::Artist, "art", 1);
    assert_eq!(
      save_command(&artist),
      Some(Command::act(Action::FollowArtist("art".into())))
    );
    let show = CollectionView {
      kind: Kind::Podcast,
      key: "sh".into(),
      saved: true,
      ..CollectionView::default()
    };
    assert_eq!(
      save_command(&show),
      Some(Command::act(Action::UnsaveShow("sh".into())))
    );
    assert_eq!(save_command(&view_of(Kind::Playlist, "p", 1)), None);
  }

  #[test]
  fn an_artist_page_plays_its_artist_context_and_follow_toggles_with_the_saved_flag() {
    let mut artist = view_of(Kind::Artist, "art", 3);
    assert_eq!(
      play_all(&artist, false),
      vec![Command::act(Action::PlayContext {
        uri: "spotify:artist:art".into(),
        offset: None
      })]
    );
    assert_eq!(
      save_command(&artist),
      Some(Command::act(Action::FollowArtist("art".into())))
    );
    artist.saved = true;
    assert_eq!(
      save_command(&artist),
      Some(Command::act(Action::UnfollowArtist("art".into())))
    );
  }

  #[test]
  fn an_artist_snapshot_keeps_its_release_types_and_an_old_one_without_them_still_loads() {
    let full = demo::artist_page();
    assert_eq!(full.album_kinds.len(), full.albums.len());
    let round: CollectionView =
      serde_json::from_str(&serde_json::to_string(&full).unwrap()).unwrap();
    assert_eq!(round, full);
    let mut old = serde_json::to_value(&full).unwrap();
    old.as_object_mut().unwrap().remove("album_kinds");
    let loaded: CollectionView = serde_json::from_value(old).unwrap();
    assert!(loaded.album_kinds.is_empty() && loaded.albums.len() == full.albums.len());
  }

  #[test]
  fn the_demo_artist_has_every_section_and_the_bare_one_has_none() {
    let full = demo::artist_page();
    assert!(full.tracks.len() > 5 && !full.related.is_empty());
    assert_eq!(super::super::artist::shelves(&full).len(), 4);
    let bare = demo::artist_bare_page();
    assert!(super::super::artist::shelves(&bare).is_empty() && bare.related.is_empty());
    // One long biography, one short, one none.
    let quiet = demo::artist_quiet_page();
    assert!(full.about.lines().count() > 4 && !bare.about.is_empty() && !bare.about.contains('<'));
    assert!(quiet.about.is_empty() && quiet.active.is_empty());
  }

  #[test]
  fn more_of_a_long_list_is_asked_once_per_length_when_the_last_rows_are_built() {
    let mut view = view_of(Kind::Playlist, "p", 100);
    view.has_more = true;
    let mut asked = 0;
    assert_eq!(next_page(&view, 20, 100, &mut asked), None);
    assert_eq!(
      next_page(&view, 95, 100, &mut asked),
      Some(Command::act(Action::LoadMore(ListTarget::PlaylistTracks)))
    );
    assert_eq!(next_page(&view, 100, 100, &mut asked), None);
    view.has_more = false;
    view.tracks.push(demo::track("More", "A", 999));
    assert_eq!(next_page(&view, 101, 101, &mut asked), None);
    assert_eq!(next_page(&view_of(Kind::Album, "a", 3), 3, 3, &mut 0), None);
  }

  #[test]
  fn the_link_of_a_page_is_the_spotify_web_address() {
    assert_eq!(
      link_of(&view_of(Kind::Playlist, "spotify:playlist:abc", 0)),
      "https://open.spotify.com/playlist/abc"
    );
    assert_eq!(
      link_of(&view_of(Kind::Album, "xyz", 0)),
      "https://open.spotify.com/album/xyz"
    );
  }

  #[test]
  fn the_selection_count_says_when_a_long_list_is_only_partly_loaded() {
    let mut view = CollectionView::default();
    view.tracks = (0..200).map(|n| demo::track("T", "A", n)).collect();
    assert_eq!(selection_text(0, &view), None);
    assert_eq!(selection_text(3, &view).as_deref(), Some("3 selected"));
    view.has_more = true;
    view.total = 1200;
    assert_eq!(selection_text(3, &view).as_deref(), Some("3 selected"));
    assert_eq!(
      selection_text(200, &view).as_deref(),
      Some("200 selected · 200 of 1200 loaded")
    );
  }

  #[test]
  fn a_page_state_starts_over_on_another_page() {
    let mut state = State::default();
    state.sync(&page("playlist", "a"));
    state.filter = "oku".into();
    state.sync(&page("playlist", "a"));
    assert_eq!(state.filter, "oku");
    state.sync(&page("playlist", "b"));
    assert!(state.filter.is_empty());
  }

  #[test]
  fn an_artist_page_has_no_filter_and_every_other_page_has_one() {
    assert!(!has_filter(Kind::Artist));
    for kind in [Kind::Playlist, Kind::Album, Kind::Liked, Kind::Podcast] {
      assert!(has_filter(kind), "{kind:?}");
    }
  }

  #[test]
  fn the_hero_stacks_its_picture_above_the_title_below_a_480_wide_window() {
    // The page is the window less its two 20 point gutters.
    assert!(hero_stacked(360.0 - 40.0));
    assert!(hero_stacked(480.0 - 40.0 - 1.0));
    assert!(!hero_stacked(480.0 - 40.0));
    assert!(!hero_stacked(1200.0 - 40.0));
    // Drawn at 360 the stacked hero stays inside the window, for a round and a square picture.
    for round in [false, true] {
      let ctx = egui::Context::default();
      style::install(&ctx);
      let hero = Hero {
        kind: "Playlist",
        title: "The Marlowe Set".into(),
        line: "by you · 12 songs".into(),
        image_url: None,
        glyph: None,
        round,
        description: String::new(),
      };
      let mut edge = f32::MAX;
      let mut height = 0.0;
      for _ in 0..2 {
        let input = egui::RawInput {
          screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(360.0, 800.0))),
          ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
          ui.set_max_width(320.0);
          hero_ui(ui, &Palette::NEUTRAL, &Covers::off(), &hero);
          edge = ui.min_rect().right();
          height = ui.min_rect().height();
        });
        output.textures_delta.clear();
      }
      assert!(edge <= 360.5, "{edge}");
      // The picture (150) over the title block: taller than the side by side hero, which is
      // as tall as its picture.
      assert!(height > 14.0 + 150.0 + 16.0 + 40.0, "{height}");
    }
  }

  /// The texts the Local files page paints at window width `width` for the scan in `scenario`,
  /// and how far right anything reached.
  fn local_page_texts(scenario: &str, width: f32) -> (Vec<String>, f32) {
    let mut snapshot = Snapshot::default();
    crate::egui_ui::offline::seed_local(&mut snapshot, scenario);
    let ctx = egui::Context::default();
    style::install(&ctx);
    let mut state = State::default();
    let (mut texts, mut right) = (Vec::new(), 0.0f32);
    for _ in 0..3 {
      let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 700.0))),
        ..Default::default()
      };
      let mut commands = Vec::new();
      let mut output = ctx.run_ui(input, |ui| {
        let mut picks = Vec::new();
        show(
          ui,
          &Page::LocalFiles,
          &snapshot,
          (&mut state, false),
          &Covers::off(),
          &Palette::NEUTRAL,
          &mut picks,
          &mut commands,
        );
        right = ui.min_rect().right();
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
    (texts, right)
  }

  #[test]
  fn the_local_page_draws_its_hero_and_rows_at_a_narrow_and_a_wide_window() {
    for width in [360.0, 1000.0] {
      let (texts, right) = local_page_texts("ready", width);
      assert!(right <= width + 0.5, "{width}: {right}");
      for wanted in ["Local files", "Play", "Shuffle", "/demo/Music"] {
        assert!(
          texts.iter().any(|t| t == wanted),
          "{width}: {wanted:?} in {texts:?}"
        );
      }
      assert!(
        texts.iter().any(|t| t.starts_with("120 songs")),
        "{width}: {texts:?}"
      );
      // A folder is no album, artist or show: no follow control on the page.
      assert!(!texts.iter().any(|t| t == "Follow" || t == "Following"));
    }
  }

  #[test]
  fn each_empty_state_of_the_local_page_draws_its_reason() {
    for (scenario, words) in [
      ("scanning", "Looking for songs…"),
      ("missing", "was not found"),
      ("empty", "No songs found in"),
      ("nofolder", "No music folder is set"),
    ] {
      let (texts, _) = local_page_texts(scenario, 700.0);
      assert!(
        texts.iter().any(|t| t.contains(words)),
        "{scenario}: {texts:?}"
      );
    }
  }

  /// Drags one row of an own playlist page down by `dy` points through whole frames of `show`,
  /// starting `y` points from the top; the commands of the release frame.
  fn drag_on_page(view: CollectionView, y: f32, dy: f32, scrolled: f32) -> Vec<Command> {
    let open = page("playlist", &view.key);
    let snapshot = snapshot(Some(view), None);
    let ctx = egui::Context::default();
    style::install(&ctx);
    let mut state = State::default();
    let mut time = 1.0;
    let mut frame = |events: Vec<egui::Event>| {
      time += 0.1;
      let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 700.0))),
        time: Some(time),
        events,
        ..Default::default()
      };
      let mut commands = Vec::new();
      let mut output = ctx.run_ui(input, |ui| {
        let mut picks = Vec::new();
        show(
          ui,
          &open,
          &snapshot,
          (&mut state, false),
          &Covers::off(),
          &Palette::NEUTRAL,
          &mut picks,
          &mut commands,
        );
      });
      output.textures_delta.clear();
      commands
    };
    let button = |pressed, pos| egui::Event::PointerButton {
      pos,
      button: egui::PointerButton::Primary,
      pressed,
      modifiers: egui::Modifiers::NONE,
    };
    let start = pos2(300.0, y);
    frame(vec![]);
    if scrolled != 0.0 {
      frame(vec![egui::Event::PointerMoved(start)]);
      for _ in 0..3 {
        frame(vec![egui::Event::MouseWheel {
          unit: egui::MouseWheelUnit::Point,
          delta: vec2(0.0, -scrolled / 3.0),
          modifiers: egui::Modifiers::NONE,
          phase: egui::TouchPhase::Move,
          source: egui::MouseWheelSource::Unknown,
        }]);
      }
      for _ in 0..30 {
        frame(vec![]);
      }
    }
    frame(vec![egui::Event::PointerMoved(start)]);
    frame(vec![button(true, start)]);
    let mut at = start;
    for _ in 0..8 {
      at += vec2(0.0, dy / 8.0);
      frame(vec![egui::Event::PointerMoved(at)]);
    }
    frame(vec![]);
    frame(vec![button(false, at)])
  }

  #[test]
  fn dragging_a_row_down_the_open_own_playlist_page_sends_a_move() {
    let mut view = own_playlist_of(12);
    view.editable = true;
    let moves = |view: &CollectionView, dy: f32, scrolled: f32| {
      (150..500).step_by(8).find_map(|y| {
        let commands = drag_on_page(view.clone(), y as f32, dy, scrolled);
        commands
          .iter()
          .any(|command| matches!(command, Command::Call(Call::MovePlaylistItems { .. })))
          .then_some((y, commands))
      })
    };
    assert!(moves(&view, 70.0, 0.0).is_some(), "down");
    assert!(moves(&view, -70.0, 0.0).is_some(), "up");
    let long = own_playlist_of(200);
    assert!(moves(&long, 70.0, 0.0).is_some(), "down in a long list");
    assert!(moves(&long, 70.0, 900.0).is_some(), "down, scrolled");
    assert!(moves(&long, -70.0, 900.0).is_some(), "up, scrolled");
  }

  fn own_playlist_of(rows: usize) -> CollectionView {
    CollectionView {
      kind: Kind::Playlist,
      key: "spotify:playlist:mine".into(),
      title: "Mine".into(),
      editable: true,
      tracks: (0..rows)
        .map(|n| demo::track(&format!("Song {n}"), "Artist", n as u32))
        .collect(),
      total: rows as u32,
      ..CollectionView::default()
    }
  }

  /// A song with no context plays; the page under test holds `rows` rows.
  fn switch_of(
    kind: Kind,
    key: &str,
    set: impl FnOnce(&mut State),
  ) -> Option<(&'static str, Call)> {
    use crate::egui_ui::model::NowPlaying;
    let view = Arc::new(view_of(kind, key, 3));
    let mut snapshot = Snapshot::default();
    Arc::make_mut(&mut snapshot.playback).item = Some(NowPlaying {
      uri: Some("spotify:track:t".into()),
      ..NowPlaying::default()
    });
    let mut state = State::default();
    set(&mut state);
    state
      .shown
      .rows(&view, &snapshot.info, state.sort, &state.filter, None);
    let (label, command) = switch_line(&snapshot, &view, &state)?;
    match command {
      Command::Call(call) => Some((label, call)),
      other => panic!("{other:?}"),
    }
  }

  #[test]
  fn the_more_menu_switches_with_what_the_pages_play_button_starts() {
    let uri = "spotify:playlist:p";
    let (label, call) = switch_of(Kind::Playlist, uri, |_| {}).unwrap();
    assert_eq!(label, "Switch context to playlist");
    assert!(matches!(
      call,
      Call::SwitchContext { uri: ref target, start: SwitchStart::Context, ref preview, .. }
        if target == uri && preview.len() == 3
    ));
    let (label, call) = switch_of(Kind::Album, "a", |_| {}).unwrap();
    assert_eq!(label, "Switch context to album");
    assert!(matches!(
      call,
      Call::SwitchContext { ref uri, start: SwitchStart::Context, .. } if uri == "spotify:album:a"
    ));
    let (label, call) = switch_of(Kind::Liked, "liked", |_| {}).unwrap();
    assert_eq!(label, "Switch context to Liked Songs");
    assert!(matches!(
      call,
      Call::SwitchContext {
        start: SwitchStart::Sorted(..),
        ..
      }
    ));
    let local = crate::egui_ui::model::LOCAL_KEY;
    assert!(switch_of(Kind::Artist, "x", |_| {}).is_none());
    assert!(switch_of(Kind::Local, "folder", |_| {}).is_none());
    // The demo rows have Spotify uris; what matters is that the local list plays by uri.
    assert!(matches!(
      switch_of(Kind::Local, local, |_| {}),
      Some((
        _,
        Call::SwitchContext {
          start: SwitchStart::Uris(..),
          ..
        }
      ))
    ));
  }

  #[test]
  fn a_sorted_or_filtered_page_switches_to_the_order_it_shows() {
    let (_, call) = switch_of(Kind::Playlist, "spotify:playlist:p", |state| {
      state.sort = Sort::default().clicked(table::Column::Title);
      state.sort = state.sort.clicked(table::Column::Title);
    })
    .unwrap();
    let Call::SwitchContext {
      start: SwitchStart::Sorted(list, None),
      preview,
      ..
    } = call
    else {
      panic!("not a sorted start");
    };
    let names = |tracks: &[crate::core::plugin_api::TrackInfo]| -> Vec<String> {
      tracks.iter().map(|t| t.name.clone()).collect()
    };
    assert_eq!(names(&list.tracks), ["Song 2", "Song 1", "Song 0"]);
    assert_eq!(names(&preview), names(&list.tracks));
  }
}
