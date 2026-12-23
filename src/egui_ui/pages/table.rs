//! The track table of a collection page (the mock's `.tbl`): a sticky header, then 54 point rows
//! with the number (or the playing bars), the cover with title and artists, the album, the time
//! and the actions that show under the pointer. Only the rows in view are built, so a playlist of
//! thousands scrolls like a short one. Sorting, filtering and the commands a row sends are plain
//! functions here, tested without a window.

use crate::core::action::Action;
use crate::core::app::{ListRest, SortedStart};
use crate::core::plugin_api::TrackInfo;
use crate::egui_ui::cache::{Covers, Size};
use crate::egui_ui::edit;
use crate::egui_ui::glyphs;
use crate::egui_ui::link::{Call, Command};
use crate::egui_ui::menu::{self, Place, Subject};
use crate::egui_ui::model::TrackRow;
use crate::egui_ui::model::{Card, CollectionView, InfoView, Kind, LibraryView, Line};
use crate::egui_ui::style::{self, mix, Palette};
use crate::egui_ui::toast::Notice;
use crate::egui_ui::widgets::clip::{self, Keyed, Press};
use crate::egui_ui::widgets::reorder;
use crate::egui_ui::widgets::select::{self, Mode};
use crate::egui_ui::widgets::{dnd, middle_click_command, paint_cover, Icon, IconButton, Tone};
use eframe::egui::text::LayoutJob;
use eframe::egui::{
  self, pos2, vec2, Align, Color32, CornerRadius, FontId, Id, Layout, Rect, Sense, Stroke, Ui,
  UiBuilder,
};
use std::collections::{HashMap, HashSet};

/// `.tr{height:54px}` and `.th{height:34px}`.
pub const ROW: f32 = 54.0;
pub const HEAD: f32 = 34.0;
/// The grid's `padding:0 10px` and `gap:10px`.
const PAD: f32 = 10.0;
const GAP: f32 = 10.0;
/// `.ib.sm`.
const ICON: f32 = 28.0;
const COVER: f32 = 38.0;
/// Under this table width the album column goes (the mock's `.small` grid).
const WIDE: f32 = 640.0;
/// One digit's cell in the number column: the digits are set in cells of this width, so every
/// number is as wide as its digit count and the column does not shift from row to row.
const DIGIT: f32 = 8.0;
/// The play triangle (or pause) that replaces the number under the pointer.
const PLAY: f32 = 16.0;
/// How often the playing bars redraw: ten times a second reads as motion for three 3 point bars
/// and keeps an idle playing window cheap (each frame repaints the whole window).
const BARS_FRAME: std::time::Duration = std::time::Duration::from_millis(100);

/// What the playing bars ask of the window: a wake-up after `BARS_FRAME` while they are on
/// screen, nothing when their row is scrolled out of view (nothing would change on screen).
fn bars_wake(on_screen: bool) -> Option<std::time::Duration> {
  on_screen.then_some(BARS_FRAME)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Column {
  #[default]
  Number,
  Title,
  Album,
  /// When the track was added to the playlist (playlist pages only).
  Added,
  Time,
}

/// The column the rows are ordered by and the direction. Saved per page in `settings.yml`
/// (`collection_sorts`), so it is serialised as `{column: added, ascending: false}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Sort {
  pub column: Column,
  pub ascending: bool,
}

impl Default for Sort {
  fn default() -> Self {
    Sort {
      column: Column::Number,
      ascending: true,
    }
  }
}

impl Sort {
  /// A click on a column's title: a new column sorts ascending, the same one flips the direction.
  pub fn clicked(self, column: Column) -> Sort {
    if self.column == column {
      Sort {
        column,
        ascending: !self.ascending,
      }
    } else {
      Sort {
        column,
        ascending: true,
      }
    }
  }

  /// The rows are in the engine's order.
  pub fn is_original(self) -> bool {
    self == Sort::default()
  }
}

fn terms(query: &str) -> Vec<String> {
  query
    .to_lowercase()
    .split_whitespace()
    .map(str::to_owned)
    .collect()
}

fn matches(line: &Line, terms: &[String]) -> bool {
  let haystack = format!("{} {} {}", line.title, line.sub, line.album).to_lowercase();
  terms.iter().all(|term| haystack.contains(term))
}

/// The indices of the rows to show, in the order to show them: those whose title, artists or
/// album hold every word of `query`, ordered by `sort`.
pub fn order(view: &CollectionView, sort: Sort, query: &str, added: &[Option<&str>]) -> Vec<usize> {
  let terms = terms(query);
  let mut rows: Vec<usize> = (0..view.len())
    .filter(|&index| {
      terms.is_empty() || view.line(index).is_some_and(|line| matches(&line, &terms))
    })
    .collect();
  let text = |index: usize, album: bool| {
    view
      .line(index)
      .map(|line| if album { line.album } else { line.title }.to_lowercase())
      .unwrap_or_default()
  };
  match sort.column {
    Column::Number => {}
    Column::Title => rows.sort_by_cached_key(|&index| text(index, false)),
    Column::Album => rows.sort_by_cached_key(|&index| text(index, true)),
    // RFC 3339 UTC stamps sort as text; a row with no date goes last when ascending.
    Column::Added => rows.sort_by_key(|&index| {
      let at = added.get(index).copied().flatten();
      (at.is_none(), at.unwrap_or("").to_owned())
    }),
    Column::Time => rows.sort_by_key(|&index| view.line(index).map_or(0, |l| l.duration_ms)),
  }
  if !sort.ascending {
    rows.reverse();
  }
  rows
}

/// The table's sort as Spotify's `sorting.criteria` value (`title`, `added_at DESC`), `None` for
/// the playlist's own order and for the duration column (no spelling known for it). Why: a
/// remote player that resolves the playlist context itself needs the sort to keep the order.
pub fn sort_criteria(sort: Sort) -> Option<String> {
  let key = match sort.column {
    Column::Number | Column::Time => return None,
    Column::Title => "title",
    Column::Album => "album_title",
    Column::Added => "added_at",
  };
  Some(if sort.ascending {
    key.to_owned()
  } else {
    format!("{key} DESC")
  })
}

/// The commands that play the row at `at` of `shown`: a playlist or an album untouched plays
/// the track inside its context (so the rest of the list follows, even with shuffle on); a
/// sorted or filtered list, an artist's top tracks, the liked songs and a show play the URIs
/// as they are listed.
pub fn play(
  view: &CollectionView,
  shown: &[usize],
  at: usize,
  reordered: bool,
  sort: Sort,
) -> Vec<Command> {
  // A playlist that holds local songs plays its whole list in order, whichever row starts it.
  if let Some(command) = mixed_start(view, shown, at, reordered, sort) {
    return vec![command];
  }
  // A local row of a Spotify playlist plays its file, alone and never inside a context (a
  // `file://` uri is no part of a Spotify context); with no file it says why instead.
  if let Some(local) = shown.get(at).and_then(|&index| view.local(index)) {
    return match &local.file {
      Some(file) => vec![Command::act(Action::PlayUris {
        uris: vec![file.clone()],
        offset: Some(0),
      })],
      None => vec![Command::Notice(Box::new(Notice::plain(local.why.text())))],
    };
  }
  let Some(uri) = shown
    .get(at)
    .and_then(|&index| view.line(index))
    .and_then(|line| line.uri.map(str::to_owned))
  else {
    return Vec::new();
  };
  // Under "spotagui controls playback" even a list in its own order is ours to keep.
  let in_context = matches!(view.kind, Kind::Playlist | Kind::Album) && !reordered && !controls();
  if let (true, Some(context)) = (in_context, view.context_uri()) {
    return vec![Command::act(Action::PlayTrackInContext {
      context,
      track: uri,
    })];
  }
  let offset = shown[..at]
    .iter()
    .filter(|&&index| view.line(index).is_some_and(|line| line.uri.is_some()))
    .count();
  // A list of Spotify tracks (a sorted or filtered playlist or album, the Liked Songs, an artist's
  // top tracks, the search page's songs) plays as the engine's sorted session: the rows exactly as
  // shown, which the engine keeps as the order (`core/app/sorted_play.rs`). A playlist or album
  // names its context, so Soloist (which drops a context-less track list) takes it.
  if !matches!(view.kind, Kind::Podcast | Kind::Local) {
    let context = match view.kind {
      Kind::Playlist | Kind::Album => view.context_uri(),
      Kind::Liked | Kind::Artist | Kind::Podcast | Kind::Local => None,
    };
    return vec![Command::Call(Call::PlaySorted(SortedStart {
      context,
      tracks: play_order(view, shown),
      offset,
      sort: sort_criteria(sort),
      // A filter is the window's alone: a player that goes on by itself would play the rows it
      // hides, so a filtered list is always handed over song by song.
      controlled: controls() || shown.len() < view.len(),
    }))];
  }
  let uris: Vec<String> = shown
    .iter()
    .filter_map(|&index| view.line(index)?.uri.map(str::to_owned))
    .collect();
  vec![Command::act(Action::PlayUris {
    uris,
    offset: Some(offset),
  })]
}

thread_local! {
  static CONTROLS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// "spotagui controls playback" (experimental, Preferences, Engine): every list a table starts
/// is handed to the engine as the list it shows, its own order too, and the engine hands the
/// player only the song that plays and its next. The window sets it every frame
/// ([`set_controls`]) before it draws, as [`crate::egui_ui::model::set_adding_local`].
pub fn controls() -> bool {
  CONTROLS.with(std::cell::Cell::get)
}

/// The window's frame start: whether spotagui controls playback.
pub fn set_controls(on: bool) {
  CONTROLS.with(|cell| cell.set(on));
}

/// The rows of `shown` that play, in the order shown: every row with a Spotify uri, as the
/// table lists it. The one list a start hands the engine, so the order that plays is the order
/// on screen (`order` makes `shown`, this only leaves out the rows with nothing to play).
pub fn play_order(view: &CollectionView, shown: &[usize]) -> Vec<TrackInfo> {
  shown
    .iter()
    .filter(|&&index| view.line(index).is_some_and(|line| line.uri.is_some()))
    .filter_map(|&index| view.tracks.get(index).cloned())
    .collect()
}

/// What a start of a page that is still loading lacks, to follow the start: the engine keeps it
/// with the list that plays and adds the rows as they arrive (`runtime/library_sync.rs`).
pub fn rest(
  view: &CollectionView,
  sort: Sort,
  query: &str,
  commands: &[Command],
) -> Option<Command> {
  let sorted = commands
    .iter()
    .any(|c| matches!(c, Command::Call(Call::PlaySorted(_))));
  let pages = matches!(view.kind, Kind::Playlist | Kind::Liked);
  (sorted && pages && view.has_more).then(|| {
    Command::Call(Call::SortedRest(ListRest {
      list: view.key.clone(),
      sort: (sort.column as u8, sort.ascending),
      query: query.to_owned(),
    }))
  })
}

/// The songs of `view` as the table `rest` was made from shows them.
pub fn play_order_of(
  rest: &ListRest,
  view: &CollectionView,
  added: &[Option<&str>],
) -> Vec<TrackInfo> {
  let columns = [
    Column::Number,
    Column::Title,
    Column::Album,
    Column::Added,
    Column::Time,
  ];
  let column = columns.into_iter().find(|&c| c as u8 == rest.sort.0);
  let sort = Sort {
    column: column.unwrap_or_default(),
    ascending: rest.sort.1,
  };
  play_order(view, &order(view, sort, &rest.query, added))
}

/// Whether one of the rows `shown` of a playlist is a local one that matched a file: only then
/// does a start go through the mixed session (an unmatched row is skipped by Spotify's player as
/// well).
pub fn holds_matched_local(view: &CollectionView, shown: &[usize]) -> bool {
  let matched = |&row: &usize| view.local(row).is_some_and(|local| local.file.is_some());
  view.kind == Kind::Playlist && shown.iter().any(matched)
}

/// The rows `shown` as the entries of the mixed session's order.
fn mixed_order(view: &CollectionView, shown: &[usize]) -> Vec<crate::core::mixed_plan::Entry> {
  use crate::core::mixed_plan::Entry;
  shown
    .iter()
    .map(|&index| match view.local(index) {
      Some(local) => match &local.file {
        Some(file) => Entry::local(local.uri.clone(), file.clone()),
        None => Entry::skipped(local.uri.clone()),
      },
      None => match view.line(index).and_then(|line| line.uri) {
        Some(uri) => Entry::spotify(uri),
        None => Entry::skipped(String::new()),
      },
    })
    .collect()
}

/// The Play (or Shuffle) button of a playlist page that holds the whole list and a local song:
/// the page's own order goes to the engine, so no read is waited for.
pub fn mixed_first(view: &CollectionView, shuffle: bool) -> Option<Command> {
  let all: Vec<usize> = (0..view.len()).collect();
  mixed_first_shown(view, &all, None, shuffle)
}

/// The Play (or Shuffle) button of a playlist page with local songs in the order the table shows
/// (`shown`, with `sort`: `Some` when the table is sorted or filtered), so the button plays what
/// a click on the first row would.
pub fn mixed_first_shown(
  view: &CollectionView,
  shown: &[usize],
  sort: Option<Option<String>>,
  shuffle: bool,
) -> Option<Command> {
  use crate::core::app::{MixedPlay, MixedTarget};
  if !holds_matched_local(view, shown) || view.tracks.len() as u32 != view.total {
    return None;
  }
  Some(Command::Call(Call::PlayMixed(MixedPlay {
    playlist: view.context_uri()?,
    order: Some(mixed_order(view, shown)),
    shown: sort,
    // Play leaves the player's own shuffle state to decide; the Shuffle button says it is on.
    shuffle: shuffle.then_some(true),
    target: MixedTarget::First,
  })))
}

/// The start of a playlist that holds local songs, from the row at `at` of `shown`: the engine
/// plays the whole list in order, inserting the files where Spotify's player would skip them
/// (`core/app/mixed_playlist.rs`). Why the window sends the order: it holds every row (and, for a
/// sorted or filtered table, the shown order), so the engine needs no read and the order is the
/// one on screen. A page that does not hold the whole playlist sends no order for a local row
/// (the engine reads the playlist's own) and leaves a Spotify row to the plain start.
fn mixed_start(
  view: &CollectionView,
  shown: &[usize],
  at: usize,
  reordered: bool,
  sort: Sort,
) -> Option<Command> {
  use crate::core::app::{MixedPlay, MixedTarget};
  if !holds_matched_local(view, shown) {
    return None;
  }
  let playlist = view.context_uri()?;
  let &row = shown.get(at)?;
  let (uri, file, is_local) = match view.local(row) {
    Some(local) => (local.uri.clone(), Some(local.file.clone()?), true),
    None => (view.line(row)?.uri?.to_owned(), None, false),
  };
  let whole = view.tracks.len() as u32 == view.total;
  if !whole && !is_local {
    return None;
  }
  let order = whole.then(|| mixed_order(view, shown));
  Some(Command::Call(Call::PlayMixed(MixedPlay {
    playlist,
    order,
    shown: (whole && reordered).then(|| sort_criteria(sort)),
    shuffle: None,
    target: MixedTarget::Entry {
      uri,
      position: whole.then_some(at),
      file,
    },
  })))
}

/// A middle click or the queue button: the engine's queue takes the track (or the episode).
pub fn queue(view: &CollectionView, index: usize) -> Option<Command> {
  if view.kind == Kind::Podcast {
    let uri = view.episodes.get(index)?.uri.clone()?;
    return Some(Command::act(Action::AddToQueue(uri)));
  }
  // A matched local row queues as its file; one with no file queues nothing.
  middle_click_command(&TrackRow::of_track(&view.playable_track(index)?))
}

/// Play next for these rows: one call carrying their tracks in row order (episodes are left out:
/// the own queue holds tracks). `None` when no row is a track.
pub fn queue_next(view: &CollectionView, rows: &[usize]) -> Option<Command> {
  if view.kind == Kind::Podcast {
    return None;
  }
  let tracks: Vec<_> = rows
    .iter()
    .filter_map(|&row| view.playable_track(row))
    .collect();
  (!tracks.is_empty()).then_some(Command::Call(Call::QueueNext(tracks)))
}

/// A middle click on a selected row: every selected row is queued, in list order (an episode by
/// its URI, a track whole).
pub fn queue_rows(view: &CollectionView, rows: &[usize]) -> Vec<Command> {
  rows.iter().filter_map(|&row| queue(view, row)).collect()
}

/// The heart: saves the track to the liked songs, or takes it out when the row shows it as
/// `liked`. It says which, not "toggle": a row can show an older state than the engine holds.
pub fn like(view: &CollectionView, index: usize, liked: bool) -> Option<Command> {
  let uri = view.tracks.get(index)?.uri.clone()?;
  Some(Command::Call(Call::SetLiked {
    uris: vec![uri],
    liked: !liked,
  }))
}

/// The playlist picker's choice.
#[cfg(test)]
pub fn add_to_playlist(view: &CollectionView, index: usize, playlist: &str) -> Option<Command> {
  let track = view.playlist_uri(index)?;
  Some(Command::act(Action::AddTrackToPlaylist {
    playlist: playlist.to_owned(),
    track,
  }))
}

/// Takes the rows `rows` out of their playlist: each is addressed by its entry and its position
/// in the playlist (`edit::removal_commands`: one engine action per Spotify row, one request when
/// a local row is among them). Nothing from a playlist that cannot be edited.
pub fn removals(view: &CollectionView, rows: &[usize]) -> Vec<Command> {
  edit::removal_commands(&view.key, &removal_items(view, rows))
}

/// The entry and the position of each of `rows` in the playlist, in the order given.
fn removal_items(view: &CollectionView, rows: &[usize]) -> Vec<(String, usize)> {
  if !view.editable {
    return Vec::new();
  }
  rows
    .iter()
    .filter_map(|&row| Some((view.playlist_uri(row)?, *view.positions.as_ref()?.get(row)?)))
    .collect()
}

/// [`removals`] for one row (the row's remove button).
pub fn remove(view: &CollectionView, index: usize) -> Vec<Command> {
  removals(view, &[index])
}

/// What a playlist takes for each of the `rows` (indexes into the view) a copy takes, in the
/// order given (`CollectionView::playlist_uri`, the one rule): a Spotify track's uri, a local
/// song's `spotify:local:` entry, never a `file://` uri.
fn track_uris(view: &CollectionView, rows: &[usize]) -> Vec<String> {
  rows
    .iter()
    .filter_map(|&row| view.playlist_uri(row))
    .collect()
}

/// Every row's uri in the page's own order (a row with no uri is left out).
pub fn uris_of(view: &CollectionView) -> Vec<String> {
  (0..view.len())
    .filter_map(|index| view.line(index)?.uri.map(str::to_owned))
    .collect()
}

/// What Delete does to the selected `rows`: an own playlist takes them out (see [`removals`]), the
/// liked songs unlike them in one request; nothing anywhere else. Spotify's answer says how many
/// went (`edit::done_text`), so nothing is claimed here.
pub fn delete_rows(view: &CollectionView, rows: &[usize]) -> Vec<Command> {
  if view.kind == Kind::Playlist {
    return removals(view, rows);
  }
  if view.kind != Kind::Liked {
    return Vec::new();
  }
  let mut uris = track_uris(view, rows);
  uris.retain(|uri| uri.starts_with("spotify:track:"));
  if uris.is_empty() {
    return Vec::new();
  }
  vec![Command::Call(Call::SetLiked { uris, liked: false })]
}

/// What a list key does on a collection page with the selected `rows` (indexes into the view):
/// Delete removes (see [`delete_rows`]), Ctrl+C copies the tracks, Ctrl+X copies then removes
/// where Delete would, Ctrl+V in an own playlist inserts the copied tracks after the last
/// selected row (at the end with no selection), in one request: the engine splits it into
/// requests of 100.
pub fn keyed(view: &CollectionView, rows: &[usize], held: &clip::Held, press: &Press) -> Keyed {
  if view.kind == Kind::Podcast {
    return Keyed::default();
  }
  match press {
    Press::Delete => Keyed {
      commands: delete_rows(view, rows),
      copy: None,
    },
    Press::Copy | Press::Cut => {
      let uris = track_uris(view, rows);
      let commands = if *press == Press::Cut {
        delete_rows(view, rows)
      } else {
        Vec::new()
      };
      Keyed {
        commands,
        copy: (!uris.is_empty()).then_some(uris),
      }
    }
    Press::Paste(text) => {
      if view.kind != Kind::Playlist || !view.editable {
        return Keyed::default();
      }
      let uris = clip::pasted(held, text);
      if uris.is_empty() {
        return Keyed::default();
      }
      // After the last selected row; with none at Spotify's own end, which a page that hides
      // items or still pages in does not know.
      let position = rows.iter().max().map(|&last| match &view.positions {
        Some(places) => places.get(last).map_or(last, |place| place + 1),
        None => last + 1,
      });
      Keyed {
        commands: vec![Command::Call(Call::AddTracksAt {
          playlist: view.key.clone(),
          uris,
          position,
        })],
        copy: None,
      }
    }
  }
}

/// Whether the row's track may be liked (a Spotify track).
fn is_spotify_track(line: &Line) -> bool {
  line
    .uri
    .is_some_and(|uri| uri.starts_with("spotify:track:"))
}

/// Whether the row's song may be added to a playlist: it has an entry a playlist takes
/// (`CollectionView::playlist_uri`, the one rule).
fn may_join_playlist(view: &CollectionView, index: usize) -> bool {
  view.playlist_uri(index).is_some()
}

/// "3:42"; "1:02:03" from an hour up.
pub fn duration_text(ms: u64) -> String {
  let seconds = ms / 1000;
  let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
  if h > 0 {
    format!("{h}:{m:02}:{s:02}")
  } else {
    format!("{m}:{s:02}")
  }
}

/// A list at least this wide has room for the Added column.
const ADDED_MIN: f32 = 840.0;
/// The Added column's width.
const ADDED_W: f32 = 104.0;

/// The added-on stamps of a playlist's rows (parallel to `view.tracks`): what the engine read for
/// this very playlist, by each row's position in it. Empty when the page is not that playlist or
/// no date is known.
pub fn added_dates<'a>(view: &CollectionView, info: &'a InfoView) -> Vec<Option<&'a str>> {
  if view.kind != Kind::Playlist || info.added_for.as_deref() != Some(view.key.as_str()) {
    return Vec::new();
  }
  let Some(positions) = view.positions.as_ref() else {
    return Vec::new();
  };
  let dates: Vec<Option<&str>> = positions
    .iter()
    .map(|position| info.added.get(position).map(String::as_str))
    .collect();
  if dates.iter().any(Option::is_some) {
    dates
  } else {
    Vec::new()
  }
}

/// "today", "3 days ago", "2 weeks ago" for the last month, then "12 Mar 2024"; empty for text
/// that is no RFC 3339 stamp.
pub fn added_text(stamp: &str, now: chrono::DateTime<chrono::Utc>) -> String {
  let Ok(at) = chrono::DateTime::parse_from_rfc3339(stamp) else {
    return String::new();
  };
  let at = at.with_timezone(&chrono::Utc);
  let days = (now.date_naive() - at.date_naive()).num_days();
  match days {
    ..=0 => "today".to_owned(),
    1 => "yesterday".to_owned(),
    2..=13 => format!("{days} days ago"),
    14..=30 => format!("{} weeks ago", days / 7),
    _ => at.format("%-d %b %Y").to_string(),
  }
}

/// The number column's width for a list of `rows`: room for its digits (two at least, so the
/// play triangle fits) and no more, fixed for the whole list.
fn number_width(rows: usize) -> f32 {
  let digits = rows.max(1).to_string().len().max(2);
  digits as f32 * DIGIT + 12.0
}

/// The number a row shows: an album's own track number, else its place in the list.
pub fn row_number(view: &CollectionView, index: usize, at: usize) -> usize {
  let own = view.tracks.get(index).map_or(0, |track| track.track_number) as usize;
  if view.kind == Kind::Album && own > 0 {
    own
  } else {
    at + 1
  }
}

/// The columns' widths for a table `width` wide.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Cols {
  number: f32,
  album: bool,
  /// The Added column's width; 0 when it is not shown.
  added: f32,
  time: f32,
  actions: f32,
}

/// Where each column of one row sits.
struct Cells {
  number: Rect,
  title: Rect,
  album: Option<Rect>,
  added: Option<Rect>,
  time: Rect,
  actions: Rect,
}

impl Cols {
  fn new(width: f32, album: bool, actions: usize, rows: usize) -> Cols {
    let number = number_width(rows);
    if width >= WIDE {
      Cols {
        number,
        album,
        added: 0.0,
        time: 52.0,
        actions: ICON * actions as f32,
      }
    } else {
      // The small layout: number, title, time, and only the heart among the actions.
      Cols {
        number,
        album: false,
        added: 0.0,
        time: 48.0,
        actions: ICON,
      }
    }
  }

  /// Gives the table the Added column when `has` it and the table is wide enough.
  fn with_added(mut self, width: f32, has: bool) -> Cols {
    if has && width >= ADDED_MIN {
      self.added = ADDED_W;
    }
    self
  }

  /// `grid-template-columns: number minmax(0,2fr) minmax(0,1.2fr) time actions`, gap 10, padding 0 10.
  fn cells(&self, row: Rect) -> Cells {
    let inner = row.shrink2(vec2(PAD, 0.0));
    let number = Rect::from_min_size(inner.min, vec2(self.number, row.height()));
    let actions = Rect::from_min_max(pos2(inner.right() - self.actions, row.top()), inner.max);
    let time = Rect::from_min_max(
      pos2(actions.left() - GAP - self.time, row.top()),
      pos2(actions.left() - GAP, row.bottom()),
    );
    let added = (self.added > 0.0).then(|| {
      Rect::from_min_max(
        pos2(time.left() - GAP - self.added, row.top()),
        pos2(time.left() - GAP, row.bottom()),
      )
    });
    let from = number.right() + GAP;
    let to = added.map_or(time.left(), |cell| cell.left()) - GAP;
    let flexible = (to - from).max(0.0);
    let (title, album) = if self.album {
      let share = (flexible - GAP).max(0.0);
      let title_w = share * 2.0 / 3.2;
      (
        Rect::from_min_max(pos2(from, row.top()), pos2(from + title_w, row.bottom())),
        Some(Rect::from_min_max(
          pos2(from + title_w + GAP, row.top()),
          pos2(to, row.bottom()),
        )),
      )
    } else {
      (
        Rect::from_min_max(pos2(from, row.top()), pos2(to, row.bottom())),
        None,
      )
    };
    Cells {
      number,
      title,
      album,
      added,
      time,
      actions,
    }
  }
}

/// What the table needs to draw.
pub struct Props<'a> {
  pub view: &'a CollectionView,
  /// Which rows (indices into the view), in what order.
  pub shown: &'a [usize],
  pub sort: Sort,
  /// The liked ids to read hearts from.
  pub liked: &'a HashSet<String>,
  /// The playing item's URI, and whether it plays (the bars move).
  pub playing: Option<(&'a str, bool)>,
  /// The hearts a snapshot from disk was saved with (shown until the engine says which songs are liked).
  pub liked_in_page: Option<&'a [String]>,
  /// The row that stays "under the pointer" while its playlist picker is open.
  pub keep: Option<usize>,
  /// The playlists a row's menu may add to.
  pub library: &'a LibraryView,
  /// The table's own id, for its rows and header cells.
  pub id: Id,
  /// The menu key (or Shift+F10) went down: the row last clicked opens its menu.
  pub menu_key: bool,
  /// Ctrl+A went down over the page: every row shown is selected.
  pub select_all: bool,
  /// When each row (by index into the view) was added to the playlist, from the engine; empty
  /// when unknown, which leaves out the Added column.
  pub added: &'a [Option<&'a str>],
  /// The list keys that went down over the page (Delete, Ctrl+C, Ctrl+X, Ctrl+V), see [`keyed`].
  pub keys: &'a [clip::Press],
  /// The table is an own playlist in its own order with no filter: dragged rows show where they
  /// would land, and a drop moves or inserts them.
  pub reorder: bool,
}

/// What happened in the table this frame.
#[derive(Default)]
pub struct Out {
  pub commands: Vec<Command>,
  /// The header column that was clicked.
  pub sort: Option<Column>,
  /// A secondary click on the header bar: back to the list's own order.
  pub reset_sort: bool,
  /// The row (an index into the view) whose "add to playlist" button was pressed, and the button.
  pub add_to: Option<(usize, Rect)>,
  /// The row that was double clicked or whose play was asked for (an index into `shown`).
  pub play: Option<usize>,
  /// The index into `shown` after the last row that was built.
  pub built_to: usize,
  /// The pages a row's menu asked to open (Go to artist, Go to album), as cards.
  pub open: Vec<Card>,
  /// The gap (0..=rows) a drag over a reordering table points at; the line is drawn there.
  pub drop_gap: Option<usize>,
}

/// The name the rows of a playlist table carry as the list they were dragged from.
pub const PLAYLIST_LIST: &str = "playlist";

/// How near the top or bottom edge of the page a drag scrolls it.
const EDGE: f32 = 36.0;
const EDGE_SPEED: f32 = 14.0;

/// The insertion gap for a pointer at height `y` over a table whose rows start at `top`: the
/// nearest line between two rows, `0..=count`.
pub fn gap_at(y: f32, top: f32, count: usize) -> usize {
  (((y - top) / ROW).round().max(0.0) as usize).min(count)
}

/// Whether every row `rows` of the dragged payload is the row of `view` it names: the drag came
/// out of this very playlist's table.
pub fn is_own_drag(view: &CollectionView, tracks: &dnd::Tracks) -> bool {
  let Some(from) = tracks
    .from
    .as_ref()
    .filter(|from| from.list == PLAYLIST_LIST)
  else {
    return false;
  };
  !from.rows.is_empty()
    && from.rows.iter().all(|&row| {
      view
        .playlist_uri(row)
        .is_some_and(|uri| tracks.uris.contains(&uri))
    })
}

/// The engine calls a drop of `rows` (ascending, own playlist) at `gap` makes, in order. A block
/// of neighbouring rows is one call; scattered rows are the planner's single moves, each with
/// indices valid after the ones before it and the uri of the row it moves as the guard (the
/// engine refuses a move whose guard no longer matches, so a failed call cannot be followed by
/// one that lands wrongly). Every index sent is a place in Spotify's list (`edit::gap_place`): a
/// block carries the hidden items inside it along.
pub fn move_calls(view: &CollectionView, rows: &[usize], gap: usize) -> Vec<Call> {
  let len = view.tracks.len();
  if rows.is_empty() || rows.iter().any(|&row| row >= len) || reorder::is_noop(len, rows, gap) {
    return Vec::new();
  }
  let place = |view: &CollectionView, row: usize| edit::gap_place(view, row);
  // The guard is the row's own entry, a local row's included: the service compares it with the
  // item it holds at that place.
  let call = |view: &CollectionView, first: usize, last: usize, gap: usize| {
    Some(Call::MovePlaylistItems {
      playlist: view.key.clone(),
      first_uri: view.playlist_uri(first)?,
      from: place(view, first),
      count: place(view, last) + 1 - place(view, first),
      insert_before: place(view, gap),
    })
  };
  let (first, last) = (rows[0], rows[rows.len() - 1]);
  if last - first + 1 == rows.len() {
    return call(view, first, last, gap).into_iter().collect();
  }
  // Each step is planned on the list as the steps before it leave it.
  let mut working = view.clone();
  let mut calls = Vec::new();
  for step in reorder::plan(len, rows, gap) {
    let gap = if step.to > step.from {
      step.to + 1
    } else {
      step.to
    };
    let Some(next) = call(&working, step.from, step.from, gap) else {
      return Vec::new();
    };
    if let Call::MovePlaylistItems {
      from,
      count,
      insert_before,
      ..
    } = &next
    {
      edit::apply_move(&mut working, *from, *count, *insert_before);
    }
    calls.push(next);
  }
  calls
}

fn single_line(
  ui: &Ui,
  text: &str,
  font: FontId,
  colour: Color32,
  width: f32,
) -> std::sync::Arc<egui::Galley> {
  let mut job = LayoutJob::simple(text.to_owned(), font, colour, width.max(1.0));
  job.wrap.max_rows = 1;
  job.wrap.break_anywhere = true;
  ui.painter().layout_job(job)
}

/// Paints one line of text left aligned (or right aligned) in the middle of `rect`'s height
/// plus `dy`, cut with an ellipsis at `rect`'s width.
#[allow(clippy::too_many_arguments)]
fn text(ui: &Ui, rect: Rect, dy: f32, text: &str, font: FontId, colour: Color32, align: Align) {
  let galley = single_line(ui, text, font, colour, rect.width());
  let x = match align {
    Align::Max => rect.right() - galley.size().x,
    Align::Center => rect.center().x - galley.size().x / 2.0,
    Align::Min => rect.left(),
  };
  let y = rect.center().y - galley.size().y / 2.0 + dy;
  ui.painter().galley(pos2(x, y), galley, colour);
}

/// The artists of a track row, each name a link to the artist's page (when the track carries
/// the id): the click area is the name's own rectangle, so the rest of the row stays the row's.
/// A row without credits (an episode, a line that is not the credits) paints plain text.
#[allow(clippy::too_many_arguments)]
fn artists(
  ui: &Ui,
  rect: Rect,
  dy: f32,
  id: Id,
  track: Option<&TrackInfo>,
  sub: &str,
  palette: &Palette,
  out: &mut Out,
) {
  let font = style::regular(11.9);
  let names = track
    .filter(|track| track.artists.join(", ") == sub)
    .map(|track| track.artists.as_slice())
    .unwrap_or_default();
  if names.is_empty() {
    text(ui, rect, dy, sub, font, palette.text_2, Align::Min);
    return;
  }
  let mut x = rect.left();
  for (at, seg) in crate::egui_ui::now::words::segments(names, sub)
    .into_iter()
    .enumerate()
  {
    let room = rect.right() - x;
    if room < 1.0 {
      break;
    }
    let full = single_line(ui, &seg.text, font.clone(), palette.text_2, 10_000.0);
    let cut = full.size().x > room;
    let galley = if cut {
      single_line(ui, &seg.text, font.clone(), palette.text_2, room)
    } else {
      full
    };
    let at_y = rect.center().y - galley.size().y / 2.0 + dy;
    let own = Rect::from_min_size(pos2(x, at_y), galley.size());
    let card = seg
      .artist
      .and_then(|artist| artist_card(track?, names.get(artist)?, artist));
    match card {
      Some(card) => {
        if link(ui, id.with(at), own, galley, palette) {
          out.open.push(card);
        }
      }
      None => ui.painter().galley(own.min, galley, palette.text_2),
    }
    x = own.right();
    if cut {
      break;
    }
  }
}

/// A name drawn as a link over its own rectangle `own`: under the pointer a hand, underlined
/// and lit. True when it was clicked.
fn link(
  ui: &Ui,
  id: Id,
  own: Rect,
  mut galley: std::sync::Arc<egui::Galley>,
  palette: &Palette,
) -> bool {
  let response = ui.interact(own, id, Sense::click());
  if response.hovered() {
    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    // The same layout, so a cut name keeps its ellipsis.
    let mut job = (*galley.job).clone();
    job.sections[0].format.color = palette.text;
    job.sections[0].format.underline = egui::Stroke::new(1.0, palette.text);
    galley = ui.painter().layout_job(job);
  }
  ui.painter().galley(own.min, galley, palette.text_2);
  response.clicked()
}

/// The page of a Spotify track's album, by the album id the track carries. A local file (or
/// another source's track, whose id is not Spotify's) has none.
fn album_card(track: &TrackInfo, image_url: Option<&str>) -> Option<Card> {
  let spotify = !track.is_local
    && track
      .uri
      .as_deref()
      .is_some_and(|uri| uri.starts_with("spotify:track:"));
  let id = track.album_id.as_deref().filter(|id| !id.is_empty())?;
  spotify.then(|| Card {
    kind: crate::egui_ui::model::CardKind::Album,
    uri: format!("spotify:album:{id}"),
    name: track.album.clone(),
    sub: track.artists.join(", "),
    image_url: image_url.map(str::to_owned),
    pinned: false,
  })
}

/// The page of the `at`th artist of a track, by the id the track's credits carry.
fn artist_card(track: &TrackInfo, name: &str, at: usize) -> Option<Card> {
  let artist = track
    .artist_refs
    .get(at)
    .filter(|artist| artist.name == name)
    .or_else(|| track.artist_refs.iter().find(|artist| artist.name == name))?;
  let id = artist.id.as_deref().filter(|id| !id.is_empty())?;
  Some(Card {
    kind: crate::egui_ui::model::CardKind::Artist,
    uri: format!("spotify:artist:{id}"),
    name: name.to_owned(),
    sub: "Artist".to_owned(),
    image_url: None,
    pinned: false,
  })
}

/// The table: the header (sticky), the rows in view, and the spacers for the rest.
pub fn show(
  ui: &mut Ui,
  palette: &Palette,
  covers: &Covers,
  props: &Props,
  selected: &mut Option<usize>,
) -> Out {
  let mut out = Out::default();
  let view = props.view;
  // The same key a click stores: a local row's is its entry.
  select::sync(ui.ctx(), props.id, |index, uri| {
    index < view.len() && key_in(view, index) == uri
  });
  if props.select_all {
    select::with(ui.ctx(), |selection| {
      selection.select_all(props.id, props.shown, |index| key_of(view, index));
    });
  }
  if !props.keys.is_empty() {
    let rows = selected_rows(ui, props);
    let held = clip::held(ui.ctx());
    for press in props.keys {
      let keyed = keyed(view, &rows, &held, press);
      out.commands.extend(keyed.commands);
      if let Some(uris) = keyed.copy {
        clip::copy(ui.ctx(), uris);
      }
    }
  }
  let width = ui.available_width();
  // A fixed column (the mock's 104 px), so Time sits at the same x on every page.
  let actions = 4;
  // The whole list's digit count, so loading more rows never moves the column.
  let rows = (view.total as usize).max(view.len());
  let cols = Cols::new(
    width,
    view.kind != Kind::Album && view.kind != Kind::Artist,
    actions,
    rows,
  )
  .with_added(width, !props.added.is_empty());
  let headed = has_header(view.kind);
  let head_height = if headed { HEAD } else { 0.0 };
  let (head, _) = ui.allocate_exact_size(vec2(width, head_height), Sense::hover());
  let count = props.shown.len();
  let top = head.bottom();
  crate::egui_ui::pagescroll::note_table(
    ui.ctx(),
    crate::egui_ui::pagescroll::TableGrid {
      rows_top: top,
      row: ROW,
      head: head_height,
    },
  );
  let clip = ui.clip_rect();
  // The rows in view, one more each side so a scroll never shows an unbuilt edge.
  let first = (((clip.top() - top) / ROW).floor().max(0.0) as usize).min(count);
  let last = (((clip.bottom() - top) / ROW).ceil().max(0.0) as usize + 1).min(count);
  let last = last.max(first);
  out.built_to = last;
  // The header sticks to the top of the view while the table is under it, and stops at its end.
  let bottom = top + count as f32 * ROW;
  let sticky = head
    .top()
    .max(clip.top())
    .min((bottom - head_height).max(head.top()));
  let header = Rect::from_min_size(pos2(head.left(), sticky), vec2(width, head_height));
  ui.add_space(first as f32 * ROW);
  for at in first..last {
    let (rect, _) = ui.allocate_exact_size(vec2(width, ROW), Sense::hover());
    row(
      ui, palette, covers, props, &cols, rect, header, at, selected, &mut out,
    );
  }
  ui.add_space((count - last) as f32 * ROW);
  if headed {
    head_row(ui, palette, props, &cols, header, &mut out);
  }
  if props.reorder {
    drag_line(ui, palette, props, top, clip, &mut out);
  }
  out
}

/// While tracks are dragged over a reordering table: the accent line at the gap the pointer is
/// nearest (none where a drop of this very selection would change nothing), and the page scrolls
/// when the pointer is at its top or bottom edge.
fn drag_line(ui: &Ui, palette: &Palette, props: &Props, top: f32, clip: Rect, out: &mut Out) {
  let Some(tracks) = dnd::payload(ui.ctx()) else {
    return;
  };
  let Some(pointer) = ui.input(|input| input.pointer.hover_pos()) else {
    return;
  };
  let count = props.shown.len();
  let table = Rect::from_x_y_ranges(clip.x_range(), top..=top + count as f32 * ROW);
  let over = clip.contains(pointer) && table.expand2(vec2(0.0, ROW / 2.0)).contains(pointer);
  if !over {
    return;
  }
  let gap = gap_at(pointer.y, top, count);
  out.drop_gap = Some(gap);
  let own = is_own_drag(props.view, &tracks);
  let hidden = own
    && tracks
      .from
      .as_ref()
      .is_some_and(|from| reorder::is_noop(count, &from.rows, gap));
  if !hidden {
    let y = top + gap as f32 * ROW;
    let line = Stroke::new(2.0, palette.accent);
    ui.painter().hline(table.x_range(), y, line);
    ui.painter()
      .circle_filled(pos2(table.left() + 3.0, y), 3.5, palette.accent);
  }
  let dy = reorder::edge_scroll(pointer.y - clip.top(), clip.height(), EDGE, EDGE_SPEED);
  if dy != 0.0 {
    ui.scroll_with_delta(vec2(0.0, dy));
    ui.ctx().request_repaint();
  }
}

/// What a row is keyed by in the selection, next to its index: its URI.
fn key_of(view: &CollectionView, index: usize) -> String {
  key_in(view, index).to_owned()
}

/// Where a row of `old` is in `new`, the same list after a change: the song decides, not the
/// number. Of several copies of one song the nth stays the nth. `None` when the row is gone, or
/// when copies came or went so that it cannot be told which one this was: a key pressed next must
/// not hit another copy.
pub(super) fn follow<'a>(
  old: &'a CollectionView,
  new: &'a CollectionView,
) -> impl Fn(usize) -> Option<usize> + 'a {
  let places = |view: &'a CollectionView| {
    let mut places: HashMap<&'a str, Vec<usize>> = HashMap::new();
    for row in 0..view.len() {
      places.entry(key_in(view, row)).or_default().push(row);
    }
    places
  };
  let (was, is) = (places(old), places(new));
  move |row| {
    let was = was.get(key_in(old, row))?;
    let is = is.get(key_in(old, row))?;
    match is.len().cmp(&was.len()) {
      std::cmp::Ordering::Equal => is.get(was.iter().position(|&at| at == row)?).copied(),
      std::cmp::Ordering::Greater => is.contains(&row).then_some(row),
      std::cmp::Ordering::Less => None,
    }
  }
}

/// [`key_of`] without a copy.
fn key_in(view: &CollectionView, index: usize) -> &str {
  view
    .line(index)
    .and_then(|line| line.uri.or(line.local.map(|local| local.uri.as_str())))
    .unwrap_or_default()
}

/// What a click with `mode` on row `index` does to the table's selection.
fn click_row(ui: &Ui, props: &Props, mode: Mode, index: usize) {
  select::with(ui.ctx(), |selection| {
    selection.apply(props.id, mode, props.shown, index, |row| {
      key_of(props.view, row)
    });
  });
}

/// The rows selected, as indices into the view, in the order shown.
pub fn selected_rows(ui: &Ui, props: &Props) -> Vec<usize> {
  select::with(ui.ctx(), |selection| {
    selection.ordered(props.id, props.shown)
  })
}

/// What dragging row `index` carries: the whole selection when the row is part of it, else the
/// row alone (which becomes the selection).
fn drag_tracks(ui: &Ui, props: &Props, index: usize) -> Option<dnd::Tracks> {
  let inside = select::with(ui.ctx(), |selection| {
    selection.contains(props.id, index, &key_of(props.view, index))
  });
  if !inside {
    click_row(ui, props, Mode::Replace, index);
  }
  // What a drop sends is what a playlist takes for each row (a local song's entry, never its
  // `file://` uri).
  let rows: Vec<(String, usize)> = selected_rows(ui, props)
    .into_iter()
    .filter_map(|row| Some((props.view.playlist_uri(row)?, row)))
    .collect();
  let mut tracks = dnd::Tracks::of_rows(rows.iter().filter_map(|(uri, row)| {
    let line = props.view.line(*row)?;
    Some((uri.as_str(), line.title, line.image_url))
  }));
  // The rows of a playlist remember where they came from, so a drop on the same table moves them.
  if props.view.kind == Kind::Playlist {
    if let Some(held) = tracks.as_mut() {
      let mut rows = selected_rows(ui, props);
      rows.sort_unstable();
      held.from = Some(dnd::Origin {
        list: PLAYLIST_LIST,
        rows,
      });
    }
  }
  tracks
}

#[allow(clippy::too_many_arguments)]
fn row(
  ui: &mut Ui,
  palette: &Palette,
  covers: &Covers,
  props: &Props,
  cols: &Cols,
  rect: Rect,
  header: Rect,
  at: usize,
  selected: &mut Option<usize>,
  out: &mut Out,
) {
  let view = props.view;
  let index = props.shown[at];
  let Some(line) = view.line(index) else { return };
  let id = props.id.with(("row", index));
  let response = ui.interact(rect, id, Sense::click_and_drag());
  dnd::drag_source(&response, || {
    *selected = Some(index);
    drag_tracks(ui, props, index)
  });
  // A right click on a row outside the selection selects just that row, then opens its menu.
  let line_key = line
    .uri
    .or(line.local.map(|local| local.uri.as_str()))
    .unwrap_or("");
  let in_selection = |ui: &Ui| {
    select::with(ui.ctx(), |selection| {
      selection.contains(props.id, index, line_key)
    })
  };
  // `hovered`, not `contains_pointer`: the latter also holds a row under the sticky header.
  if response.hovered()
    && ui.input(|input| input.pointer.button_clicked(egui::PointerButton::Secondary))
    && !in_selection(ui)
  {
    click_row(ui, props, Mode::Replace, index);
    *selected = Some(index);
  }
  let pointer = ui.input(|input| input.pointer.hover_pos());
  // Half open, so a pointer exactly on the line between two rows belongs to the lower one.
  let hovered = props.keep == Some(index)
    || menu::is_open(&response)
    || (ui.ui_contains_pointer()
      && pointer.is_some_and(|p| {
        p.y >= rect.top()
          && p.y < rect.bottom()
          && rect.x_range().contains(p.x)
          && !header.contains(p)
      }));
  let t = ui
    .ctx()
    .animate_bool_with_time(id.with("hover"), hovered, 0.12);
  let is_selected = in_selection(ui);
  let fill = if is_selected {
    palette.raised_hover
  } else {
    mix(Color32::TRANSPARENT, palette.raised, t)
  };
  if fill != Color32::TRANSPARENT {
    ui.painter().rect_filled(rect, CornerRadius::same(10), fill);
  }
  let cells = cols.cells(rect);
  // A matched local row is playing while its file is.
  let playing = line
    .play_uri()
    .zip(props.playing)
    .filter(|(uri, (now, _))| uri == now)
    .map(|(_, (_, moving))| moving);
  let lit = playing.is_some();
  let colour = |base| if lit { palette.highlight_text } else { base };
  // The number or the three bars of the playing row; under the pointer a play triangle in the
  // same slot (a pause on the playing row), which starts the row.
  let slot = ui.interact(cells.number, id.with("number"), Sense::click());
  let glyph = Rect::from_center_size(
    pos2(cells.number.right() - PLAY / 2.0, cells.number.center().y),
    vec2(PLAY, PLAY),
  );
  match number_cell(playing, hovered) {
    NumberCell::Glyph(icon) => icon.paint(ui.painter(), glyph, palette.text),
    NumberCell::Bars => bars(ui, palette, cells.number),
    NumberCell::Number { lit } => paint_number(
      ui,
      cells.number,
      row_number(view, index, at),
      if lit {
        palette.highlight_text
      } else {
        palette.text_2
      },
    ),
  }
  // The title cell: cover, title and artists.
  let cover = Rect::from_min_size(
    pos2(cells.title.left(), rect.center().y - COVER / 2.0),
    vec2(COVER, COVER),
  );
  if ui.is_rect_visible(cover) {
    paint_cover(ui, palette, covers, line.image_url, Size::Thumb, cover, 6.0);
  }
  let words = Rect::from_min_max(
    pos2(cover.right() + 12.0, rect.top()),
    pos2(cells.title.right(), rect.bottom()),
  );
  let title_colour = if !line.is_playable() {
    palette.text_3
  } else {
    colour(palette.text)
  };
  text(
    ui,
    words,
    -9.0,
    &glyphs::readable(line.title),
    style::medium(13.3),
    title_colour,
    Align::Min,
  );
  let track = (view.kind != Kind::Podcast)
    .then(|| view.tracks.get(index))
    .flatten();
  artists(
    ui,
    words,
    9.0,
    id.with("artists"),
    track,
    &line.sub,
    palette,
    out,
  );
  if let Some(album) = cells.album {
    let font = style::regular(13.0);
    match track.and_then(|track| album_card(track, line.image_url)) {
      Some(card) => {
        let galley = single_line(ui, line.album, font, palette.text_2, album.width());
        let top = album.center().y - galley.size().y / 2.0;
        let own = Rect::from_min_size(pos2(album.left(), top), galley.size());
        if link(ui, id.with("album"), own, galley, palette) {
          out.open.push(card);
        }
      }
      None => text(ui, album, 0.0, line.album, font, palette.text_2, Align::Min),
    }
  }
  if let Some(cell) = cells.added {
    let shown = props
      .added
      .get(index)
      .copied()
      .flatten()
      .map(|stamp| added_text(stamp, chrono::Utc::now()))
      .unwrap_or_default();
    text(
      ui,
      cell,
      0.0,
      &shown,
      style::regular(13.0),
      palette.text_2,
      Align::Min,
    );
  }
  text(
    ui,
    cells.time,
    0.0,
    &duration_text(line.duration_ms),
    style::regular(13.0),
    palette.text_2,
    Align::Max,
  );
  // A local row with no file in the music folder is grey; the tooltip says why.
  if let Some(local) = line.local.filter(|local| local.file.is_none()) {
    response.clone().on_hover_text(local.why.text());
  }
  let mut button_pressed = false;
  if slot.clicked() {
    match playing {
      Some(_) => out.commands.push(Command::act(Action::TogglePlayback)),
      None => out.play = Some(at),
    }
    button_pressed = true;
  }
  button_pressed |= actions(
    ui,
    palette,
    view,
    &line,
    index,
    id,
    cells.actions,
    t,
    cols,
    props,
    out,
  );
  if response.double_clicked() && !button_pressed {
    out.play = Some(at);
  } else if response.clicked() && !button_pressed {
    let mode = Mode::of(ui.input(|input| input.modifiers));
    click_row(ui, props, mode, index);
    *selected = Some(index);
  }
  if response.middle_clicked() {
    // The whole selection when the row is part of one, else the row alone.
    let rows = select::middle_targets(&selected_rows(ui, props), index);
    out.commands.extend(queue_rows(view, &rows));
  }
  let env = menu::Env {
    palette,
    library: props.library,
  };
  let key = props.menu_key && *selected == Some(index);
  let liked = is_liked(&line, props);
  // A row under the sticky header must not open its menu from a press that lands on the header.
  let covered = pointer.is_some_and(|p| header.contains(p)) && !key && !menu::is_open(&response);
  if covered {
    return;
  }
  if let Some(chosen) = menu::show(&response, key, &env, || menu_for(ui, props, index, liked)) {
    out.commands.extend(chosen.commands);
    out.open.extend(chosen.open);
  }
}

/// What the menu of row `index` is for: the whole selection when the row is one of several
/// selected rows, else the row.
fn menu_for(ui: &Ui, props: &Props, index: usize, liked: bool) -> (Subject, Place) {
  let single =
    || menu_of(props.view, index, liked).unwrap_or_else(|| (Subject::default(), Place::Liked));
  let rows = selected_rows(ui, props);
  if rows.len() < 2 || !rows.contains(&index) {
    return single();
  }
  let members: Vec<menu::Member> = rows
    .iter()
    .filter_map(|&row| {
      let line = props.view.line(row)?;
      let (subject, place) = menu_of(props.view, row, is_liked(&line, props))?;
      let position = match place {
        Place::Playlist { position, .. } => position,
        _ => None,
      };
      Some(menu::Member {
        subject,
        position,
        removable: false,
      })
    })
    .collect();
  let (_, place) = single();
  (Subject::of_group(members), place)
}

/// What a row's menu is for, and where the row is listed.
pub fn menu_of(view: &CollectionView, index: usize, liked: bool) -> Option<(Subject, Place)> {
  let subject = if view.kind == Kind::Podcast {
    Subject::of_episode(view.episodes.get(index)?)
  } else if let Some(local) = view.local(index) {
    Subject::of_local_row(view.tracks.get(index)?, local)
  } else {
    Subject::of_track(view.tracks.get(index)?, liked)
  };
  let place = match view.kind {
    _ if view.from_search => Place::Search,
    Kind::Playlist => Place::Playlist {
      uri: view.key.clone(),
      editable: view.editable,
      position: view
        .positions
        .as_ref()
        .and_then(|at| at.get(index))
        .copied(),
    },
    Kind::Album => Place::Album(view.key.clone()),
    Kind::Liked => Place::Liked,
    Kind::Local => Place::Local,
    Kind::Artist => Place::Artist,
    Kind::Podcast => Place::Show,
  };
  Some((subject, place))
}

/// The row's track is among the liked songs (the engine's marks, or a snapshot's own).
fn is_liked(line: &Line, props: &Props) -> bool {
  line.id.is_some_and(|track| {
    props.liked.contains(track)
      || props
        .liked_in_page
        .is_some_and(|ids| ids.iter().any(|id| id == track))
  })
}

/// The row's buttons, right to left: the heart (always there when liked), then, while the
/// pointer is on the row, the queue, the playlist picker and the remove button. Returns whether
/// one was pressed.
#[allow(clippy::too_many_arguments)]
fn actions(
  ui: &mut Ui,
  palette: &Palette,
  view: &CollectionView,
  line: &Line,
  index: usize,
  id: Id,
  rect: Rect,
  t: f32,
  cols: &Cols,
  props: &Props,
  out: &mut Out,
) -> bool {
  let mut pressed = false;
  let mut child = ui.new_child(
    UiBuilder::new()
      .max_rect(rect)
      .layout(Layout::right_to_left(Align::Center)),
  );
  child.spacing_mut().item_spacing.x = 0.0;
  let spotify = is_spotify_track(line);
  let liked = is_liked(line, props);
  if spotify && (liked || t > 0.0) {
    child.scope(|ui| {
      ui.set_opacity(if liked { 1.0 } else { t });
      let (icon, tone) = if liked {
        (Icon::HeartFilled, Tone::Liked)
      } else {
        (Icon::Heart, Tone::Plain)
      };
      let button = IconButton::new(icon, ICON, 17.0, tone)
        .show(ui, palette, id.with("heart"))
        .on_hover_text(if liked {
          "Remove from Liked Songs"
        } else {
          "Save to Liked Songs"
        });
      if button.clicked() {
        out.commands.extend(like(view, index, liked));
        pressed = true;
      }
    });
  } else {
    child.allocate_space(vec2(ICON, ICON));
  }
  if cols.actions <= ICON {
    return pressed;
  }
  if t <= 0.0 {
    return pressed;
  }
  child.scope(|ui| {
    ui.set_opacity(t);
    let tip = "Add to queue · middle click";
    let button = IconButton::new(Icon::AddToQueue, ICON, 17.0, Tone::Plain)
      .show(ui, palette, id.with("queue"))
      .on_hover_text(tip);
    if button.clicked() {
      out.commands.extend(queue(view, index));
      pressed = true;
    }
    if may_join_playlist(view, index) && view.kind != Kind::Podcast {
      let button = IconButton::new(Icon::Folder, ICON, 17.0, Tone::Plain)
        .show(ui, palette, id.with("add"))
        .on_hover_text("Add to a playlist");
      if button.clicked() {
        out.add_to = Some((index, button.rect));
        pressed = true;
      }
    }
    if view.editable && (spotify || line.local.is_some()) {
      let button = IconButton::new(Icon::Minus, ICON, 17.0, Tone::Plain)
        .show(ui, palette, id.with("remove"))
        .on_hover_text("Remove from this playlist");
      if button.clicked() {
        out.commands.extend(remove(view, index));
        pressed = true;
      }
    }
  });
  pressed
}

/// The row's number, right aligned, each digit centred in a cell of its own width so the column
/// reads as a table whatever the font's digits measure.
fn paint_number(ui: &Ui, cell: Rect, number: usize, colour: Color32) {
  let mut right = cell.right();
  for digit in number.to_string().chars().rev() {
    let galley = ui
      .painter()
      .layout_no_wrap(digit.to_string(), style::regular(13.0), colour);
    let at = pos2(
      right - DIGIT / 2.0 - galley.size().x / 2.0,
      cell.center().y - galley.size().y / 2.0,
    );
    ui.painter().galley(at, galley, colour);
    right -= DIGIT;
  }
}

/// What a row's number slot shows. `playing` is `Some(moving)` on the playing row.
#[derive(Debug, Clone, Copy, PartialEq)]
enum NumberCell {
  /// Under the pointer: play, or pause on the playing row while it plays.
  Glyph(Icon),
  /// The playing row while it plays.
  Bars,
  /// The row's number, in the highlight colour on the playing row while it is paused.
  Number { lit: bool },
}

fn number_cell(playing: Option<bool>, hovered: bool) -> NumberCell {
  match (playing, hovered) {
    (Some(true), true) => NumberCell::Glyph(Icon::Pause),
    (_, true) => NumberCell::Glyph(Icon::Play),
    (Some(true), false) => NumberCell::Bars,
    (paused, false) => NumberCell::Number {
      lit: paused.is_some(),
    },
  }
}

/// `.eq`: three 3 point bars that rise and fall, only while playing (paused shows the number).
fn bars(ui: &Ui, palette: &Palette, cell: Rect) {
  let Some(wake) = bars_wake(ui.is_rect_visible(cell)) else {
    return;
  };
  let time = ui.input(|input| input.time) as f32;
  let height = 14.0;
  let right = cell.right();
  for n in 0..3 {
    let turn = (time / 1.4 + [0.0, -0.45 / 1.4, -0.9 / 1.4][n]).fract();
    let phase = 0.625 + 0.375 * (turn * std::f32::consts::TAU).cos();
    let x = right - 3.0 - n as f32 * 5.0;
    let bar = Rect::from_min_max(
      pos2(
        x - 3.0 + 3.0,
        cell.center().y + height / 2.0 - height * phase,
      ),
      pos2(x + 3.0, cell.center().y + height / 2.0),
    );
    ui.painter()
      .rect_filled(bar, CornerRadius::same(2), palette.highlight_text);
  }
  ui.ctx().request_repaint_after(wake);
}

/// The arrow a header cell shows: the sorted column's direction. The list in its default order
/// (`#` ascending) shows none, as Spotify's does.
fn sort_arrow(column: Column, sort: Sort) -> Option<Icon> {
  if sort.column != column || sort.is_original() {
    return None;
  }
  Some(if sort.ascending { Icon::Up } else { Icon::Down })
}

/// An artist's Popular is a short list of tracks, not a table to sort: no header row.
fn has_header(kind: Kind) -> bool {
  kind != Kind::Artist
}

/// The header's fill: the window gradient's colour at height `y` of a window `height` high.
fn head_fill(palette: &Palette, y: f32, height: f32) -> Color32 {
  let t = if height > 0.0 {
    (y / height).clamp(0.0, 1.0)
  } else {
    0.0
  };
  mix(palette.window_top, palette.window_bottom, t)
}

/// `.th`: the header's cells, the sorted one lit with its arrow.
fn head_row(ui: &mut Ui, palette: &Palette, props: &Props, cols: &Cols, rect: Rect, out: &mut Out) {
  // The page's own surface, not a darker bar (the mock's `color-mix(... #000)` stood out): the
  // gradient's colour where the header is, opaque so the rows scroll under it unseen.
  let screen = ui.ctx().content_rect().height();
  ui.painter().rect_filled(
    rect,
    CornerRadius::ZERO,
    head_fill(palette, rect.center().y, screen),
  );
  ui.painter().hline(
    rect.x_range(),
    rect.bottom() - 0.5,
    Stroke::new(1.0, Color32::from_white_alpha(20)),
  );
  // The whole bar takes the pointer (gaps included), registered after the rows so it is on top of
  // any row scrolled under the sticky header; the cells below sit above it.
  let bar = ui.interact(rect, props.id.with("head-bar"), Sense::click());
  if bar.secondary_clicked() {
    out.reset_sort = true;
  }
  let cells = cols.cells(rect);
  let headers = [
    (Column::Number, "#", cells.number, Align::Max),
    (Column::Title, "Title", cells.title, Align::Min),
    (Column::Time, "Time", cells.time, Align::Max),
  ];
  let album = cells.album.map(|cell| {
    let label = if props.view.kind == Kind::Podcast {
      "Description"
    } else {
      "Album"
    };
    (Column::Album, label, cell, Align::Min)
  });
  let added = cells
    .added
    .map(|cell| (Column::Added, "Added", cell, Align::Min));
  for (column, label, cell, align) in headers.into_iter().chain(album).chain(added) {
    // The whole cell clicks; the arrow sits after the label (before it, right aligned).
    let id = props.id.with(("head", label));
    let response = ui.interact(cell, id, Sense::click());
    if response.secondary_clicked() {
      out.reset_sort = true;
    }
    let lit = props.sort.column == column;
    let hover = ui
      .ctx()
      .animate_bool_with_time(id.with("hover"), response.hovered(), 0.12);
    let colour = mix(palette.text_2, palette.text, hover.max(f32::from(lit)));
    let font = style::regular(11.9);
    let galley = single_line(ui, label, font, colour, cell.width());
    let icon = sort_arrow(column, props.sort);
    let arrow = if icon.is_some() { 12.0 + 4.0 } else { 0.0 };
    // The "#" stays right aligned over the digits: its arrow goes before it, the others after.
    let before = column == Column::Number;
    let total = galley.size().x + arrow;
    let x = match align {
      Align::Max if before => cell.right() - galley.size().x,
      Align::Max => cell.right() - total,
      _ => cell.left(),
    };
    let y = cell.center().y - galley.size().y / 2.0;
    let galley_width = galley.size().x;
    ui.painter().galley(pos2(x, y), galley, colour);
    if let Some(icon) = icon {
      let centre = if before {
        x - 4.0 - 6.0
      } else {
        x + galley_width + 4.0 + 6.0
      };
      let at = Rect::from_center_size(pos2(centre, cell.center().y), vec2(12.0, 12.0));
      icon.paint(ui.painter(), at, palette.highlight_text);
    }
    if response.clicked() {
      out.sort = Some(column);
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::egui_ui::demo;
  use crate::egui_ui::model::CollectionView;

  fn playlist(rows: &[(&str, &str, &str, u64)]) -> CollectionView {
    let tracks = rows
      .iter()
      .enumerate()
      .map(|(n, (title, artist, album, ms))| {
        let mut track = demo::track(title, artist, n as u32 + 1);
        track.album = (*album).to_owned();
        track.duration_ms = *ms;
        track
      })
      .collect::<Vec<_>>();
    CollectionView {
      kind: Kind::Playlist,
      key: "spotify:playlist:p".into(),
      positions: Some((0..tracks.len()).map(|n| n + 100).collect()),
      editable: true,
      tracks,
      ..CollectionView::default()
    }
  }

  fn sample() -> CollectionView {
    playlist(&[
      ("Charlie", "Oku", "Low", 200_000),
      ("alpha", "Hush Parade", "High", 100_000),
      ("Bravo", "Oku", "Mid", 300_000),
    ])
  }

  fn only(commands: Vec<Command>) -> Action {
    match commands.as_slice() {
      [Command::Act(action)] => (**action).clone(),
      other => panic!("expected one action, got {other:?}"),
    }
  }

  #[test]
  fn the_header_takes_the_pages_surface_colour_not_a_darker_bar() {
    let palette = Palette::NEUTRAL;
    assert_eq!(head_fill(&palette, 0.0, 800.0), palette.window_top);
    assert_eq!(head_fill(&palette, 800.0, 800.0), palette.window_bottom);
    assert_ne!(head_fill(&palette, 100.0, 800.0), palette.header);
    let mid = head_fill(&palette, 400.0, 800.0);
    assert!(mid.r() >= palette.window_bottom.r().min(palette.window_top.r()));
    assert_eq!(head_fill(&palette, 5.0, 0.0), palette.window_top);
  }

  #[test]
  fn the_hash_header_shows_no_arrow_in_the_default_order_and_the_others_show_the_sorted_one() {
    let by = |column, ascending| Sort { column, ascending };
    assert_eq!(sort_arrow(Column::Number, Sort::default()), None);
    assert_eq!(
      sort_arrow(Column::Number, by(Column::Number, false)),
      Some(Icon::Down)
    );
    assert_eq!(
      sort_arrow(Column::Title, by(Column::Title, true)),
      Some(Icon::Up)
    );
    assert_eq!(sort_arrow(Column::Time, by(Column::Title, true)), None);
    assert_eq!(sort_arrow(Column::Title, Sort::default()), None);
  }

  #[test]
  fn the_playing_bars_ask_for_a_frame_at_most_every_100_ms_and_a_paused_row_for_none() {
    let view = sample();
    let uri = view.tracks[0].uri.clone().unwrap();
    let mut rig = Rig::new();
    // Let the first frames (layout, fades) pass, then look at what a settled frame asks.
    for _ in 0..5 {
      rig.frame(&view, Some((&uri, true)), vec![]);
    }
    assert!(
      (std::time::Duration::from_millis(100)..std::time::Duration::from_secs(1))
        .contains(&rig.repaint_delay),
      "playing bars repaint after {:?}",
      rig.repaint_delay
    );
    for _ in 0..5 {
      rig.frame(&view, Some((&uri, false)), vec![]);
    }
    assert_eq!(rig.repaint_delay, std::time::Duration::MAX);
  }

  #[test]
  fn bars_scrolled_out_of_view_ask_for_no_frame() {
    assert_eq!(bars_wake(true), Some(BARS_FRAME));
    assert_eq!(bars_wake(false), None);
  }

  #[test]
  fn a_paused_playing_row_shows_its_number_lit_and_only_a_playing_one_shows_the_bars() {
    assert_eq!(number_cell(Some(true), false), NumberCell::Bars);
    assert_eq!(
      number_cell(Some(false), false),
      NumberCell::Number { lit: true }
    );
    assert_eq!(number_cell(None, false), NumberCell::Number { lit: false });
    // Under the pointer nothing changes: pause while playing, play otherwise.
    assert_eq!(
      number_cell(Some(true), true),
      NumberCell::Glyph(Icon::Pause)
    );
    assert_eq!(
      number_cell(Some(false), true),
      NumberCell::Glyph(Icon::Play)
    );
    assert_eq!(number_cell(None, true), NumberCell::Glyph(Icon::Play));
  }

  #[test]
  fn an_artists_popular_list_has_no_header_row_so_its_first_row_starts_at_the_top() {
    assert!(has_header(Kind::Playlist) && has_header(Kind::Album) && has_header(Kind::Liked));
    assert!(!has_header(Kind::Artist));
    let mut view = sample();
    view.kind = Kind::Artist;
    view.key = "artist".into();
    let mut rig = Rig::new();
    // The middle of row 1's number slot, with no header above the rows.
    let width = number_width(view.len());
    let at = pos2(PAD + width / 2.0, ROW + ROW / 2.0);
    let out = rig.click(&view, None, at);
    assert_eq!(out.play, Some(1));
  }

  #[test]
  fn sorting_by_a_column_orders_the_rows_and_a_second_click_reverses_them() {
    let view = sample();
    let by = |column, ascending| order(&view, Sort { column, ascending }, "", &[]);
    assert_eq!(by(Column::Number, true), [0, 1, 2]);
    assert_eq!(by(Column::Number, false), [2, 1, 0]);
    // Case does not matter: alpha, Bravo, Charlie.
    assert_eq!(by(Column::Title, true), [1, 2, 0]);
    assert_eq!(by(Column::Album, true), [1, 0, 2]);
    assert_eq!(by(Column::Time, false), [2, 0, 1]);
    let clicked = Sort::default().clicked(Column::Title);
    assert_eq!((clicked.column, clicked.ascending), (Column::Title, true));
    assert!(!clicked.clicked(Column::Title).ascending);
    assert!(Sort::default().is_original() && !clicked.is_original());
  }

  #[test]
  fn filtering_keeps_the_rows_holding_every_word_in_the_title_artists_or_album() {
    let view = sample();
    let shown = |query| order(&view, Sort::default(), query, &[]);
    assert_eq!(shown(""), [0, 1, 2]);
    assert_eq!(shown("OKU"), [0, 2]);
    assert_eq!(shown("oku mid"), [2]);
    assert_eq!(shown("hush  high"), [1]);
    assert!(shown("nothing like it").is_empty());
    // Filtering and sorting compose.
    let by_time = Sort {
      column: Column::Time,
      ascending: false,
    };
    assert_eq!(order(&view, by_time, "oku", &[]), [2, 0]);
  }

  #[test]
  fn double_clicking_a_row_of_an_untouched_playlist_plays_it_inside_its_context() {
    let view = sample();
    let shown = order(&view, Sort::default(), "", &[]);
    let track = view.tracks[1].uri.clone().unwrap();
    assert_eq!(
      only(play(&view, &shown, 1, false, Sort::default())),
      Action::PlayTrackInContext {
        context: "spotify:playlist:p".into(),
        track
      }
    );
  }

  #[test]
  fn the_sort_becomes_spotifys_sorting_criteria() {
    let sort = |column, ascending| sort_criteria(Sort { column, ascending });
    assert_eq!(sort(Column::Added, false).as_deref(), Some("added_at DESC"));
    assert_eq!(sort(Column::Added, true).as_deref(), Some("added_at"));
    assert_eq!(
      sort(Column::Album, false).as_deref(),
      Some("album_title DESC")
    );
    assert_eq!(sort(Column::Title, true).as_deref(), Some("title"));
    assert_eq!(sort(Column::Time, true), None);
    assert_eq!(sort_criteria(Sort::default()), None);
  }

  #[test]
  fn a_sorted_or_filtered_list_plays_the_uris_in_the_order_shown_from_the_row() {
    let view = sample();
    let shown = order(
      &view,
      Sort {
        column: Column::Title,
        ascending: true,
      },
      "",
      &[],
    );
    let uris: Vec<String> = shown
      .iter()
      .map(|&i| view.tracks[i].uri.clone().unwrap())
      .collect();
    let start = sorted_start(play(
      &view,
      &shown,
      2,
      true,
      Sort {
        column: Column::Title,
        ascending: true,
      },
    ));
    assert_eq!(start.context.as_deref(), Some("spotify:playlist:p"));
    assert_eq!(uris_of_start(&start), uris);
    assert_eq!(start.offset, 2);
    assert_eq!(start.sort.as_deref(), Some("title"));
    // An artist's top tracks and the liked songs have no context to play inside.
    let liked = CollectionView {
      kind: Kind::Liked,
      key: "liked".into(),
      ..sample()
    };
    let start = sorted_start(play(&liked, &[0, 1, 2], 0, false, Sort::default()));
    assert_eq!((start.context, start.offset), (None, 0));
  }

  /// The one start a play sends: the engine's sorted session.
  fn sorted_start(commands: Vec<Command>) -> SortedStart {
    match commands.as_slice() {
      [Command::Call(Call::PlaySorted(start))] => start.clone(),
      other => panic!("expected a sorted start, got {other:?}"),
    }
  }

  fn uris_of_start(start: &SortedStart) -> Vec<String> {
    start
      .tracks
      .iter()
      .map(|track| track.uri.clone().unwrap_or_default())
      .collect()
  }

  /// A playlist with ties in every column, a local row with no file (it has no uri, so it is
  /// drawn grey and is not played) and rows with no added date.
  fn tied() -> (CollectionView, Vec<Option<&'static str>>) {
    let mut view = playlist(&[
      ("Same", "a", "Album B", 200_000),
      ("same", "b", "album b", 100_000),
      ("Ärger", "c", "Album A", 200_000),
      ("Local one", "d", "Album A", 150_000),
      ("Zulu", "e", "Album C", 100_000),
      ("alpha", "f", "Album B", 300_000),
    ]);
    view.tracks[3].uri = None;
    view.tracks[3].id = None;
    view.locals = vec![
      None,
      None,
      None,
      Some(crate::egui_ui::model::LocalRow::unmatched(
        "spotify:local:d:Album A:Local one:150".into(),
        crate::egui_ui::model::LocalWhy::NotFound,
      )),
      None,
      None,
    ];
    // Songs added together share a stamp; two rows have none (not read yet).
    let added = vec![
      Some("2024-01-01T00:00:00Z"),
      Some("2024-01-01T00:00:00Z"),
      None,
      Some("2023-05-01T00:00:00Z"),
      Some("2024-01-01T00:00:00Z"),
      None,
    ];
    (view, added)
  }

  #[test]
  fn for_every_sort_and_direction_the_played_order_is_the_shown_order_from_every_row() {
    let (view, added) = tied();
    let columns = [
      Column::Number,
      Column::Title,
      Column::Album,
      Column::Added,
      Column::Time,
    ];
    for column in columns {
      for ascending in [true, false] {
        for filter in ["", "album"] {
          let sort = Sort { column, ascending };
          let shown = order(&view, sort, filter, &added);
          let drawn: Vec<String> = shown
            .iter()
            .filter_map(|&i| view.line(i)?.uri.map(str::to_owned))
            .collect();
          let reordered = !sort.is_original() || !filter.is_empty();
          for at in 0..shown.len() {
            let commands = play(&view, &shown, at, reordered, sort);
            let Some(uri) = view.line(shown[at]).and_then(|l| l.uri.map(str::to_owned)) else {
              // The grey local row sends a notice and plays nothing.
              assert!(commands
                .iter()
                .all(|c| !matches!(c, Command::Call(Call::PlaySorted(_)))));
              continue;
            };
            if !reordered {
              // The playlist's own order is the context's: it plays inside it.
              assert!(matches!(
                only(commands),
                Action::PlayTrackInContext { track, .. } if track == uri
              ));
              continue;
            }
            let start = sorted_start(commands);
            let what = format!("{column:?} ascending={ascending} filter={filter:?} at={at}");
            assert_eq!(uris_of_start(&start), drawn, "{what}");
            assert_eq!(uris_of_start(&start)[start.offset], uri, "{what}");
          }
        }
      }
    }
  }

  #[test]
  fn under_control_every_list_plays_as_shown_its_own_order_too_and_says_so() {
    let (view, added) = tied();
    set_controls(true);
    for column in [
      Column::Number,
      Column::Title,
      Column::Album,
      Column::Added,
      Column::Time,
    ] {
      for ascending in [true, false] {
        let sort = Sort { column, ascending };
        let shown = order(&view, sort, "", &added);
        let drawn: Vec<String> = shown
          .iter()
          .filter_map(|&i| view.line(i)?.uri.map(str::to_owned))
          .collect();
        let reordered = !sort.is_original();
        for at in (0..shown.len()).filter(|&at| view.line(shown[at]).unwrap().uri.is_some()) {
          let start = sorted_start(play(&view, &shown, at, reordered, sort));
          assert!(start.controlled);
          assert_eq!(uris_of_start(&start), drawn, "{column:?} {ascending} {at}");
        }
        // The Play button too, the list's own order included.
        let start = sorted_start(super::super::collection::play_shown(
          &view, &shown, sort, false, false,
        ));
        assert_eq!(uris_of_start(&start), drawn);
        assert_eq!(start.offset, 0);
      }
    }
    set_controls(false);
  }

  #[test]
  fn the_play_button_of_a_sorted_table_plays_the_shown_order_from_its_first_row() {
    let (view, added) = tied();
    for column in [Column::Title, Column::Album, Column::Added, Column::Time] {
      for ascending in [true, false] {
        let sort = Sort { column, ascending };
        let shown = order(&view, sort, "", &added);
        let drawn: Vec<String> = shown
          .iter()
          .filter_map(|&i| view.line(i)?.uri.map(str::to_owned))
          .collect();
        let start = sorted_start(super::super::collection::play_shown(
          &view, &shown, sort, false, false,
        ));
        assert_eq!(uris_of_start(&start), drawn, "{column:?} {ascending}");
        assert_eq!(uris_of_start(&start)[start.offset], drawn[0]);
      }
    }
    // In the playlist's own order the button plays the context, as before.
    let own = order(&view, Sort::default(), "", &added);
    assert!(matches!(
      only(super::super::collection::play_shown(
        &view,
        &own,
        Sort::default(),
        false,
        false
      )),
      Action::PlayContext { .. }
    ));
  }

  fn five() -> CollectionView {
    let mut view = playlist(&[
      ("a", "x", "m", 1),
      ("b", "x", "m", 1),
      ("c", "x", "m", 1),
      ("d", "x", "m", 1),
      ("e", "x", "m", 1),
    ]);
    view.positions = Some((0..5).collect());
    view
  }

  /// A playlist whose places 1 and 4 hold an episode and a song Spotify no longer has: neither
  /// is a row. Rows a b c d sit at places 0 2 3 5.
  fn with_hidden() -> CollectionView {
    let mut view = five();
    view.tracks.truncate(4);
    view.positions = Some(vec![0, 2, 3, 5]);
    view.total = 4;
    view
  }

  /// Runs the moves on Spotify's side: six items, the two hidden ones `None`.
  fn spotify_after(view: &CollectionView, calls: &[Call]) -> Vec<Option<String>> {
    let uri = |row: usize| view.tracks[row].uri.clone();
    let mut list = vec![uri(0), None, uri(1), uri(2), None, uri(3)];
    for call in calls {
      let (first, from, count, before) = move_of(call);
      assert_eq!(list[from], Some(first), "the guard matches");
      edit::move_block(&mut list, from, count, before);
    }
    list
  }

  #[test]
  fn a_drop_lands_where_the_line_was_drawn_in_a_playlist_with_hidden_items() {
    let view = with_hidden();
    for (rows, gap, want) in [
      (&[0][..], 3, [1, 2, 0, 3]),
      (&[3][..], 1, [0, 3, 1, 2]),
      (&[1, 2][..], 0, [1, 2, 0, 3]),
      (&[0, 1][..], 4, [2, 3, 0, 1]),
      (&[0, 2][..], 4, [1, 3, 0, 2]),
      (&[1, 3][..], 0, [1, 3, 0, 2]),
    ] {
      let calls = move_calls(&view, rows, gap);
      let after = spotify_after(&view, &calls);
      let rows_after: Vec<String> = after.iter().flatten().cloned().collect();
      let want: Vec<String> = want
        .iter()
        .map(|&row: &usize| view.tracks[row].uri.clone().unwrap())
        .collect();
      assert_eq!(rows_after, want, "{rows:?} to {gap}");
      // The window's own copy agrees, its places included.
      let mut shown = view.clone();
      for call in &calls {
        let (_, from, count, before) = move_of(call);
        edit::apply_move(&mut shown, from, count, before);
      }
      assert_eq!(uris_of(&shown), want);
      for (row, place) in shown.positions.as_ref().unwrap().iter().enumerate() {
        assert_eq!(after[*place], shown.tracks[row].uri, "{rows:?} to {gap}");
      }
    }
  }

  #[test]
  fn a_row_is_followed_by_its_song_and_never_to_another_copy() {
    let view = five();
    let mut moved = view.clone();
    edit::move_block(&mut moved.tracks, 0, 1, 4);
    let to = follow(&view, &moved);
    assert_eq!(
      (0..5).map(to).collect::<Vec<_>>(),
      [3, 0, 1, 2, 4].map(Some)
    );
    // Two copies of "a", at 0 and 4.
    let mut twice = view.clone();
    twice.tracks[4] = twice.tracks[0].clone();
    let mut fewer = twice.clone();
    fewer.tracks.remove(0);
    fewer.positions = None;
    assert_eq!(
      follow(&twice, &fewer)(4),
      None,
      "which copy went is unknown"
    );
    assert_eq!(follow(&twice, &fewer)(1), Some(0));
    let mut swapped = twice.clone();
    edit::move_block(&mut swapped.tracks, 1, 1, 0);
    assert_eq!(follow(&twice, &swapped)(4), Some(4), "the second stays it");
    assert_eq!(follow(&twice, &swapped)(0), Some(1));
  }

  fn move_of(call: &Call) -> (String, usize, usize, usize) {
    match call {
      Call::MovePlaylistItems {
        first_uri,
        from,
        count,
        insert_before,
        ..
      } => (first_uri.clone(), *from, *count, *insert_before),
      other => panic!("not a move: {other:?}"),
    }
  }

  #[test]
  fn the_gap_under_the_pointer_is_the_nearest_line_between_rows() {
    assert_eq!(gap_at(0.0, 0.0, 5), 0);
    assert_eq!(gap_at(ROW * 0.4, 0.0, 5), 0);
    assert_eq!(gap_at(ROW * 0.6, 0.0, 5), 1);
    assert_eq!(gap_at(ROW * 1.6, 0.0, 5), 2);
    assert_eq!(gap_at(ROW * 99.0, 0.0, 5), 5);
    assert_eq!(gap_at(-30.0, 0.0, 5), 0);
  }

  #[test]
  fn a_block_of_neighbouring_rows_moves_in_one_call_with_the_guard_of_its_first_row() {
    let view = five();
    let calls = move_calls(&view, &[0, 1], 4);
    assert_eq!(calls.len(), 1);
    let (uri, from, count, before) = move_of(&calls[0]);
    assert_eq!(uri, view.tracks[0].uri.clone().unwrap());
    assert_eq!((from, count, before), (0, 1 + 1, 4));
  }

  #[test]
  fn scattered_rows_move_one_by_one_each_valid_after_the_previous_and_guarded_by_its_row() {
    let view = five();
    // b and d to the top: d is the later one, so the planner moves each to its place in turn.
    let calls = move_calls(&view, &[1, 3], 0);
    let steps: Vec<_> = calls.iter().map(move_of).collect();
    assert_eq!(steps.len(), 2);
    let mut order: Vec<usize> = (0..5).collect();
    for (uri, from, count, before) in &steps {
      assert_eq!(*count, 1);
      assert_eq!(view.tracks[order[*from]].uri.as_deref(), Some(uri.as_str()));
      let at = if before > from { before - 1 } else { *before };
      let moved = order.remove(*from);
      order.insert(at, moved);
    }
    assert_eq!(order, vec![1, 3, 0, 2, 4]);
  }

  #[test]
  fn a_drop_that_changes_nothing_sends_nothing() {
    let view = five();
    assert!(move_calls(&view, &[2], 2).is_empty());
    assert!(move_calls(&view, &[2], 3).is_empty());
    assert!(move_calls(&view, &[7], 0).is_empty());
  }

  #[test]
  fn a_middle_click_on_selected_rows_queues_all_of_them_in_order() {
    let view = sample();
    let command = queue_rows(&view, &[0, 2]);
    assert_eq!(
      command,
      vec![queue(&view, 0).unwrap(), queue(&view, 2).unwrap()]
    );
    assert!(queue_rows(&view, &[]).is_empty());
  }

  #[test]
  fn a_middle_click_or_the_queue_button_queues_the_track_and_an_episode_by_its_uri() {
    let view = sample();
    assert_eq!(
      only(vec![queue(&view, 0).unwrap()]),
      Action::QueueTrack(view.tracks[0].clone())
    );
    let show = CollectionView {
      kind: Kind::Podcast,
      episodes: vec![crate::core::plugin_api::EpisodeInfo {
        id: None,
        uri: Some("spotify:episode:e".into()),
        name: "Ep".into(),
        duration_ms: 1,
        show_name: String::new(),
        description: String::new(),
        release_date: String::new(),
        is_playable: true,
        resume_point: None,
        image_url: None,
      }],
      ..CollectionView::default()
    };
    assert_eq!(
      only(vec![queue(&show, 0).unwrap()]),
      Action::AddToQueue("spotify:episode:e".into())
    );
  }

  #[test]
  fn the_heart_saves_the_track_and_adding_names_the_playlist_and_the_track() {
    let view = sample();
    let uri = view.tracks[2].uri.clone().unwrap();
    assert_eq!(
      [
        like(&view, 2, false).unwrap(),
        like(&view, 2, true).unwrap()
      ],
      [true, false].map(|liked| Command::Call(Call::SetLiked {
        uris: vec![uri.clone()],
        liked,
      })),
      "the heart does the opposite of what the row shows"
    );
    assert_eq!(
      only(vec![
        add_to_playlist(&view, 2, "spotify:playlist:other").unwrap()
      ]),
      Action::AddTrackToPlaylist {
        playlist: "spotify:playlist:other".into(),
        track: uri
      }
    );
  }

  #[test]
  fn removing_sends_the_tracks_position_in_the_playlist_and_only_from_an_editable_one() {
    let mut view = sample();
    let uri = view.tracks[1].uri.clone().unwrap();
    assert_eq!(
      only(remove(&view, 1)),
      Action::RemoveTrackFromPlaylist {
        playlist: "spotify:playlist:p".into(),
        track: uri,
        position: 101
      }
    );
    view.editable = false;
    assert!(remove(&view, 1).is_empty());
  }

  #[test]
  fn creating_a_playlist_sends_its_trimmed_name_and_no_tracks() {
    assert_eq!(
      only(
        crate::egui_ui::pages::create_playlist("  Road mix ")
          .into_iter()
          .collect()
      ),
      Action::CreatePlaylist {
        name: "Road mix".into(),
        track_uris: Vec::new()
      }
    );
    assert!(crate::egui_ui::pages::create_playlist("   ").is_none());
  }

  #[test]
  fn durations_read_as_minutes_and_seconds_and_hours_from_an_hour_up() {
    assert_eq!(duration_text(222_000), "3:42");
    assert_eq!(duration_text(3_723_000), "1:02:03");
    assert_eq!(duration_text(0), "0:00");
  }

  fn at(stamp: &str) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_rfc3339(stamp)
      .unwrap()
      .with_timezone(&chrono::Utc)
  }

  #[test]
  fn an_added_date_is_relative_for_a_month_and_a_short_date_after() {
    let now = at("2026-11-28T12:00:00Z");
    assert_eq!(added_text("2026-11-28T03:00:00Z", now), "today");
    assert_eq!(added_text("2026-11-27T23:59:00Z", now), "yesterday");
    assert_eq!(added_text("2026-11-25T08:00:00Z", now), "3 days ago");
    assert_eq!(added_text("2026-11-14T08:00:00Z", now), "2 weeks ago");
    assert_eq!(added_text("2026-10-29T08:00:00Z", now), "4 weeks ago");
    assert_eq!(added_text("2026-10-20T08:00:00Z", now), "20 Oct 2026");
    assert_eq!(added_text("2019-03-05T08:00:00Z", now), "5 Mar 2019");
    assert_eq!(added_text("not a date", now), "");
    // A stamp from the future (a skewed clock) reads as today, not as a negative age.
    assert_eq!(added_text("2026-12-01T08:00:00Z", now), "today");
  }

  fn dated(key: &str, positions: &[usize]) -> (CollectionView, InfoView) {
    let mut view = playlist(&[("a", "x", "y", 1), ("b", "x", "y", 1), ("c", "x", "y", 1)]);
    view.key = key.to_owned();
    view.positions = Some(positions.to_vec());
    let info = InfoView {
      added_for: Some(key.to_owned()),
      added: [
        (0, "2024-01-01T00:00:00Z".to_owned()),
        (5, "2022-01-01T00:00:00Z".to_owned()),
      ]
      .into_iter()
      .collect(),
      ..InfoView::default()
    };
    (view, info)
  }

  #[test]
  fn the_dates_follow_each_rows_position_and_belong_to_that_playlist_only() {
    let (view, info) = dated("spotify:playlist:p", &[5, 0, 9]);
    assert_eq!(
      added_dates(&view, &info),
      [
        Some("2022-01-01T00:00:00Z"),
        Some("2024-01-01T00:00:00Z"),
        None
      ]
    );
    let other = InfoView {
      added_for: Some("spotify:playlist:q".into()),
      ..info.clone()
    };
    assert!(
      added_dates(&view, &other).is_empty(),
      "another playlist's dates"
    );
    let (view, _) = dated("spotify:playlist:p", &[7, 8, 9]);
    assert!(added_dates(&view, &info).is_empty(), "no row has a date");
    let mut album = view.clone();
    album.kind = Kind::Album;
    assert!(added_dates(&album, &info).is_empty());
  }

  #[test]
  fn sorting_by_added_puts_the_oldest_first_and_rows_without_a_date_last() {
    let (view, info) = dated("spotify:playlist:p", &[5, 0, 9]);
    let added = added_dates(&view, &info);
    let by = |ascending| {
      order(
        &view,
        Sort {
          column: Column::Added,
          ascending,
        },
        "",
        &added,
      )
    };
    assert_eq!(by(true), [0, 1, 2]);
    assert_eq!(by(false), [2, 1, 0]);
  }

  #[test]
  fn the_added_column_needs_a_wide_table_and_known_dates_and_the_title_gives_up_room() {
    let row = |w: f32| Rect::from_min_size(pos2(0.0, 0.0), vec2(w, ROW));
    assert!(Cols::new(900.0, true, 3, 99)
      .with_added(900.0, true)
      .cells(row(900.0))
      .added
      .is_some());
    assert!(Cols::new(900.0, true, 3, 99)
      .with_added(900.0, false)
      .cells(row(900.0))
      .added
      .is_none());
    assert!(Cols::new(700.0, true, 3, 99)
      .with_added(700.0, true)
      .cells(row(700.0))
      .added
      .is_none());
    let with = Cols::new(900.0, true, 3, 99)
      .with_added(900.0, true)
      .cells(row(900.0));
    let without = Cols::new(900.0, true, 3, 99).cells(row(900.0));
    assert!(with.title.width() < without.title.width());
    let (album, added) = (with.album.unwrap(), with.added.unwrap());
    assert!(album.right() <= added.left() && added.right() <= with.time.left());
  }

  #[test]
  fn the_album_column_goes_when_the_table_is_narrow_and_the_title_takes_its_room() {
    let row = Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, ROW));
    let wide = Cols::new(900.0, true, 3, 99).cells(row);
    assert!(wide.album.is_some());
    let narrow =
      Cols::new(500.0, true, 3, 99).cells(Rect::from_min_size(pos2(0.0, 0.0), vec2(500.0, ROW)));
    assert!(narrow.album.is_none());
    assert!(narrow.title.width() > 250.0);
    // Number, title, album, time and actions never overlap.
    let (title, album) = (wide.title, wide.album.unwrap());
    assert!(wide.number.right() <= title.left());
    assert!(title.right() <= album.left());
    assert!(album.right() <= wide.time.left());
    assert!(wide.time.right() <= wide.actions.left());
  }

  #[test]
  fn the_number_column_is_sized_from_the_row_count_and_never_shifts_within_a_list() {
    let width = number_width;
    assert_eq!(width(9), width(99));
    assert!(width(999) > width(99));
    assert!(width(1000) > width(999));
    // Room for the digits and, always, for the play triangle.
    for rows in [1, 9, 99, 999, 1000, 99_999] {
      assert!(width(rows) >= rows.to_string().len() as f32 * DIGIT && width(rows) >= PLAY);
    }
    let cols = Cols::new(900.0, true, 3, 1000);
    assert_eq!(cols.number, width(1000));
  }

  #[test]
  fn an_album_row_shows_its_track_number_and_other_rows_their_place_in_the_list() {
    let mut album = sample();
    album.kind = Kind::Album;
    album.tracks[1].track_number = 7;
    assert_eq!(row_number(&album, 1, 0), 7);
    // No track number known: the position.
    album.tracks[2].track_number = 0;
    assert_eq!(row_number(&album, 2, 5), 6);
    let playlist = sample();
    assert_eq!(row_number(&playlist, 1, 0), 1);
    let mut liked = sample();
    liked.kind = Kind::Liked;
    assert_eq!(row_number(&liked, 1, 4), 5);
  }

  #[test]
  fn at_360_wide_every_column_including_time_ends_inside_the_row() {
    for rows in [9, 240, 1000] {
      let row = Rect::from_min_size(pos2(0.0, 0.0), vec2(320.0, ROW));
      let cells = Cols::new(320.0, true, 4, rows).cells(row);
      assert!(cells.album.is_none());
      assert!(cells.time.right() <= row.right() && cells.actions.right() <= row.right());
      assert!(cells.title.width() > 100.0, "{}", cells.title.width());
      assert!(cells.number.right() <= cells.title.left());
    }
  }

  /// One frame of the table in a headless context, for the pointer tests.
  struct Rig {
    ctx: egui::Context,
    time: f64,
    selected: Option<usize>,
    /// The keys held, as the window's input reports them.
    modifiers: egui::Modifiers,
    /// The keys the window was last told about.
    reported: egui::Modifiers,
    /// How soon the last frame asked to be drawn again.
    repaint_delay: std::time::Duration,
    /// Whether the table is an own playlist in its own order (rows can be dragged to a line).
    reorder: bool,
    /// The top of the visible area: below 0 the table is scrolled and the header sticks there.
    clip_top: f32,
  }

  impl Rig {
    fn new() -> Rig {
      let ctx = egui::Context::default();
      style::install(&ctx);
      Rig {
        ctx,
        time: 1.0,
        selected: None,
        modifiers: egui::Modifiers::NONE,
        reported: egui::Modifiers::NONE,
        repaint_delay: std::time::Duration::MAX,
        reorder: false,
        clip_top: 0.0,
      }
    }

    fn frame(
      &mut self,
      view: &CollectionView,
      playing: Option<(&str, bool)>,
      events: Vec<egui::Event>,
    ) -> Out {
      self.time += 0.1;
      let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 600.0))),
        time: Some(self.time),
        events: std::iter::once(egui::Event::ModifiersChanged(self.modifiers))
          .filter(|_| std::mem::replace(&mut self.reported, self.modifiers) != self.modifiers)
          .chain(events)
          .collect(),
        ..Default::default()
      };
      let shown: Vec<usize> = (0..view.len()).collect();
      let liked = HashSet::new();
      let library = LibraryView::default();
      let selected = &mut self.selected;
      let mut out = Out::default();
      let clip_top = self.clip_top;
      let mut output = self.ctx.run_ui(input, |ui| {
        let mut clip = ui.clip_rect();
        clip.min.y = clip_top;
        ui.set_clip_rect(clip);
        let props = Props {
          added: &[],
          view,
          shown: &shown,
          sort: Sort::default(),
          liked: &liked,
          playing,
          liked_in_page: None,
          keep: None,
          library: &library,
          id: Id::unique("test-table"),
          menu_key: false,
          select_all: false,
          keys: &[],
          reorder: self.reorder,
        };
        out = show(ui, &Palette::NEUTRAL, &Covers::off(), &props, selected);
      });
      output.textures_delta.clear();
      self.repaint_delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
      out
    }

    /// A click of `button` at `at`: the pointer arrives, then goes down and up.
    fn press(
      &mut self,
      view: &CollectionView,
      at: egui::Pos2,
      button: egui::PointerButton,
    ) -> Vec<Out> {
      let event = |pressed| egui::Event::PointerButton {
        pos: at,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
      };
      vec![
        self.frame(view, None, vec![egui::Event::PointerMoved(at)]),
        self.frame(view, None, vec![event(true)]),
        self.frame(view, None, vec![event(false)]),
      ]
    }

    /// A click at `at`: the pointer arrives, then goes down and up.
    fn click(
      &mut self,
      view: &CollectionView,
      playing: Option<(&str, bool)>,
      at: egui::Pos2,
    ) -> Out {
      let button = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
      };
      self.frame(view, playing, vec![egui::Event::PointerMoved(at)]);
      self.frame(view, playing, vec![button(true)]);
      self.frame(view, playing, vec![button(false)])
    }
  }

  /// The middle of row `at`'s number slot (the table starts at the origin, under its header).
  fn slot(view: &CollectionView, at: usize) -> egui::Pos2 {
    let width = number_width(view.len());
    pos2(PAD + width / 2.0, HEAD + at as f32 * ROW + ROW / 2.0)
  }

  #[test]
  fn a_click_on_the_hover_play_slot_plays_that_row_as_a_double_click_would() {
    let view = sample();
    let mut rig = Rig::new();
    let out = rig.click(&view, None, slot(&view, 1));
    assert_eq!(out.play, Some(1));
    assert!(out.commands.is_empty());
    let shown = [0, 1, 2];
    assert_eq!(
      only(play(&view, &shown, 1, false, Sort::default())),
      Action::PlayTrackInContext {
        context: "spotify:playlist:p".into(),
        track: view.tracks[1].uri.clone().unwrap()
      }
    );
  }

  #[test]
  fn the_slot_of_the_playing_row_toggles_playback_instead_of_restarting_it() {
    let view = sample();
    let uri = view.tracks[0].uri.clone().unwrap();
    for moving in [true, false] {
      let mut rig = Rig::new();
      let out = rig.click(&view, Some((&uri, moving)), slot(&view, 0));
      assert_eq!(out.play, None);
      assert_eq!(only(out.commands), Action::TogglePlayback);
    }
  }

  #[test]
  fn a_row_menu_knows_its_place_and_its_removal_position() {
    let view = sample();
    let (subject, place) = menu_of(&view, 1, true).unwrap();
    assert!(subject.liked);
    assert_eq!(
      place,
      Place::Playlist {
        uri: "spotify:playlist:p".into(),
        editable: true,
        position: Some(101)
      }
    );
    let album = CollectionView {
      kind: Kind::Album,
      key: "alb".into(),
      ..sample()
    };
    assert_eq!(
      menu_of(&album, 0, false).unwrap().1,
      Place::Album("alb".into())
    );
    assert!(menu_of(&view, 9, false).is_none());
  }

  fn header_asks_reset(rig: &mut Rig, view: &CollectionView, at: egui::Pos2) -> bool {
    rig
      .press(view, at, egui::PointerButton::Secondary)
      .iter()
      .any(|out| out.reset_sort)
  }

  #[test]
  fn a_right_click_anywhere_on_the_header_bar_resets_the_sort_and_one_on_a_row_does_not() {
    let view = sample();
    let mut rig = Rig::new();
    let on_title = pos2(title_of(&view, 0).x, HEAD / 2.0);
    // The left padding is no label's cell: a gap of the bar.
    let on_gap = pos2(PAD / 2.0, HEAD / 2.0);
    assert!(header_asks_reset(&mut rig, &view, on_title));
    assert!(header_asks_reset(&mut rig, &view, on_gap));
    assert!(!Sort::default().clicked(Column::Title).is_original());
    assert!(!header_asks_reset(&mut rig, &view, title_of(&view, 1)));
  }

  #[test]
  fn a_click_on_the_header_over_scrolled_rows_reaches_no_row() {
    let view = long();
    let mut rig = Rig::new();
    // Scrolled four rows down: the sticky header sits at the clip top, over row 3 and 4.
    rig.clip_top = HEAD + 3.5 * ROW;
    let sticky = rig.clip_top;
    for at in [
      pos2(title_of(&view, 0).x, sticky + HEAD / 2.0),
      pos2(PAD / 2.0, sticky + HEAD / 2.0),
      pos2(PAD + number_width(view.len()) / 2.0, sticky + HEAD / 2.0),
    ] {
      for button in [egui::PointerButton::Primary, egui::PointerButton::Secondary] {
        for out in rig.press(&view, at, button) {
          assert!(out.commands.is_empty() && out.play.is_none() && out.open.is_empty());
        }
        assert_eq!(rig.selected, None, "{at:?} {button:?} touched a row");
        assert!(
          !egui::Popup::is_any_open(&rig.ctx),
          "{at:?} {button:?} opened a row menu"
        );
      }
    }
  }

  /// The title cell of row `at` (a click there selects; the number slot plays).
  fn title_of(view: &CollectionView, at: usize) -> egui::Pos2 {
    pos2(
      PAD + number_width(view.len()) + GAP + 60.0,
      HEAD + at as f32 * ROW + ROW / 2.0,
    )
  }

  fn click_with(
    rig: &mut Rig,
    view: &CollectionView,
    at: usize,
    modifiers: egui::Modifiers,
  ) -> Out {
    let pos = title_of(view, at);
    rig.modifiers = modifiers;
    let button = |pressed| egui::Event::PointerButton {
      pos,
      button: egui::PointerButton::Primary,
      pressed,
      modifiers,
    };
    rig.frame(view, None, vec![egui::Event::PointerMoved(pos)]);
    rig.frame(view, None, vec![button(true)]);
    let out = rig.frame(view, None, vec![button(false)]);
    rig.modifiers = egui::Modifiers::NONE;
    out
  }

  fn picked(rig: &Rig, view: &CollectionView) -> Vec<usize> {
    let shown: Vec<usize> = (0..view.len()).collect();
    select::with(&rig.ctx, |selection| {
      selection.ordered(Id::unique("test-table"), &shown)
    })
  }

  fn long() -> CollectionView {
    playlist(&[
      ("A", "Oku", "Low", 1000),
      ("B", "Oku", "Low", 1000),
      ("C", "Oku", "Low", 1000),
      ("D", "Oku", "Low", 1000),
      ("E", "Oku", "Low", 1000),
    ])
  }

  #[test]
  fn clicking_rows_with_ctrl_and_shift_builds_the_selection_the_user_asked_for() {
    use egui::Modifiers as M;
    let view = long();
    let mut rig = Rig::new();
    click_with(&mut rig, &view, 1, M::NONE);
    assert_eq!(picked(&rig, &view), [1]);
    click_with(&mut rig, &view, 4, M::COMMAND);
    click_with(&mut rig, &view, 2, M::COMMAND);
    assert_eq!(picked(&rig, &view), [1, 2, 4]);
    click_with(&mut rig, &view, 2, M::COMMAND);
    assert_eq!(picked(&rig, &view), [1, 4]);
    click_with(&mut rig, &view, 4, M::SHIFT);
    assert_eq!(picked(&rig, &view), [2, 3, 4], "from the anchor, replacing");
    click_with(&mut rig, &view, 0, M::NONE);
    assert_eq!(picked(&rig, &view), [0]);
  }

  fn keyed_view(kind: Kind, editable: bool) -> CollectionView {
    let tracks: Vec<TrackInfo> = (0..6)
      .map(|n| crate::egui_ui::demo::track("S", "A", n))
      .collect();
    CollectionView {
      kind,
      key: "spotify:playlist:p".into(),
      positions: Some((0..tracks.len()).collect()),
      total: tracks.len() as u32,
      tracks,
      editable,
      ..CollectionView::default()
    }
  }

  #[test]
  fn keys_on_the_local_page_copy_the_songs_entries_and_remove_or_paste_nothing() {
    let view = crate::egui_ui::demo::local_page();
    let held = clip::Held::default();
    for press in [Press::Copy, Press::Cut] {
      let done = keyed(&view, &[1, 2], &held, &press);
      assert!(done.commands.is_empty(), "{press:?}: {:?}", done.commands);
      let copied = done.copy.expect("the entries are copied");
      assert_eq!(copied.len(), 2, "{press:?}");
      assert!(
        copied.iter().all(|uri| uri.starts_with("spotify:local:")),
        "{copied:?}"
      );
    }
    for press in [
      Press::Delete,
      Press::Paste("spotify:track:aaa spotify:track:bbb".into()),
    ] {
      let done = keyed(&view, &[1, 2], &held, &press);
      assert!(done.commands.is_empty(), "{press:?}: {:?}", done.commands);
      assert_eq!(done.copy, None, "{press:?}");
    }
  }

  #[test]
  fn a_song_of_the_local_page_has_a_playlist_button_but_no_heart_or_remove_and_its_menu_is_the_local_one(
  ) {
    let view = crate::egui_ui::demo::local_page();
    let line = view.line(0).unwrap();
    assert!(may_join_playlist(&view, 0));
    assert!(!is_spotify_track(&line));
    let (subject, place) = menu_of(&view, 0, false).unwrap();
    assert_eq!(place, Place::Local);
    assert_eq!(subject.uri.as_deref(), view.tracks[0].uri.as_deref());
    assert!(subject
      .playlist_uri
      .as_deref()
      .is_some_and(|uri| uri.starts_with("spotify:local:")));
    assert_eq!(
      line.image_url,
      view.tracks[0].image_url.as_deref(),
      "the row's cover is the local cover key"
    );
    assert!(line
      .image_url
      .is_some_and(|key| key.starts_with("localcover:file:///")));
  }

  fn removal_positions(commands: &[Command]) -> Vec<usize> {
    commands
      .iter()
      .filter_map(|command| match command {
        Command::Act(action) => match &**action {
          Action::RemoveTrackFromPlaylist { position, .. } => Some(*position),
          _ => None,
        },
        _ => None,
      })
      .collect()
  }

  #[test]
  fn delete_takes_the_selected_rows_out_of_an_own_playlist_last_position_first() {
    let view = keyed_view(Kind::Playlist, true);
    let done = keyed(&view, &[1, 4, 2], &clip::Held::default(), &Press::Delete);
    assert_eq!(removal_positions(&done.commands), [4, 2, 1]);
    assert_eq!(done.commands.len(), 3, "no notice before Spotify answered");
    let none = keyed(
      &keyed_view(Kind::Playlist, false),
      &[1],
      &clip::Held::default(),
      &Press::Delete,
    );
    assert_eq!(none, clip::Keyed::default(), "not editable: nothing");
    let album = keyed(
      &keyed_view(Kind::Album, false),
      &[1],
      &clip::Held::default(),
      &Press::Delete,
    );
    assert_eq!(album, clip::Keyed::default());
  }

  #[test]
  fn delete_in_the_liked_songs_unlikes_the_selected_tracks() {
    let view = keyed_view(Kind::Liked, false);
    let done = keyed(&view, &[0, 2], &clip::Held::default(), &Press::Delete);
    let unlike = Command::Call(Call::SetLiked {
      uris: vec![
        view.tracks[0].uri.clone().unwrap(),
        view.tracks[2].uri.clone().unwrap(),
      ],
      liked: false,
    });
    assert_eq!(done.commands, vec![unlike], "one request, never a toggle");
  }

  #[test]
  fn copy_keeps_the_playlist_and_cut_also_removes_where_delete_would() {
    let view = keyed_view(Kind::Playlist, true);
    let held = clip::Held::default();
    let copy = keyed(&view, &[1, 2], &held, &Press::Copy);
    assert!(copy.commands.is_empty());
    assert_eq!(copy.copy.as_ref().map(Vec::len), Some(2));
    let cut = keyed(&view, &[1, 2], &held, &Press::Cut);
    assert_eq!(removal_positions(&cut.commands), [2, 1]);
    assert_eq!(cut.copy, copy.copy);
    let theirs = keyed(&keyed_view(Kind::Album, false), &[1, 2], &held, &Press::Cut);
    assert!(
      theirs.commands.is_empty(),
      "a cut from a list that cannot lose tracks only copies"
    );
    assert!(theirs.copy.is_some());
  }

  #[test]
  fn paste_inserts_after_the_last_selected_row_or_at_the_end_and_only_in_an_own_playlist() {
    let view = keyed_view(Kind::Playlist, true);
    let held = clip::Held::default();
    let text = Press::Paste("spotify:track:aaa spotify:track:bbb".into());
    let at = |rows: &[usize]| match keyed(&view, rows, &held, &text).commands.as_slice() {
      [Command::Call(Call::AddTracksAt { uris, position, .. })] => (uris.len(), *position),
      other => panic!("{other:?}"),
    };
    assert_eq!(at(&[1, 3]), (2, Some(4)));
    assert_eq!(at(&[]), (2, None), "Spotify's own end");
    let no = keyed(&keyed_view(Kind::Playlist, false), &[], &held, &text);
    assert_eq!(no, clip::Keyed::default());
    let nothing = keyed(&view, &[], &held, &Press::Paste("hello".into()));
    assert_eq!(nothing, clip::Keyed::default());
  }

  #[test]
  fn select_all_takes_every_row_shown_in_the_table() {
    let view = long();
    let mut rig = Rig::new();
    click_with(&mut rig, &view, 3, egui::Modifiers::NONE);
    select::with(&rig.ctx, |selection| {
      selection.select_all(
        Id::unique("test-table"),
        &(0..view.len()).collect::<Vec<_>>(),
        |index| key_of(&view, index),
      )
    });
    assert_eq!(picked(&rig, &view), [0, 1, 2, 3, 4]);
  }

  #[test]
  fn dragging_a_selected_row_carries_the_whole_selection_in_list_order() {
    use egui::Modifiers as M;
    let view = long();
    let mut rig = Rig::new();
    click_with(&mut rig, &view, 4, M::NONE);
    click_with(&mut rig, &view, 1, M::COMMAND);
    // Press on row 4 (selected) and move away: the drag starts there.
    let start = title_of(&view, 4);
    let button = |pressed, pos| egui::Event::PointerButton {
      pos,
      button: egui::PointerButton::Primary,
      pressed,
      modifiers: M::NONE,
    };
    rig.frame(&view, None, vec![egui::Event::PointerMoved(start)]);
    rig.frame(&view, None, vec![button(true, start)]);
    let away = start + vec2(0.0, 30.0);
    rig.frame(&view, None, vec![egui::Event::PointerMoved(away)]);
    rig.frame(
      &view,
      None,
      vec![egui::Event::PointerMoved(away + vec2(0.0, 5.0))],
    );
    let carried = dnd::payload(&rig.ctx).expect("a drag is going on");
    assert_eq!(
      carried.uris,
      [
        view.tracks[1].uri.clone().unwrap(),
        view.tracks[4].uri.clone().unwrap()
      ]
    );
    assert_eq!(carried.ghost_text(), "2 tracks");
  }

  #[test]
  fn dragging_a_row_outside_the_selection_carries_only_it_and_selects_it() {
    use egui::Modifiers as M;
    let view = long();
    let mut rig = Rig::new();
    click_with(&mut rig, &view, 1, M::NONE);
    click_with(&mut rig, &view, 2, M::COMMAND);
    let start = title_of(&view, 4);
    let button = |pressed, pos| egui::Event::PointerButton {
      pos,
      button: egui::PointerButton::Primary,
      pressed,
      modifiers: M::NONE,
    };
    rig.frame(&view, None, vec![egui::Event::PointerMoved(start)]);
    rig.frame(&view, None, vec![button(true, start)]);
    let away = start - vec2(0.0, 30.0);
    rig.frame(&view, None, vec![egui::Event::PointerMoved(away)]);
    rig.frame(
      &view,
      None,
      vec![egui::Event::PointerMoved(away - vec2(0.0, 5.0))],
    );
    let carried = dnd::payload(&rig.ctx).expect("a drag is going on");
    assert_eq!(carried.uris, [view.tracks[4].uri.clone().unwrap()]);
    assert_eq!(picked(&rig, &view), [4]);
  }

  #[test]
  fn dragging_a_row_down_in_a_reordering_table_reports_the_gap_on_the_frame_of_the_release() {
    let mut view = long();
    view.kind = Kind::Playlist;
    view.editable = true;
    let mut rig = Rig::new();
    rig.reorder = true;
    let button = |pressed, pos| egui::Event::PointerButton {
      pos,
      button: egui::PointerButton::Primary,
      pressed,
      modifiers: egui::Modifiers::NONE,
    };
    let start = title_of(&view, 1);
    rig.frame(&view, None, vec![egui::Event::PointerMoved(start)]);
    rig.frame(&view, None, vec![button(true, start)]);
    let mut at = start;
    for _ in 0..6 {
      at += vec2(0.0, 12.0);
      rig.frame(&view, None, vec![egui::Event::PointerMoved(at)]);
    }
    let over = rig.frame(&view, None, vec![]);
    assert!(over.drop_gap.is_some(), "the line follows the pointer");
    assert!(dnd::payload(&rig.ctx).is_some(), "a drag is going on");
    let out = rig.frame(&view, None, vec![button(false, at)]);
    assert!(out.drop_gap.is_some(), "the release frame names the gap");
  }

  #[test]
  fn a_selection_holds_rows_that_are_scrolled_out_of_view() {
    // Only the rows near the clip are built, yet a Ctrl+A held every index.
    let tracks: Vec<_> = (0..300)
      .map(|n| demo::track(&format!("T{n}"), "Oku", n))
      .collect();
    let view = CollectionView {
      kind: Kind::Playlist,
      key: "spotify:playlist:big".into(),
      tracks,
      ..CollectionView::default()
    };
    let mut rig = Rig::new();
    rig.frame(&view, None, vec![]);
    let all: Vec<usize> = (0..view.len()).collect();
    select::with(&rig.ctx, |selection| {
      selection.select_all(Id::unique("test-table"), &all, |index| key_of(&view, index))
    });
    for _ in 0..3 {
      rig.frame(&view, None, vec![]);
    }
    assert_eq!(picked(&rig, &view).len(), 300);
  }

  #[test]
  fn a_rows_artist_opens_the_page_of_the_id_in_the_tracks_credits() {
    let mut track = demo::track("Song", "Band", 1);
    track.artists = vec!["Band".into(), "Guest".into()];
    track.artist_refs = vec![
      crate::core::plugin_api::ArtistRef {
        id: Some("ar1".into()),
        name: "Band".into(),
      },
      crate::core::plugin_api::ArtistRef {
        id: None,
        name: "Guest".into(),
      },
    ];
    assert_eq!(
      artist_card(&track, "Band", 0).unwrap().uri,
      "spotify:artist:ar1"
    );
    assert_eq!(artist_card(&track, "Guest", 1), None, "no id, no page");
  }

  /// A point `dx` into row 0's album cell.
  fn in_album_cell(view: &CollectionView, dx: f32) -> egui::Pos2 {
    let row = Rect::from_min_size(pos2(0.0, HEAD), vec2(900.0, ROW));
    let album = Cols::new(900.0, true, 4, view.len())
      .cells(row)
      .album
      .unwrap();
    pos2(album.left() + dx, album.center().y)
  }

  #[test]
  fn clicking_an_album_name_opens_the_albums_page_without_starting_playback() {
    let mut view = sample();
    view.tracks[0].album_id = Some("al1".into());
    let mut rig = Rig::new();
    let at = in_album_cell(&view, 3.0);
    let out = rig.click(&view, None, at);
    assert_eq!(out.open.len(), 1);
    assert_eq!(out.open[0].uri, "spotify:album:al1");
    assert_eq!(out.open[0].name, view.tracks[0].album);
    assert_eq!(out.open[0].sub, view.tracks[0].artists.join(", "));
    assert_eq!(out.play, None);
    assert!(out.commands.is_empty());
    assert!(picked(&rig, &view).is_empty());
  }

  #[test]
  fn clicking_beside_an_album_name_selects_the_row_and_opens_nothing() {
    let mut view = sample();
    view.tracks[0].album_id = Some("al1".into());
    let mut rig = Rig::new();
    let at = in_album_cell(&view, 150.0);
    let out = rig.click(&view, None, at);
    assert!(out.open.is_empty());
    assert_eq!(picked(&rig, &view), [0]);
  }

  #[test]
  fn an_album_name_without_a_spotify_album_id_opens_nothing() {
    let mut none = sample();
    none.tracks[0].album_id = None;
    let mut empty = sample();
    empty.tracks[0].album_id = Some(String::new());
    let mut local = sample();
    local.tracks[0].album_id = Some("al1".into());
    local.tracks[0].is_local = true;
    for view in [none, empty, local] {
      let mut rig = Rig::new();
      let at = in_album_cell(&view, 3.0);
      let out = rig.click(&view, None, at);
      assert!(out.open.is_empty());
      assert_eq!(picked(&rig, &view), [0]);
    }
  }
}

#[cfg(test)]
mod local_row_tests {
  use super::*;
  use crate::egui_ui::model::{LocalRow, LocalWhy};

  const MATCHED: &str = "spotify:local:Band:Album:Beta:200";
  const LOOSE: &str = "spotify:local:Band:Album:Delta:90";
  const FILE: &str = "file:///music/beta.mp3";

  fn local_track(name: &str) -> TrackInfo {
    TrackInfo {
      uri: None,
      is_local: true,
      id: None,
      ..crate::egui_ui::demo::track(name, "Band", 1)
    }
  }

  /// An own playlist: 0 Spotify "Alpha", 1 local matched to a file, 2 Spotify "Charlie", 3 local
  /// with no file.
  fn mixed() -> CollectionView {
    let tracks = vec![
      crate::egui_ui::demo::track("Alpha", "Band", 1),
      local_track("Beta"),
      crate::egui_ui::demo::track("Charlie", "Band", 3),
      local_track("Delta"),
    ];
    CollectionView {
      kind: Kind::Playlist,
      key: "spotify:playlist:p".into(),
      positions: Some(vec![10, 11, 12, 13]),
      total: 4,
      editable: true,
      tracks,
      locals: vec![
        None,
        Some(LocalRow::matched(MATCHED.into(), FILE.into())),
        None,
        Some(LocalRow::unmatched(LOOSE.into(), LocalWhy::NotFound)),
      ],
      ..CollectionView::default()
    }
  }

  fn spotify(view: &CollectionView, row: usize) -> String {
    view.tracks[row].uri.clone().unwrap()
  }

  fn only(commands: Vec<Command>) -> Action {
    match commands.as_slice() {
      [Command::Act(action)] => (**action).clone(),
      other => panic!("expected one action, got {other:?}"),
    }
  }

  #[test]
  fn a_matched_row_is_a_playable_row_with_its_files_cover_and_an_unmatched_one_stays_grey() {
    let view = mixed();
    let matched = view.line(1).unwrap();
    assert!(matched.is_playable());
    assert_eq!(matched.uri, None, "TrackInfo.uri stays None");
    assert_eq!(matched.play_uri(), Some(FILE));
    assert_eq!(
      matched.image_url,
      Some("localcover:file:///music/beta.mp3"),
      "the file's own cover"
    );
    let loose = view.line(3).unwrap();
    assert!(!loose.is_playable());
    assert_eq!(loose.image_url, None);
    assert!(view.line(0).unwrap().is_playable());
  }

  fn mixed_play(commands: Vec<Command>) -> crate::core::app::MixedPlay {
    match commands.as_slice() {
      [Command::Call(Call::PlayMixed(play))] => play.clone(),
      other => panic!("expected one mixed play, got {other:?}"),
    }
  }

  #[test]
  fn clicking_a_matched_row_plays_the_whole_playlist_from_it_in_the_shown_order() {
    use crate::core::app::MixedTarget;
    use crate::core::mixed_plan::{Entry, Kind as EntryKind};
    let view = mixed();
    let play = mixed_play(play(&view, &[0, 1, 2, 3], 1, false, Sort::default()));
    assert_eq!(play.playlist, "spotify:playlist:p");
    assert_eq!(play.shown, None, "the playlist's own order");
    assert_eq!(
      play.target,
      MixedTarget::Entry {
        uri: MATCHED.into(),
        position: Some(1),
        file: Some(FILE.into())
      }
    );
    let order = play.order.expect("the page holds the whole playlist");
    assert_eq!(order[0], Entry::spotify(spotify(&view, 0)));
    assert_eq!(order[1], Entry::local(MATCHED, FILE));
    assert_eq!(
      order[3].kind,
      EntryKind::Skip,
      "an unmatched row is stepped over"
    );
  }

  #[test]
  fn a_sorted_view_sends_the_shown_order_with_its_sort() {
    use crate::core::app::MixedTarget;
    let view = mixed();
    let sort = Sort {
      column: Column::Title,
      ascending: false,
    };
    let play = mixed_play(play(&view, &[2, 1, 0, 3], 1, true, sort));
    assert_eq!(play.shown, Some(Some("title DESC".to_owned())));
    let order = play.order.unwrap();
    assert_eq!(order[0].uri, spotify(&view, 2));
    assert_eq!(order[1].file.as_deref(), Some(FILE));
    assert!(matches!(
      play.target,
      MixedTarget::Entry {
        position: Some(1),
        ..
      }
    ));
  }

  #[test]
  fn a_local_row_of_a_page_that_holds_part_of_the_playlist_leaves_the_order_to_the_engine() {
    let mut view = mixed();
    view.total = 40;
    let play = mixed_play(play(&view, &[0, 1, 2, 3], 1, false, Sort::default()));
    assert_eq!(play.order, None);
    assert_eq!(play.shown, None);
  }

  #[test]
  fn a_page_whose_local_rows_all_lack_a_file_plays_exactly_as_before() {
    let mut view = mixed();
    view.locals[1] = Some(LocalRow::unmatched(MATCHED.into(), LocalWhy::NotFound));
    assert_eq!(
      only(play(&view, &[0, 1, 2, 3], 2, false, Sort::default())),
      Action::PlayTrackInContext {
        context: "spotify:playlist:p".into(),
        track: spotify(&view, 2),
      }
    );
    assert!(mixed_first(&view, false).is_none());
  }

  #[test]
  fn the_play_and_shuffle_buttons_of_a_whole_page_send_the_order_and_no_read_is_waited_for() {
    use crate::core::app::MixedTarget;
    let view = mixed();
    for shuffle in [false, true] {
      let play = mixed_play(vec![mixed_first(&view, shuffle).expect("a mixed start")]);
      assert_eq!(play.target, MixedTarget::First);
      assert_eq!(
        play.shuffle,
        shuffle.then_some(true),
        "Play leaves shuffle alone"
      );
      assert_eq!(play.order.map(|order| order.len()), Some(4));
    }
    let mut partial = mixed();
    partial.total = 40;
    assert!(mixed_first(&partial, false).is_none());
  }

  #[test]
  fn a_filter_that_hides_every_song_file_plays_only_the_shown_rows() {
    let start_of = |shown: &[usize]| {
      let view = mixed();
      match play(&view, shown, 1, true, Sort::default()).as_slice() {
        [Command::Call(Call::PlaySorted(start))] => start.clone(),
        other => panic!("{other:?}"),
      }
    };
    let start = start_of(&[0, 2]);
    assert!(start.controlled, "never left to the player");
    assert_eq!((start.offset, start.tracks.len()), (1, 2));
    assert!(mixed_first_shown(&mixed(), &[0, 2], Some(None), true).is_none());
    // A sort alone is the player's to follow.
    let mut view = mixed();
    view.locals.clear();
    let sorted = play(&view, &[3, 2, 1, 0], 1, true, Sort::default());
    assert!(matches!(
      sorted.as_slice(),
      [Command::Call(Call::PlaySorted(start))] if !start.controlled
    ));
  }

  #[test]
  fn clicking_a_row_with_no_file_says_why_and_plays_nothing() {
    let view = mixed();
    let done = play(&view, &[0, 1, 2, 3], 3, false, Sort::default());
    match done.as_slice() {
      [Command::Notice(notice)] => assert!(notice.text.contains("not in your music folder")),
      other => panic!("expected one notice, got {other:?}"),
    }
  }

  #[test]
  fn a_spotify_row_of_a_playlist_with_local_rows_plays_the_whole_playlist_from_it() {
    let view = mixed();
    let play = mixed_play(play(&view, &[0, 1, 2, 3], 2, false, Sort::default()));
    assert_eq!(play.order.as_ref().map(Vec::len), Some(4));
    assert!(matches!(
      play.target,
      crate::core::app::MixedTarget::Entry { ref uri, position: Some(2), file: None } if *uri == spotify(&view, 2)
    ));
  }

  #[test]
  fn a_spotify_row_of_a_partial_page_plays_exactly_as_before() {
    let mut view = mixed();
    view.total = 40;
    assert_eq!(
      only(play(&view, &[0, 1, 2, 3], 2, false, Sort::default())),
      Action::PlayTrackInContext {
        context: "spotify:playlist:p".into(),
        track: spotify(&view, 2),
      }
    );
    // Reordered: the list sent holds the Spotify rows only, and the offset counts them.
    let sorted = play(&view, &[2, 1, 0, 3], 2, true, Sort::default());
    match sorted.as_slice() {
      [Command::Call(Call::PlaySorted(start))] => {
        let uris: Vec<String> = start.tracks.iter().filter_map(|t| t.uri.clone()).collect();
        assert_eq!(uris, vec![spotify(&view, 2), spotify(&view, 0)]);
        assert_eq!(start.offset, 1);
        assert!(uris.iter().all(|uri| !uri.starts_with("file:")));
      }
      other => panic!("{other:?}"),
    }
  }

  #[test]
  fn add_to_queue_and_play_next_take_a_matched_row_as_its_file_and_skip_the_other() {
    let view = mixed();
    match only(vec![queue(&view, 1).unwrap()]) {
      Action::QueueTrack(track) => {
        assert_eq!(track.uri.as_deref(), Some(FILE));
        assert_eq!(
          track.image_url.as_deref(),
          Some("localcover:file:///music/beta.mp3")
        );
      }
      other => panic!("{other:?}"),
    }
    assert!(queue(&view, 3).is_none(), "no file, nothing to queue");
    match queue_next(&view, &[1, 3]) {
      Some(Command::Call(Call::QueueNext(tracks))) => {
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].uri.as_deref(), Some(FILE));
      }
      other => panic!("{other:?}"),
    }
  }

  #[test]
  fn adding_a_local_row_to_another_playlist_sends_its_entry_not_a_file() {
    let view = mixed();
    assert_eq!(
      only(vec![
        add_to_playlist(&view, 1, "spotify:playlist:other").unwrap()
      ]),
      Action::AddTrackToPlaylist {
        playlist: "spotify:playlist:other".into(),
        track: MATCHED.into()
      }
    );
    assert!(may_join_playlist(&view, 1) && may_join_playlist(&view, 3));
    let (subject, place) = menu_of(&view, 3, false).unwrap();
    assert_eq!(subject.playlist_uri.as_deref(), Some(LOOSE));
    assert_eq!(subject.uri, None, "nothing plays or queues");
    assert!(matches!(
      place,
      Place::Playlist {
        position: Some(13),
        ..
      }
    ));
  }

  #[test]
  fn copy_takes_the_entries_of_local_rows_and_paste_inserts_them_into_an_own_playlist() {
    let mut view = mixed();
    view.positions = Some(vec![0, 1, 2, 3]);
    let held = clip::Held::default();
    let copied = keyed(&view, &[0, 1, 3], &held, &Press::Copy).copy.unwrap();
    assert_eq!(
      copied,
      vec![spotify(&view, 0), MATCHED.into(), LOOSE.into()]
    );
    assert!(copied.iter().all(|uri| !uri.starts_with("file:")));
    // The text on the system clipboard reads back as the same entries.
    let text = clip::links_of(&copied);
    assert!(text.contains(MATCHED) && text.contains(LOOSE));
    let pasted = keyed(&view, &[1], &clip::Held::default(), &Press::Paste(text));
    match pasted.commands.as_slice() {
      [Command::Call(Call::AddTracksAt { uris, position, .. })] => {
        assert_eq!(uris.len(), 3);
        assert!(uris.contains(&MATCHED.to_owned()));
        assert_eq!(*position, Some(2), "right after the selected row");
      }
      other => panic!("{other:?}"),
    }
  }

  #[test]
  fn a_block_that_starts_with_a_local_row_moves_guarded_by_its_entry() {
    let view = mixed();
    let calls = move_calls(&view, &[1, 2], 4);
    assert_eq!(calls.len(), 1);
    match &calls[0] {
      Call::MovePlaylistItems {
        first_uri,
        from,
        count,
        insert_before,
        ..
      } => assert_eq!(
        (first_uri.as_str(), *from, *count, *insert_before),
        (MATCHED, 11, 2, 14)
      ),
      other => panic!("{other:?}"),
    }
    // A scattered move guards each local step with its own entry.
    let steps = move_calls(&view, &[1, 3], 0);
    let guards: Vec<_> = steps
      .iter()
      .filter_map(|call| match call {
        Call::MovePlaylistItems { first_uri, .. } => Some(first_uri.as_str()),
        _ => None,
      })
      .collect();
    assert!(
      guards.contains(&MATCHED) && guards.contains(&LOOSE),
      "{guards:?}"
    );
  }

  #[test]
  fn a_drag_of_local_rows_inside_their_playlist_is_recognised_as_their_own() {
    let view = mixed();
    let tracks = dnd::Tracks {
      uris: vec![MATCHED.into(), LOOSE.into()],
      label: "2".into(),
      image_url: None,
      from: Some(dnd::Origin {
        list: PLAYLIST_LIST,
        rows: vec![1, 3],
      }),
    };
    assert!(is_own_drag(&view, &tracks));
    let elsewhere = dnd::Tracks {
      uris: vec![FILE.into()],
      ..tracks
    };
    assert!(!is_own_drag(&view, &elsewhere), "a file is never the row");
  }

  #[test]
  fn delete_takes_a_mixed_selection_out_in_one_request_and_the_other_rows_keep_their_positions() {
    let view = mixed();
    let done = delete_rows(&view, &[0, 1, 3]);
    match done.as_slice() {
      [Command::Call(Call::RemoveAt { playlist, items })] => {
        assert_eq!(playlist, "spotify:playlist:p");
        assert_eq!(
          items,
          &vec![
            (spotify(&view, 0), 10),
            (MATCHED.to_owned(), 11),
            (LOOSE.to_owned(), 13)
          ]
        );
      }
      other => panic!("{other:?}"),
    }
    // Only Spotify rows: one engine action per row, last position first, as ever.
    let spotify_only = delete_rows(&view, &[0, 2]);
    let positions: Vec<usize> = spotify_only
      .iter()
      .filter_map(|command| match command {
        Command::Act(action) => match &**action {
          Action::RemoveTrackFromPlaylist { position, .. } => Some(*position),
          _ => None,
        },
        _ => None,
      })
      .collect();
    assert_eq!(positions, vec![12, 10]);
  }

  #[test]
  fn a_selected_local_row_stays_selected_and_a_paste_after_a_hidden_item_lands_after_the_row() {
    let mut view = mixed();
    let ctx = egui::Context::default();
    let id = Id::unique("local-select");
    select::with(&ctx, |selection| {
      selection.apply(id, Mode::Replace, &[0, 1, 2, 3], 3, |row| {
        key_of(&view, row)
      })
    });
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
      let props = Props {
        view: &view,
        shown: &[0, 1, 2, 3],
        added: &[],
        sort: Sort::default(),
        liked: &HashSet::new(),
        liked_in_page: None,
        keep: None,
        playing: None,
        library: &Default::default(),
        id,
        menu_key: false,
        select_all: false,
        keys: &[],
        reorder: false,
      };
      show(ui, &Palette::NEUTRAL, &Covers::off(), &props, &mut None);
    });
    output.textures_delta.clear();
    let rows = select::with(&ctx, |selection| selection.ordered(id, &[0, 1, 2, 3]));
    assert_eq!(rows, [3]);
    view.positions = Some(vec![0, 1, 4, 5]);
    let paste = Press::Paste("spotify:track:aaa".into());
    match keyed(&view, &rows[..0], &clip::Held::default(), &paste)
      .commands
      .as_slice()
    {
      [Command::Call(Call::AddTracksAt { position, .. })] => assert_eq!(*position, None),
      other => panic!("{other:?}"),
    }
    match keyed(&view, &[2], &clip::Held::default(), &paste)
      .commands
      .as_slice()
    {
      [Command::Call(Call::AddTracksAt { position, .. })] => assert_eq!(*position, Some(5)),
      other => panic!("{other:?}"),
    }
  }

  #[test]
  fn a_local_rows_remove_button_sends_one_removal_by_entry_and_position() {
    let view = mixed();
    assert_eq!(
      remove(&view, 3),
      vec![Command::Call(Call::RemoveAt {
        playlist: "spotify:playlist:p".into(),
        items: vec![(LOOSE.into(), 13)],
      })]
    );
    let mut locked = mixed();
    locked.editable = false;
    assert!(remove(&locked, 3).is_empty());
  }

  #[test]
  fn the_selection_keys_a_local_row_by_its_entry() {
    let view = mixed();
    assert_eq!(key_of(&view, 1), MATCHED);
    assert_eq!(key_of(&view, 0), spotify(&view, 0));
  }

  #[test]
  fn with_local_songs_every_sort_plays_the_whole_list_in_the_shown_order_from_any_row() {
    use crate::core::mixed_plan::Kind as EntryKind;
    let view = mixed();
    let added = [
      Some("2024-01-01T00:00:00Z"),
      None,
      Some("2024-01-01T00:00:00Z"),
      None,
    ];
    for column in [Column::Title, Column::Album, Column::Added, Column::Time] {
      for ascending in [true, false] {
        let sort = Sort { column, ascending };
        let shown = order(&view, sort, "", &added);
        // What the table draws, as the entries the playlist holds.
        let drawn: Vec<String> = shown
          .iter()
          .map(|&i| view.playlist_uri(i).unwrap_or_default())
          .collect();
        for at in 0..shown.len() {
          if !view.line(shown[at]).unwrap().is_playable() {
            continue;
          }
          let play = mixed_play(play(&view, &shown, at, true, sort));
          let order = play.order.expect("the whole playlist");
          let sent: Vec<String> = order.iter().map(|entry| entry.uri.clone()).collect();
          let what = format!("{column:?} ascending={ascending} at={at}");
          // The grey row is a skipped entry with its uri; every other row is itself.
          for (entry, drawn) in order.iter().zip(&drawn) {
            if entry.kind != EntryKind::Skip {
              assert_eq!(&entry.uri, drawn, "{what}");
            }
          }
          assert_eq!(sent.len(), drawn.len(), "{what}");
          assert_eq!(play.shown, Some(sort_criteria(sort)), "{what}");
        }
        // The Play button sends the same order from the first row.
        let button = mixed_play(super::super::collection::play_shown(
          &view, &shown, sort, false, false,
        ));
        let sent: Vec<String> = button
          .order
          .expect("the whole playlist")
          .iter()
          .map(|entry| entry.uri.clone())
          .collect();
        assert_eq!(sent.len(), drawn.len());
        assert_eq!(button.target, crate::core::app::MixedTarget::First);
        assert!(
          button.shown.is_some(),
          "a sorted list, not the playlist's own order"
        );
      }
    }
  }
}
