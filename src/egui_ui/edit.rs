//! What the window shows of a playlist edit before the engine's answer: the moved or inserted
//! rows already in place and the new name already on its title, so nothing flickers while the
//! request is on its way. The engine's own reload replaces them. The same edits are the offline
//! echo. Pure functions on the model, tested without a window.
//!
//! **Rows and places.** The table shows only the songs of a playlist: an episode, or an item
//! Spotify no longer resolves, has no row but keeps its place in Spotify's list. Every index in a
//! [`Call`] is such a place, never a row. [`gap_place`] turns a gap between rows into a place, and
//! the echo turns places back into rows ([`rows_before`]) and shifts the held places, so the next
//! edit is right before the reload.

use super::cache::Membership;
use super::link::{Call, Command};
use super::model::{
  can_add_to_playlist, playlist_uri_of, CollectionView, Kind, LocalRow, LocalWhy, Node, Snapshot,
};
use crate::core::action::Action;
use crate::core::local_entry::{is_local_uri, parse_uri, LocalEntry};
use crate::core::plugin_api::TrackInfo;
use std::collections::HashMap;
use std::sync::Arc;

/// `count` items from `from` go to the gap `insert_before` (an index into the list as it is
/// now). Out-of-range or no-op moves change nothing.
pub fn move_block<T>(items: &mut Vec<T>, from: usize, count: usize, insert_before: usize) {
  if count == 0 || from + count > items.len() || insert_before > items.len() {
    return;
  }
  if insert_before >= from && insert_before <= from + count {
    return;
  }
  let block: Vec<T> = items.drain(from..from + count).collect();
  let at = if insert_before > from {
    insert_before - count
  } else {
    insert_before
  };
  for (n, item) in block.into_iter().enumerate() {
    items.insert(at + n, item);
  }
}

/// The place in Spotify's list of the gap before row `gap` (`0..=rows`; the row count is the gap
/// after the last row). A page with no places has every item as a row.
pub fn gap_place(view: &CollectionView, gap: usize) -> usize {
  match view.positions.as_ref() {
    None => gap,
    Some(places) => places
      .get(gap)
      .copied()
      .unwrap_or_else(|| places.last().map_or(0, |last| last + 1)),
  }
}

/// How many rows sit before the place `place`: the inverse of [`gap_place`].
fn rows_before(view: &CollectionView, place: usize) -> usize {
  match view.positions.as_ref() {
    None => place.min(view.tracks.len()),
    Some(places) => places.iter().filter(|held| **held < place).count(),
  }
}

/// The rows of an open playlist after `count` items from place `from` went to the gap at place
/// `insert_before`; hidden items keep their places among them.
pub fn apply_move(view: &mut CollectionView, from: usize, count: usize, insert_before: usize) {
  if insert_before >= from && insert_before <= from + count {
    return;
  }
  let first = rows_before(view, from);
  let rows = rows_before(view, from + count) - first;
  let gap = rows_before(view, insert_before);
  move_block(&mut view.tracks, first, rows, gap);
  // The local entries travel with their rows.
  if view.locals.len() == view.tracks.len() {
    move_block(&mut view.locals, first, rows, gap);
  }
  if let Some(places) = view.positions.as_mut() {
    move_block(places, first, rows, gap);
    for place in places {
      *place = match *place {
        p if (from..from + count).contains(&p) && insert_before > from => {
          p + (insert_before - from - count)
        }
        p if (from..from + count).contains(&p) => p - (from - insert_before),
        p if p >= from + count && p < insert_before => p - count,
        p if p >= insert_before && p < from => p + count,
        p => p,
      };
    }
  }
}

/// The rows of an open playlist after an insert before the place `at`.
#[cfg(test)]
pub fn apply_insert(view: &mut CollectionView, at: usize, tracks: &[TrackInfo]) {
  let entries: Vec<_> = tracks.iter().map(|track| (track.clone(), None)).collect();
  apply_insert_entries(view, at, &entries);
}

/// [`apply_insert`] for rows that may be local entries: each row with its entry, when it has one.
pub fn apply_insert_entries(
  view: &mut CollectionView,
  at: usize,
  entries: &[(TrackInfo, Option<LocalRow>)],
) {
  let row = rows_before(view, at);
  for (n, (track, local)) in entries.iter().enumerate() {
    view.insert_row(row + n, track.clone(), local.clone());
  }
  if let Some(places) = view.positions.as_mut() {
    for place in places.iter_mut().filter(|place| **place >= at) {
      *place += entries.len();
    }
    places.splice(row..row, at..at + entries.len());
  }
  view.total = view
    .total
    .saturating_add(u32::try_from(entries.len()).unwrap_or(u32::MAX));
}

/// The songs of the Local files list, searched for the one a playlist entry was built from.
/// Nothing is built per song: a song is looked at by its title first, then its seconds, and only
/// the few left have their entry built for the exact comparison.
struct Places<'a> {
  songs: &'a [TrackInfo],
  /// Where each title sits (ascending), built once for a batch of entries; `None` for a single
  /// entry, which one pass over the songs serves better than building a map.
  by_title: Option<HashMap<&'a str, Vec<usize>>>,
}

impl<'a> Places<'a> {
  /// `batch`: how many entries will be looked up.
  fn new(snapshot: &'a Snapshot, batch: usize) -> Self {
    let songs: &[TrackInfo] = snapshot
      .collections
      .local
      .as_deref()
      .map_or(&[], |page| page.tracks.as_slice());
    let by_title = (batch > 1).then(|| {
      let mut map: HashMap<&str, Vec<usize>> = HashMap::new();
      for (at, song) in songs.iter().enumerate() {
        map.entry(song.name.as_str()).or_default().push(at);
      }
      map
    });
    Places { songs, by_title }
  }

  /// The first song whose playlist entry is exactly `uri`, which parses as `entry`. A song that
  /// matches has the entry's title and whole seconds, so any other is skipped unbuilt.
  fn find(&self, uri: &str, entry: &LocalEntry) -> Option<&'a TrackInfo> {
    let fits = |song: &TrackInfo| {
      song.duration_ms / 1000 == entry.seconds && playlist_uri_of(song).as_deref() == Some(uri)
    };
    match &self.by_title {
      Some(map) => map
        .get(entry.title.as_str())?
        .iter()
        .map(|&at| &self.songs[at])
        .find(|song| fits(song)),
      None => self
        .songs
        .iter()
        .filter(|song| song.name == entry.title)
        .find(|song| fits(song)),
    }
  }
}

/// The longest a local entry's length is taken to be, in milliseconds: the width of the playing
/// item's duration, so a pasted entry cannot make the rows' total overflow.
const ENTRY_MS_MAX: u64 = u32::MAX as u64;

/// A row for the local entry `uri` as the window shows it before the engine reads the playlist:
/// the song of the Local files list the entry was built from, with its file, else a row made of
/// the entry's own words with no file yet.
fn local_entry(places: &Places, uri: &str) -> Option<(TrackInfo, Option<LocalRow>)> {
  let entry = parse_uri(uri)?;
  if let Some(song) = places.find(uri, &entry) {
    let file = song.uri.clone()?;
    let mut row = song.clone();
    row.uri = None;
    row.image_url = None;
    row.is_local = true;
    return Some((row, Some(LocalRow::matched(uri.to_owned(), file))));
  }
  let row = TrackInfo {
    generated_name: None,
    uri: None,
    name: entry.title,
    artists: Some(entry.artist)
      .filter(|artist| !artist.is_empty())
      .into_iter()
      .collect(),
    album: entry.album,
    duration_ms: entry.seconds.saturating_mul(1000).min(ENTRY_MS_MAX),
    id: None,
    album_id: None,
    artist_refs: Vec::new(),
    is_playable: true,
    is_local: true,
    track_number: 0,
    explicit: false,
    image_url: None,
    release_date: None,
  };
  Some((
    row,
    Some(LocalRow::unmatched(uri.to_owned(), LocalWhy::Waiting)),
  ))
}

/// The rows an insert of `uris` shows: a Spotify track as `lookup` knows it, a local entry as
/// [`local_entry`] builds it. `None` when any is unknown (the engine's reload shows them then).
fn entries_for(
  snapshot: &Snapshot,
  uris: &[String],
  lookup: &impl Fn(&Snapshot, &str) -> Option<TrackInfo>,
) -> Option<Vec<(TrackInfo, Option<LocalRow>)>> {
  let locals = uris.iter().filter(|uri| is_local_uri(uri)).count();
  let places = Places::new(snapshot, locals);
  uris
    .iter()
    .map(|uri| {
      if is_local_uri(uri) {
        local_entry(&places, uri)
      } else {
        lookup(snapshot, uri).map(|track| (track, None))
      }
    })
    .collect()
}

fn rename_node(nodes: &mut [Node], uri: &str, name: &str) {
  for node in nodes {
    if node.card.uri == uri {
      node.card.name = name.to_owned();
    }
    rename_node(&mut node.children, uri, name);
  }
}

fn drop_node(nodes: &mut Vec<Node>, uri: &str) {
  nodes.retain(|node| node.card.uri != uri);
  for node in nodes {
    drop_node(&mut node.children, uri);
  }
}

/// Takes a deleted playlist out of everything the snapshot shows of it: the Library's tree and
/// lists, Home's shelf, the pages held in memory.
pub fn forget_playlist(snapshot: &mut Snapshot, uri: &str) {
  let library = Arc::make_mut(&mut snapshot.library);
  drop_node(&mut library.playlists, uri);
  drop_node(&mut library.custom, uri);
  library.unlisted.retain(|held| held != uri);
  library.editable.retain(|held| held != uri);
  library.owned.retain(|held| held != uri);
  library.played.remove(uri);
  Arc::make_mut(&mut snapshot.home)
    .jump_back
    .retain(|card| card.uri != uri);
  let collections = Arc::make_mut(&mut snapshot.collections);
  if collections
    .playlist
    .as_ref()
    .is_some_and(|view| view.kind == Kind::Playlist && view.key == uri)
  {
    collections.playlist = None;
  }
  let cached = Arc::make_mut(&mut snapshot.cached);
  cached.retain(|held| !(held.view.kind == Kind::Playlist && held.view.key == uri));
}

/// Where Spotify's entry `uri` is in the window's list (`spotify.items`), given the engine index
/// the call carries: at that index when the entry is still there, else its first place (the
/// engine's rule: the index is only a guard). The window's list may hide rows, so the index goes
/// through `QueueView::shown_place`.
pub fn spotify_entry(queue: &super::model::QueueView, uri: &str, index: usize) -> Option<usize> {
  let is = |at: usize| {
    queue
      .row(queue.native.len() + at)
      .and_then(|row| row.uri)
      .as_deref()
      == Some(uri)
  };
  if let Some(at) = queue.shown_place(index).filter(|&at| is(at)) {
    return Some(at);
  }
  (0..queue.spotify.items.len()).find(|&at| is(at))
}

/// Applies the visible part of `call` to the snapshot. `lookup` finds a track by uri for an
/// insert (the dragged rows came from somewhere the window knows).
pub fn optimistic(
  snapshot: &mut Snapshot,
  call: &Call,
  lookup: impl Fn(&Snapshot, &str) -> Option<TrackInfo>,
) {
  match call {
    Call::MovePlaylistItems {
      playlist,
      from,
      count,
      insert_before,
      ..
    } => on_playlist(snapshot, playlist, |view| {
      apply_move(view, *from, *count, *insert_before)
    }),
    Call::AddTracksAt {
      playlist,
      uris,
      position,
    } => {
      // A playlist the window holds no page of has nothing to show the rows on.
      if !holds_playlist(snapshot, playlist) {
        return;
      }
      if let Some(entries) = entries_for(snapshot, uris, &lookup) {
        on_playlist(snapshot, playlist, |view| {
          let end = gap_place(view, view.tracks.len());
          let at = position.unwrap_or(end);
          // A list still paging in may not reach the place yet: the reload shows the rows.
          if view.has_more && (position.is_none() || at > end) {
            return;
          }
          apply_insert_entries(view, at, &entries)
        });
      }
    }
    Call::RenamePlaylist { playlist, name } => {
      let library = Arc::make_mut(&mut snapshot.library);
      rename_node(&mut library.playlists, playlist, name);
      rename_node(&mut library.custom, playlist, name);
      on_playlist(snapshot, playlist, |view| view.title = name.clone());
    }
    Call::DescribePlaylist {
      playlist,
      description,
      ..
    } => on_playlist(snapshot, playlist, |view| {
      view.description = description.clone();
    }),
    Call::SetLiked { uris, liked } => set_liked(snapshot, uris, *liked),
    // Deleting shows nothing before Spotify has done it (`runtime/playlist_edits.rs`).
    Call::DeletePlaylist { .. }
    | Call::ReadDescription { .. }
    | Call::TrackDetails { .. }
    | Call::RetryLyrics
    | Call::SmartDj(_)
    | Call::QueueNext(_)
    | Call::PlayMixed(_)
    | Call::PlaySorted(_)
    | Call::SortedRest(_)
    | Call::SortedControl(_) => {}
    Call::SwitchContext {
      uri, name, preview, ..
    } => {
      // The local list has a shuffle of its own, which the window sees only while a file plays.
      let file = snapshot.playback.item.as_ref();
      let file = file
        .and_then(|item| item.uri.as_deref())
        .unwrap_or_default();
      let shuffled = snapshot.playback.shuffle
        && (uri != crate::core::app::LOCAL_TARGET || file.starts_with("file:"));
      let queue = Arc::make_mut(&mut snapshot.queue);
      queue.switch = Some((uri.clone(), name.clone()));
      queue.coming = if shuffled {
        Vec::new()
      } else {
        preview.clone()
      };
      queue.coming_shuffled = shuffled;
    }
    Call::CancelContextSwitch => {
      let queue = Arc::make_mut(&mut snapshot.queue);
      queue.switch = None;
      queue.coming.clear();
      queue.coming_shuffled = false;
    }
    Call::MoveLibraryItem { item, before, into } => {
      let library = Arc::make_mut(&mut snapshot.library);
      // Both trees: the rootlist's own order (what Custom order draws) and the sorted one.
      move_node(
        &mut library.custom,
        item,
        before.as_deref(),
        into.as_deref(),
      );
      move_node(
        &mut library.playlists,
        item,
        before.as_deref(),
        into.as_deref(),
      );
    }
    Call::RemoveQueueEntry { uri, index } => {
      let queue = Arc::make_mut(&mut snapshot.queue);
      if let Some(at) = spotify_entry(queue, uri, *index) {
        queue.remove_spotify(at);
        if at < queue.manual {
          queue.manual -= 1;
        }
      }
    }
    Call::PlayQueueEntry { uri, index } => {
      // The entries before it, and it, are behind: the list is what is left after it.
      let queue = Arc::make_mut(&mut snapshot.queue);
      if let Some(at) = spotify_entry(queue, uri, *index) {
        queue.drain_spotify_through(at);
        queue.manual = queue.manual.saturating_sub(at + 1);
      }
    }
    Call::PlayQueueLocal { entry, uri } => {
      // The rows before it, and it, are behind: the list is what is left after it.
      let queue = Arc::make_mut(&mut snapshot.queue);
      let at = queue
        .locals
        .iter()
        .find(|local| local.entry == *entry && local.uri == *uri)
        .or_else(|| queue.locals.iter().find(|local| local.uri == *uri))
        .map(|local| local.at);
      if let Some(at) = at {
        queue.drain_spotify_through(at);
        queue.manual = queue.manual.saturating_sub(at + 1);
      }
    }
    Call::RemoveFromPlaylist { playlist, uris, .. } => on_playlist(snapshot, playlist, |view| {
      let gone: Vec<usize> = (0..view.tracks.len())
        .filter(|&at| view.playlist_uri(at).is_some_and(|uri| uris.contains(&uri)))
        .collect();
      drop_rows(view, gone);
    }),
    Call::RemoveAt { playlist, items } => on_playlist(snapshot, playlist, |view| {
      let gone: Vec<usize> = items
        .iter()
        .filter_map(|(uri, position)| row_at(view, uri, *position))
        .collect();
      drop_rows(view, gone);
    }),
  }
}

/// The hearts of `uris`, and for a song that is no longer liked its row on the Liked Songs page.
fn set_liked(snapshot: &mut Snapshot, uris: &[String], liked: bool) {
  let ids: Vec<&str> = uris
    .iter()
    .filter_map(|uri| uri.strip_prefix("spotify:track:"))
    .collect();
  let hearts = Arc::make_mut(&mut snapshot.liked);
  for id in &ids {
    if liked {
      hearts.insert((*id).to_owned());
    } else {
      hearts.remove(*id);
    }
  }
  if liked {
    return;
  }
  let edit = |view: &mut CollectionView| {
    let gone: Vec<usize> = (0..view.tracks.len())
      .filter(|&at| {
        view.tracks[at]
          .uri
          .as_ref()
          .is_some_and(|uri| uris.contains(uri))
      })
      .collect();
    drop_rows(view, gone);
  };
  if let Some(held) = Arc::make_mut(&mut snapshot.collections).liked.as_mut() {
    edit(Arc::make_mut(held));
  }
  for held in Arc::make_mut(&mut snapshot.cached)
    .iter_mut()
    .filter(|held| held.view.kind == Kind::Liked)
  {
    edit(Arc::make_mut(&mut held.view));
  }
}

/// Takes the rows `gone` (indexes, any order) out of a list; the places after each close up.
fn drop_rows(view: &mut CollectionView, mut gone: Vec<usize>) {
  gone.sort_unstable();
  gone.dedup();
  for at in gone.into_iter().rev() {
    view.remove_row(at);
    view.total = view.total.saturating_sub(1);
    if let Some(places) = view.positions.as_mut().filter(|places| at < places.len()) {
      let place = places.remove(at);
      for later in places.iter_mut().filter(|later| **later > place) {
        *later -= 1;
      }
    }
  }
}

/// The row of `view` that sits at playlist position `position` and holds the entry `uri`, if
/// any: a stale click finds nothing.
fn row_at(view: &CollectionView, uri: &str, position: usize) -> Option<usize> {
  let at = match view.positions.as_ref() {
    Some(positions) => positions.iter().position(|held| *held == position),
    None => Some(position),
  };
  at.filter(|&at| view.playlist_uri(at).as_deref() == Some(uri))
}

/// The window's own edit an engine action stands for: an add is an insert at the end, a removal
/// one by entry and place.
fn as_call(action: &Action) -> Option<Call> {
  match action {
    Action::AddTrackToPlaylist { playlist, track } => Some(Call::AddTracksAt {
      playlist: playlist.clone(),
      uris: vec![track.clone()],
      position: None,
    }),
    Action::RemoveTrackFromPlaylist {
      playlist,
      track,
      position,
    } => Some(Call::RemoveAt {
      playlist: playlist.clone(),
      items: vec![(track.clone(), *position)],
    }),
    _ => None,
  }
}

/// Every edit of a Spotify playlist leaves as a [`Call`], and the rows of one selection as one:
/// the regions send an add or a removal per song. *Why here:* every route passes, the calls go to
/// the one ordered worker (`runtime/playlist_edits.rs`), and 50 songs are one request instead of
/// 50 on the engine's own queue, where the next play or skip would wait behind them.
pub fn batched(commands: Vec<Command>) -> Vec<Command> {
  let mut out: Vec<Command> = Vec::with_capacity(commands.len());
  for command in commands {
    let call = match &command {
      Command::Act(action) => as_call(action),
      _ => None,
    };
    let call = call.filter(|call| {
      call
        .edits()
        .is_some_and(|list| list.starts_with("spotify:playlist:"))
    });
    let Some(call) = call else {
      out.push(command);
      continue;
    };
    match (out.last_mut(), &call) {
      (
        Some(Command::Call(Call::AddTracksAt {
          playlist: held,
          uris,
          position: None,
        })),
        Call::AddTracksAt {
          playlist,
          uris: new,
          ..
        },
      ) if held == playlist => uris.extend(new.iter().cloned()),
      // Only last place first: then each place is about the list as it is before all of them.
      (
        Some(Command::Call(Call::RemoveAt {
          playlist: held,
          items,
        })),
        Call::RemoveAt {
          playlist,
          items: new,
        },
      ) if held == playlist && items.last().map(|(_, at)| *at) > new.first().map(|(_, at)| *at) => {
        items.extend(new.iter().cloned())
      }
      _ => out.push(Command::Call(call)),
    }
  }
  out
}

/// What the message line says once Spotify took `call`; `count` is how many songs it was about.
pub fn done_text(call: &Call, count: usize, name: &str) -> Option<String> {
  let songs = |count: usize| match count {
    1 => "1 song".to_owned(),
    n => format!("{n} songs"),
  };
  match call {
    Call::AddTracksAt { .. } if count == 1 => Some(format!("Added to {name}")),
    Call::AddTracksAt { .. } => Some(format!("Added {} to {name}", songs(count))),
    Call::RemoveAt { items, .. } if count < items.len() => Some(format!(
      "Only {count} of {} were removed from {name}: the playlist had changed",
      songs(items.len())
    )),
    Call::RemoveAt { .. } | Call::RemoveFromPlaylist { .. } if count <= 1 => {
      Some(format!("Removed from {name}"))
    }
    Call::RemoveAt { .. } | Call::RemoveFromPlaylist { .. } => {
      Some(format!("Removed {} from {name}", songs(count)))
    }
    Call::SetLiked { liked: false, .. } if count == 1 => {
      Some("Removed from Liked Songs".to_owned())
    }
    Call::SetLiked { liked: false, .. } => {
      Some(format!("Removed {} from Liked Songs", songs(count)))
    }
    _ => None,
  }
}

/// What the message line says when Spotify refused `call` with `error`.
pub fn refused_text(call: &Call, name: &str, error: &str) -> String {
  let what = match call {
    Call::AddTracksAt { uris, .. } if uris.iter().any(|uri| is_local_uri(uri)) => {
      return format!("Spotify did not accept the local song. {error}")
    }
    Call::AddTracksAt { .. } => format!("add to {name}"),
    Call::MovePlaylistItems { .. } => format!("move in {name}"),
    Call::RenamePlaylist { .. } => "rename the playlist".to_owned(),
    Call::DescribePlaylist { .. } => format!("save the description of {name}"),
    Call::DeletePlaylist { .. } => format!("remove {name}"),
    Call::SetLiked { liked: true, .. } => "add to Liked Songs".to_owned(),
    Call::SetLiked { .. } => "remove from Liked Songs".to_owned(),
    _ => format!("remove from {name}"),
  };
  format!("Could not {what}: {error}")
}

/// Tells the membership record (the "Add to playlist" check marks) about an add or a removal the
/// moment the window sends it, so the mark changes at once and is right when the engine confirms.
/// Every route counts: the picker's check mark, a drop, the collection page's remove action.
/// `playlist` is the engine's open playlist view: a removal by position takes only one copy of a
/// track, so the mark stays while the page still shows another copy.
pub fn note_membership(record: &Membership, playlist: Option<&CollectionView>, command: &Command) {
  match command {
    Command::Call(Call::RemoveFromPlaylist { playlist, uris, .. }) => {
      record.removed(playlist, uris.iter().map(String::as_str));
    }
    Command::Call(Call::AddTracksAt { playlist, uris, .. }) => {
      record.added(playlist, uris.iter().map(String::as_str));
    }
    Command::Call(Call::RemoveAt {
      playlist: key,
      items,
    }) => {
      // A removal by position takes one copy: the mark stays while the page shows another.
      let shown = playlist.filter(|view| &view.key == key);
      for (uri, _) in items {
        let copies = shown.map_or(1, |view| {
          (0..view.tracks.len())
            .filter(|&at| view.playlist_uri(at).as_deref() == Some(uri.as_str()))
            .count()
        });
        let taken = items.iter().filter(|(held, _)| held == uri).count();
        if copies <= taken {
          record.removed(key, std::iter::once(uri.as_str()));
        }
      }
    }
    Command::Act(action) => match &**action {
      Action::AddTrackToPlaylist { playlist, track } => {
        record.added(playlist, std::iter::once(track.as_str()));
      }
      Action::RemoveTrackFromPlaylist {
        playlist: key,
        track,
        ..
      } => {
        let copies = playlist.filter(|view| &view.key == key).map_or(1, |view| {
          view
            .tracks
            .iter()
            .filter(|held| held.uri.as_deref() == Some(track.as_str()))
            .count()
        });
        if copies <= 1 {
          record.removed(key, std::iter::once(track.as_str()));
        }
      }
      _ => {}
    },
    _ => {}
  }
}

/// What taking the rows `items` (the entry and the position of each) out of `playlist` sends. A
/// selection of Spotify tracks is one engine action per row, the last position first so the
/// positions still to go stay true. A selection with a local row is ONE request
/// ([`Call::RemoveAt`]): the engine's action cannot read a local entry, and one request keeps
/// every position about the list as it is now.
pub fn removal_commands(playlist: &str, items: &[(String, usize)]) -> Vec<Command> {
  if items.iter().any(|(uri, _)| is_local_uri(uri)) {
    return vec![Command::Call(Call::RemoveAt {
      playlist: playlist.to_owned(),
      items: items.to_vec(),
    })];
  }
  let mut rows = items.to_vec();
  rows.sort_by_key(|(_, position)| std::cmp::Reverse(*position));
  rows
    .into_iter()
    .map(|(track, position)| {
      Command::act(Action::RemoveTrackFromPlaylist {
        playlist: playlist.to_owned(),
        track,
        position,
      })
    })
    .collect()
}

/// The last guard on a command that leaves the window: a uri that is no Spotify track and no
/// local entry (`file://` above all: it names a file on this computer, which a Spotify playlist
/// cannot hold) is never sent into a playlist. The routes that build uris all go through
/// [`playlist_uri_of`], so this only fires on a bug; it drops the offender and logs it. `None`
/// when nothing is left of the command.
pub fn vet(command: Command) -> Option<Command> {
  match command {
    Command::Act(action) => match *action {
      Action::AddTrackToPlaylist { playlist, track } => {
        if can_add_to_playlist(&track) {
          Some(Command::act(Action::AddTrackToPlaylist { playlist, track }))
        } else {
          log::warn!(
            "[playlist] refused to add {track:?}: not a Spotify track or an allowed local entry"
          );
          None
        }
      }
      // "New playlist" takes Spotify tracks only: the engine reads bare track ids and would drop
      // a local entry without a word.
      Action::CreatePlaylist { name, track_uris } => {
        let kept: Vec<String> = track_uris
          .iter()
          .filter(|uri| uri.starts_with("spotify:track:"))
          .cloned()
          .collect();
        if kept.len() != track_uris.len() {
          log::warn!("[playlist] new playlist: left out uris that are no Spotify track");
        }
        Some(Command::act(Action::CreatePlaylist {
          name,
          track_uris: kept,
        }))
      }
      other => Some(Command::act(other)),
    },
    Command::Call(Call::AddTracksAt {
      playlist,
      uris,
      position,
    }) => {
      let kept: Vec<String> = uris
        .iter()
        .filter(|uri| can_add_to_playlist(uri))
        .cloned()
        .collect();
      if kept.len() != uris.len() {
        log::warn!("[playlist] insert: refused uris that are no Spotify track or local entry");
      }
      (!kept.is_empty()).then_some(Command::Call(Call::AddTracksAt {
        playlist,
        uris: kept,
        position,
      }))
    }
    other => Some(other),
  }
}

/// Whether the window holds a page of `playlist` (the engine's slot or one from disk): an edit
/// has rows to change only then.
fn holds_playlist(snapshot: &Snapshot, playlist: &str) -> bool {
  let is = |view: &CollectionView| view.kind == Kind::Playlist && view.key == playlist;
  snapshot.collections.playlist.as_deref().is_some_and(is)
    || snapshot.cached.iter().any(|held| is(&held.view))
}

/// Runs `edit` on the open playlist (the engine's slot and the page snapshots from disk) that is
/// `playlist`.
fn on_playlist(snapshot: &mut Snapshot, playlist: &str, mut edit: impl FnMut(&mut CollectionView)) {
  let is = |view: &CollectionView| view.kind == Kind::Playlist && view.key == playlist;
  let collections = Arc::make_mut(&mut snapshot.collections);
  if let Some(held) = collections.playlist.as_mut().filter(|view| is(view)) {
    edit(Arc::make_mut(held));
  }
  let cached = Arc::make_mut(&mut snapshot.cached);
  for held in cached.iter_mut().filter(|held| is(&held.view)) {
    edit(Arc::make_mut(&mut held.view));
  }
}

/// [`optimistic`] for an engine action, the way the window turns it into a call first.
#[cfg(test)]
fn optimistic_action(
  snapshot: &mut Snapshot,
  action: &Action,
  lookup: impl Fn(&Snapshot, &str) -> Option<TrackInfo>,
) {
  if let Some(call) = as_call(action) {
    optimistic(snapshot, &call, lookup);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Rows "a b c" at Spotify's places 0, 2 and 5 (an episode and two dead songs are hidden).
  fn with_hidden() -> CollectionView {
    let track = |title: &str| crate::egui_ui::demo::track(title, "x", 1);
    CollectionView {
      kind: Kind::Playlist,
      key: "spotify:playlist:p".into(),
      tracks: ["a", "b", "c"].map(track).to_vec(),
      positions: Some(vec![0, 2, 5]),
      total: 3,
      editable: true,
      ..CollectionView::default()
    }
  }

  #[test]
  fn an_edit_shifts_the_places_of_the_later_rows_so_the_next_edit_still_hits_its_row() {
    let mut snapshot = Snapshot::default();
    Arc::make_mut(&mut snapshot.collections).playlist = Some(Arc::new(with_hidden()));
    let new = crate::egui_ui::demo::track("new", "x", 1);
    let add = |position| Call::AddTracksAt {
      playlist: "spotify:playlist:p".into(),
      uris: vec![new.uri.clone().unwrap()],
      position,
    };
    let state = |snapshot: &Snapshot| {
      let view = snapshot.collections.playlist.clone().unwrap();
      let names: Vec<_> = view.tracks.iter().map(|t| t.name.clone()).collect();
      (names.join(" "), view.positions.clone().unwrap())
    };
    let known = |_: &Snapshot, _: &str| Some(new.clone());
    optimistic(&mut snapshot, &add(Some(2)), known);
    assert_eq!(state(&snapshot), ("a new b c".into(), vec![0, 2, 3, 6]));
    let b = with_hidden().tracks[1].uri.clone().unwrap();
    let remove = Call::RemoveAt {
      playlist: "spotify:playlist:p".into(),
      items: vec![(b, 3)],
    };
    optimistic(&mut snapshot, &remove, known);
    assert_eq!(state(&snapshot), ("a new c".into(), vec![0, 2, 5]));
    optimistic(&mut snapshot, &add(None), known);
    assert_eq!(state(&snapshot), ("a new c new".into(), vec![0, 2, 5, 6]));
  }

  #[test]
  fn the_edits_of_a_selection_leave_as_one_call_and_single_ones_in_order() {
    let p = "spotify:playlist:p";
    let add = |playlist: &str, track: &str| {
      Command::act(Action::AddTrackToPlaylist {
        playlist: playlist.into(),
        track: track.into(),
      })
    };
    let remove = |position| {
      Command::act(Action::RemoveTrackFromPlaylist {
        playlist: p.into(),
        track: "t".into(),
        position,
      })
    };
    let adds = |playlist: &str, uris: &[&str]| {
      Command::Call(Call::AddTracksAt {
        playlist: playlist.into(),
        uris: names(uris),
        position: None,
      })
    };
    let removes = |places: &[usize]| {
      Command::Call(Call::RemoveAt {
        playlist: p.into(),
        items: places.iter().map(|&at| ("t".to_owned(), at)).collect(),
      })
    };
    let q = "spotify:playlist:q";
    assert_eq!(
      batched(vec![add(p, "x"), add(p, "y"), add(q, "x"), add(p, "z")]),
      [adds(p, &["x", "y"]), adds(q, &["x"]), adds(p, &["z"])]
    );
    // Ascending places are about the list after the one before: they stay apart.
    assert_eq!(
      batched(vec![remove(7), remove(4), remove(4), remove(5)]),
      [removes(&[7, 4]), removes(&[4]), removes(&[5])]
    );
    let other = vec![add("youtube:playlist:y", "x")];
    assert_eq!(batched(other.clone()), other, "not Spotify's: the engine's");
  }

  fn names(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
  }

  #[test]
  fn a_block_moves_down_to_the_gap_after_it_and_up_to_the_gap_before_it() {
    let mut list = names(&["a", "b", "c", "d", "e"]);
    move_block(&mut list, 0, 2, 4);
    assert_eq!(list, names(&["c", "d", "a", "b", "e"]));
    move_block(&mut list, 3, 2, 0);
    assert_eq!(list, names(&["b", "e", "c", "d", "a"]));
  }

  #[test]
  fn a_move_into_its_own_block_or_out_of_range_changes_nothing() {
    let mut list = names(&["a", "b", "c"]);
    move_block(&mut list, 1, 1, 1);
    move_block(&mut list, 1, 1, 2);
    move_block(&mut list, 2, 2, 0);
    move_block(&mut list, 0, 1, 9);
    move_block(&mut list, 0, 0, 2);
    assert_eq!(list, names(&["a", "b", "c"]));
  }

  #[test]
  fn a_forgotten_playlist_leaves_the_library_the_shelf_and_the_open_page() {
    let library = crate::egui_ui::demo::library();
    let uri = library.playlists[0].card.uri.clone();
    let page = crate::egui_ui::demo::playlist_page();
    let mut snapshot = Snapshot {
      library: Arc::new(library),
      collections: Arc::new(crate::egui_ui::model::Collections {
        playlist: Some(Arc::new(CollectionView {
          key: uri.clone(),
          ..page
        })),
        ..Default::default()
      }),
      ..Snapshot::default()
    };
    forget_playlist(&mut snapshot, &uri);
    assert!(snapshot.library.playlists.iter().all(|n| n.card.uri != uri));
    assert!(snapshot.collections.playlist.is_none());
    // Another playlist stays.
    assert!(!snapshot.library.playlists.is_empty());
  }

  #[test]
  fn a_removed_or_started_spotify_entry_leaves_the_list_at_once() {
    let mut snapshot = Snapshot {
      queue: Arc::new(crate::egui_ui::demo::queue()),
      ..Snapshot::default()
    };
    let queue = Arc::clone(&snapshot.queue);
    let native = queue.native.len();
    let uri = |at: usize| queue.row(native + at).unwrap().uri.unwrap();
    let call = Call::RemoveQueueEntry {
      uri: uri(1),
      index: 1,
    };
    optimistic(&mut snapshot, &call, |_, _| None);
    assert_eq!(snapshot.queue.spotify.items.len(), 24);
    assert_eq!(snapshot.queue.manual, 1, "one of the two hand-queued went");
    // A stale index falls back to the uri's own place.
    let call = Call::PlayQueueEntry {
      uri: uri(5),
      index: 0,
    };
    optimistic(&mut snapshot, &call, |_, _| None);
    assert_eq!(snapshot.queue.spotify.items.len(), 19);
    assert_eq!(snapshot.queue.manual, 0);
    assert_eq!(snapshot.queue.row(native).unwrap().uri.unwrap(), uri(6));
  }

  #[test]
  fn a_started_local_song_leaves_the_rows_before_it_and_itself_at_once() {
    use crate::core::app::MixedNext;
    let mut view = crate::egui_ui::demo::queue();
    view.native.clear();
    view.manual = 0;
    view.spotify.items.truncate(3);
    let next = vec![
      MixedNext::Spotify(0),
      MixedNext::Local {
        entry: 4,
        uri: "spotify:local:Band:Album:Beta:200".to_owned(),
        file: "file:///music/beta.mp3".to_owned(),
      },
      MixedNext::Spotify(1),
      MixedNext::Spotify(2),
    ];
    crate::egui_ui::queue_locals::lay(&mut view, next, &[]);
    let after = view.row(2).unwrap().uri;
    let mut snapshot = Snapshot {
      queue: Arc::new(view),
      ..Snapshot::default()
    };
    // The entry's place is a hint: the uri finds the row.
    let call = Call::PlayQueueLocal {
      entry: 0,
      uri: "spotify:local:Band:Album:Beta:200".to_owned(),
    };
    optimistic(&mut snapshot, &call, |_, _| None);
    assert_eq!(snapshot.queue.len(), 2);
    assert_eq!(snapshot.queue.row(0).unwrap().uri, after);
    assert!(snapshot.queue.locals.is_empty());
    // The engine's own places are untouched: its list moves only when it is read again.
    assert_eq!(snapshot.queue.origin, [1, 2]);
  }

  #[test]
  fn the_echo_hits_the_right_row_when_mirrored_rows_are_hidden() {
    // Engine list `[a, b, x, y, x]` with `a`, `b` mirrored and hidden: the window lists `[x, y, x]`.
    let mut view = crate::egui_ui::demo::queue();
    view.native.clear();
    view.spotify.items = [2usize, 3, 2]
      .iter()
      .map(|&i| view.spotify.items[i].clone())
      .collect();
    view.origin = vec![2, 3, 4];
    view.manual = 0;
    let x = view.row(0).unwrap().uri.unwrap();
    let mut snapshot = Snapshot {
      queue: Arc::new(view),
      ..Snapshot::default()
    };
    // The second `x` is engine index 4: the first stays, and the later rows' indexes close up.
    let call = Call::RemoveQueueEntry {
      uri: x.clone(),
      index: 4,
    };
    optimistic(&mut snapshot, &call, |_, _| None);
    assert_eq!(snapshot.queue.spotify.items.len(), 2);
    assert_eq!(
      snapshot.queue.row(0).unwrap().uri.as_deref(),
      Some(x.as_str())
    );
    assert_eq!(snapshot.queue.origin, [2, 3]);
    // Starting the entry at engine index 3 drops it and the one before it.
    let call = Call::PlayQueueEntry {
      uri: snapshot.queue.row(1).unwrap().uri.unwrap(),
      index: 3,
    };
    optimistic(&mut snapshot, &call, |_, _| None);
    assert!(snapshot.queue.spotify.items.is_empty());
    assert!(snapshot.queue.origin.is_empty());
  }

  #[test]
  fn a_new_description_shows_on_the_open_playlist_before_the_engine_answers() {
    let mut snapshot = Snapshot::default();
    let view = CollectionView {
      kind: Kind::Playlist,
      key: "p".into(),
      description: "old".into(),
      ..CollectionView::default()
    };
    Arc::make_mut(&mut snapshot.collections).playlist = Some(Arc::new(view));
    let call = Call::DescribePlaylist {
      playlist: "p".into(),
      description: "new".into(),
    };
    optimistic(&mut snapshot, &call, |_, _| None);
    assert_eq!(
      snapshot.collections.playlist.as_ref().unwrap().description,
      "new"
    );
  }

  fn holding(playlist: &str, uris: &[&str]) -> Membership {
    let record = Membership::default();
    record.set(playlist, uris.iter().copied());
    record
  }

  #[test]
  fn a_removal_by_any_route_drops_the_track_from_the_record_at_once() {
    let record = holding("p", &["t1", "t2"]);
    let call = Command::Call(Call::RemoveFromPlaylist {
      playlist: "p".into(),
      name: "P".into(),
      uris: vec!["t1".into()],
    });
    note_membership(&record, None, &call);
    assert_eq!(record.contains("p", "t1"), Some(false));
    assert_eq!(record.contains("p", "t2"), Some(true));
    let by_position = Command::act(Action::RemoveTrackFromPlaylist {
      playlist: "p".into(),
      track: "t2".into(),
      position: 1,
    });
    note_membership(&record, None, &by_position);
    assert_eq!(record.contains("p", "t2"), Some(false));
  }

  #[test]
  fn a_removal_by_position_keeps_the_mark_while_the_page_shows_another_copy() {
    let record = holding("p", &["a"]);
    let view = CollectionView {
      kind: Kind::Playlist,
      key: "p".into(),
      tracks: vec![
        crate::egui_ui::demo::track("a", "x", 1),
        crate::egui_ui::demo::track("a", "x", 1),
      ],
      ..CollectionView::default()
    };
    let uri = view.tracks[0].uri.clone().unwrap();
    let record = {
      record.set("p", [uri.as_str()]);
      record
    };
    let command = Command::act(Action::RemoveTrackFromPlaylist {
      playlist: "p".into(),
      track: uri.clone(),
      position: 0,
    });
    note_membership(&record, Some(&view), &command);
    assert_eq!(record.contains("p", &uri), Some(true));
  }

  #[test]
  fn an_add_marks_the_playlist_at_once() {
    let record = holding("p", &[]);
    let command = Command::act(Action::AddTrackToPlaylist {
      playlist: "p".into(),
      track: "t9".into(),
    });
    note_membership(&record, None, &command);
    assert_eq!(record.contains("p", "t9"), Some(true));
  }

  #[test]
  fn an_insert_puts_the_tracks_at_the_gap_and_counts_them() {
    let mut view = CollectionView {
      kind: Kind::Playlist,
      key: "p".into(),
      tracks: vec![
        crate::egui_ui::demo::track("a", "x", 1),
        crate::egui_ui::demo::track("b", "x", 2),
      ],
      positions: Some(vec![0, 1]),
      total: 2,
      ..CollectionView::default()
    };
    apply_insert(&mut view, 1, &[crate::egui_ui::demo::track("n", "x", 3)]);
    let titles: Vec<&str> = view.tracks.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(titles, ["a", "n", "b"]);
    assert_eq!(view.positions, Some(vec![0, 1, 2]));
    assert_eq!(view.total, 3);
  }
}

/// Moves a node of the library tree the way `App::move_library_item` will: before `before` (into
/// the folder that holds it), else to the end of folder `into`, else to the end of the top level.
/// A folder never goes into itself or below itself; returns whether the tree changed.
pub fn move_node(
  tree: &mut Vec<crate::egui_ui::model::Node>,
  item: &str,
  before: Option<&str>,
  into: Option<&str>,
) -> bool {
  use crate::egui_ui::model::Node;
  fn find<'a>(n: &'a Node, uri: &str) -> Option<&'a Node> {
    if n.card.uri == uri {
      return Some(n);
    }
    n.children.iter().find_map(|c| find(c, uri))
  }
  fn take(nodes: &mut Vec<Node>, uri: &str) -> Option<Node> {
    if let Some(at) = nodes.iter().position(|n| n.card.uri == uri) {
      return Some(nodes.remove(at));
    }
    nodes.iter_mut().find_map(|n| take(&mut n.children, uri))
  }
  fn put(
    nodes: &mut Vec<Node>,
    node: &mut Option<Node>,
    before: Option<&str>,
    into: Option<&str>,
  ) -> bool {
    if let Some(target) = before {
      if let Some(at) = nodes.iter().position(|n| n.card.uri == target) {
        nodes.insert(at, node.take().expect("node"));
        return true;
      }
    } else if let Some(folder) = into {
      if let Some(f) = nodes.iter_mut().find(|n| n.card.uri == folder) {
        f.children.push(node.take().expect("node"));
        return true;
      }
    }
    nodes
      .iter_mut()
      .any(|n| put(&mut n.children, node, before, into))
  }
  if before == Some(item) {
    return false;
  }
  let Some(found) = tree.iter().find_map(|n| find(n, item)) else {
    return false;
  };
  let blocked = |uri: &str| uri == item || found.children.iter().any(|c| find(c, uri).is_some());
  if before.is_some_and(blocked) || into.is_some_and(blocked) {
    return false;
  }
  let backup = tree.clone();
  let mut node = take(tree, item);
  let placed = if before.is_none() && into.is_none() {
    tree.push(node.take().expect("node"));
    true
  } else {
    put(tree, &mut node, before, into)
  };
  if !placed {
    *tree = backup;
  }
  placed
}

#[cfg(test)]
mod move_tests {
  use super::*;
  use crate::egui_ui::model::{Card, CardKind, Node};

  fn n(uri: &str, kind: CardKind, children: Vec<Node>) -> Node {
    Node {
      card: Card {
        kind,
        uri: uri.into(),
        name: uri.into(),
        sub: String::new(),
        image_url: None,
        pinned: false,
      },
      children,
    }
  }
  fn tree() -> Vec<Node> {
    vec![
      n("a", CardKind::Playlist, vec![]),
      n(
        "f",
        CardKind::Folder,
        vec![n("x", CardKind::Playlist, vec![])],
      ),
      n("b", CardKind::Playlist, vec![]),
    ]
  }
  fn flat(nodes: &[Node]) -> String {
    nodes
      .iter()
      .map(|n| {
        if n.children.is_empty() {
          n.card.uri.clone()
        } else {
          format!("{}[{}]", n.card.uri, flat(&n.children))
        }
      })
      .collect::<Vec<_>>()
      .join(",")
  }

  #[test]
  fn a_move_lands_before_a_row_into_a_folder_or_at_the_end() {
    let mut t = tree();
    assert!(move_node(&mut t, "b", Some("a"), None));
    assert_eq!(flat(&t), "b,a,f[x]");
    let mut t = tree();
    assert!(move_node(&mut t, "a", None, Some("f")));
    assert_eq!(flat(&t), "f[x,a],b");
    let mut t = tree();
    assert!(move_node(&mut t, "x", Some("b"), None));
    assert_eq!(flat(&t), "a,f,x,b");
    let mut t = tree();
    assert!(move_node(&mut t, "a", None, None));
    assert_eq!(flat(&t), "f[x],b,a");
  }

  #[test]
  fn a_folder_never_goes_into_itself_and_a_missing_row_changes_nothing() {
    let mut t = tree();
    assert!(!move_node(&mut t, "f", None, Some("f")));
    assert!(!move_node(&mut t, "f", Some("x"), None));
    assert!(!move_node(&mut t, "ghost", None, None));
    assert!(!move_node(&mut t, "a", Some("ghost"), None));
    assert_eq!(flat(&t), flat(&tree()));
  }

  #[test]
  fn a_removal_by_position_takes_the_row_off_the_page_at_once_but_only_that_row() {
    let mut snapshot = Snapshot::default();
    let tracks: Vec<TrackInfo> = (0..3)
      .map(|n| crate::egui_ui::demo::track(&format!("S{n}"), "A", n))
      .collect();
    let uri = |n: usize| tracks[n].uri.clone().unwrap();
    let view = CollectionView {
      kind: Kind::Playlist,
      key: "p".into(),
      total: 3,
      tracks: tracks.clone(),
      ..CollectionView::default()
    };
    Arc::make_mut(&mut snapshot.collections).playlist = Some(Arc::new(view));
    let remove = |position, track| Action::RemoveTrackFromPlaylist {
      playlist: "p".into(),
      track,
      position,
    };
    optimistic_action(&mut snapshot, &remove(0, uri(1)), |_, _| None);
    assert_eq!(
      snapshot.collections.playlist.as_ref().unwrap().tracks.len(),
      3
    );
    optimistic_action(&mut snapshot, &remove(1, uri(1)), |_, _| None);
    let held = snapshot.collections.playlist.as_ref().unwrap();
    assert_eq!(held.tracks.len(), 2);
    assert_eq!(held.total, 2);
  }

  #[test]
  fn an_added_track_shows_at_the_end_of_a_whole_page_but_not_of_one_still_paging_in() {
    let mut snapshot = Snapshot::default();
    let tracks: Vec<TrackInfo> = (0..2)
      .map(|n| crate::egui_ui::demo::track(&format!("S{n}"), "A", n))
      .collect();
    let new = crate::egui_ui::demo::track("New", "A", 9);
    let uri = new.uri.clone().unwrap();
    let view = CollectionView {
      kind: Kind::Playlist,
      key: "p".into(),
      total: 2,
      tracks,
      ..CollectionView::default()
    };
    Arc::make_mut(&mut snapshot.collections).playlist = Some(Arc::new(view));
    let add = Action::AddTrackToPlaylist {
      playlist: "p".into(),
      track: uri,
    };
    optimistic_action(&mut snapshot, &add, |_, _| None);
    assert_eq!(
      snapshot.collections.playlist.as_ref().unwrap().tracks.len(),
      2
    );
    optimistic_action(&mut snapshot, &add, |_, _| Some(new.clone()));
    let held = snapshot.collections.playlist.as_ref().unwrap();
    assert_eq!(held.tracks.len(), 3);
    assert_eq!(held.total, 3);
    Arc::make_mut(
      Arc::make_mut(&mut snapshot.collections)
        .playlist
        .as_mut()
        .unwrap(),
    )
    .has_more = true;
    optimistic_action(&mut snapshot, &add, |_, _| Some(new.clone()));
    assert_eq!(
      snapshot.collections.playlist.as_ref().unwrap().tracks.len(),
      3
    );
  }

  const ENTRY: &str = "spotify:local:Band:Album:Beta:200";

  /// A playlist "p" of three rows: Spotify, local (matched), Spotify.
  fn with_local_row() -> Snapshot {
    let mut local = crate::egui_ui::demo::track("Beta", "Band", 2);
    local.uri = None;
    local.id = None;
    local.is_local = true;
    let view = CollectionView {
      kind: Kind::Playlist,
      key: "p".into(),
      total: 3,
      positions: Some(vec![0, 1, 2]),
      tracks: vec![
        crate::egui_ui::demo::track("A", "Band", 1),
        local,
        crate::egui_ui::demo::track("C", "Band", 3),
      ],
      locals: vec![
        None,
        Some(LocalRow::matched(ENTRY.into(), "file:///m/beta.mp3".into())),
        None,
      ],
      ..CollectionView::default()
    };
    let mut snapshot = Snapshot::default();
    Arc::make_mut(&mut snapshot.collections).playlist = Some(Arc::new(view));
    snapshot
  }

  fn held(snapshot: &Snapshot) -> &CollectionView {
    snapshot.collections.playlist.as_ref().unwrap()
  }

  #[test]
  fn a_move_takes_the_local_entries_along_with_their_rows() {
    let mut snapshot = with_local_row();
    let call = Call::MovePlaylistItems {
      playlist: "p".into(),
      first_uri: ENTRY.into(),
      from: 1,
      count: 1,
      insert_before: 3,
    };
    optimistic(&mut snapshot, &call, |_, _| None);
    let view = held(&snapshot);
    assert_eq!(view.tracks[2].name, "Beta");
    assert_eq!(view.playlist_uri(2).as_deref(), Some(ENTRY));
    assert!(view.local(1).is_none());
  }

  #[test]
  fn removing_by_entry_and_position_drops_that_row_and_keeps_the_rest_aligned() {
    let mut snapshot = with_local_row();
    // A stale position (another row there) removes nothing.
    let stale = Call::RemoveAt {
      playlist: "p".into(),
      items: vec![(ENTRY.into(), 0)],
    };
    optimistic(&mut snapshot, &stale, |_, _| None);
    assert_eq!(held(&snapshot).tracks.len(), 3);
    let call = Call::RemoveAt {
      playlist: "p".into(),
      items: vec![(ENTRY.into(), 1)],
    };
    optimistic(&mut snapshot, &call, |_, _| None);
    let view = held(&snapshot);
    assert_eq!(view.tracks.len(), 2);
    assert_eq!(view.total, 2);
    assert!(view.locals.is_empty(), "no local row left, no slots left");
    assert_eq!(view.positions, Some(vec![0, 1]));
    assert_eq!(view.tracks[1].name, "C");
  }

  #[test]
  fn removing_by_uri_takes_every_local_copy_like_it_takes_every_spotify_copy() {
    let mut snapshot = with_local_row();
    let twin = Call::AddTracksAt {
      playlist: "p".into(),
      uris: vec![ENTRY.into()],
      position: Some(3),
    };
    optimistic(&mut snapshot, &twin, |_, _| None);
    assert_eq!(held(&snapshot).tracks.len(), 4, "the entry is added again");
    let call = Call::RemoveFromPlaylist {
      playlist: "p".into(),
      name: "P".into(),
      uris: vec![ENTRY.into()],
    };
    optimistic(&mut snapshot, &call, |_, _| None);
    let view = held(&snapshot);
    assert_eq!(view.tracks.len(), 2);
    assert!(view.locals.is_empty());
  }

  #[test]
  fn an_added_local_entry_shows_at_once_as_the_song_of_the_local_list_it_was_built_from() {
    use crate::core::local_entry::{build_uri, join_artists};
    let mut snapshot = with_local_row();
    let page = crate::egui_ui::demo::local_page();
    let song = page.tracks[3].clone();
    let entry = build_uri(
      &join_artists(&song.artists),
      &song.album,
      &song.name,
      song.duration_ms,
    );
    Arc::make_mut(&mut snapshot.collections).local = Some(Arc::new(page));
    let call = Call::AddTracksAt {
      playlist: "p".into(),
      uris: vec![entry.clone()],
      position: Some(1),
    };
    optimistic(&mut snapshot, &call, |_, _| None);
    let view = held(&snapshot);
    assert_eq!(view.tracks.len(), 4);
    assert_eq!(view.tracks[1].name, song.name);
    assert_eq!(
      view.tracks[1].uri, None,
      "never a file uri in a playlist row"
    );
    assert_eq!(view.playlist_uri(1).as_deref(), Some(entry.as_str()));
    assert_eq!(
      view.local(1).and_then(|local| local.file.as_deref()),
      song.uri.as_deref(),
      "it plays the file it was made from"
    );
    // The row that was local before keeps its own entry, one place down.
    assert_eq!(view.playlist_uri(2).as_deref(), Some(ENTRY));
  }

  #[test]
  fn an_added_local_entry_that_is_in_no_list_shows_as_its_own_words() {
    let mut snapshot = with_local_row();
    let action = Action::AddTrackToPlaylist {
      playlist: "p".into(),
      track: "spotify:local:Some+One:Some+Album:A+Song:61".into(),
    };
    optimistic_action(&mut snapshot, &action, |_, _| None);
    let view = held(&snapshot);
    let added = view.tracks.last().unwrap();
    assert_eq!(added.name, "A Song");
    assert_eq!(added.artists, vec!["Some One".to_owned()]);
    assert_eq!(added.duration_ms, 61_000);
    assert!(view.local(3).is_some_and(|local| local.file.is_none()));
  }

  /// The entry a playlist holds for `song`.
  fn entry_of(song: &TrackInfo) -> String {
    use crate::core::local_entry::{build_uri, join_artists};
    build_uri(
      &join_artists(&song.artists),
      &song.album,
      &song.name,
      song.duration_ms,
    )
  }

  #[test]
  fn every_song_of_the_list_is_found_the_same_alone_and_in_a_batch() {
    let page = crate::egui_ui::demo::local_page();
    let mut snapshot = Snapshot::default();
    Arc::make_mut(&mut snapshot.collections).local = Some(Arc::new(page.clone()));
    let uris: Vec<String> = page.tracks.iter().map(entry_of).collect();
    let batch = Places::new(&snapshot, uris.len());
    let single = Places::new(&snapshot, 1);
    for (at, uri) in uris.iter().enumerate() {
      let entry = parse_uri(uri).unwrap();
      // The first song with this entry, by building every uri as the list was searched before.
      let first = page
        .tracks
        .iter()
        .find(|song| playlist_uri_of(song).as_deref() == Some(uri.as_str()))
        .unwrap();
      assert!(first.uri.is_some());
      for places in [&batch, &single] {
        let found = places.find(uri, &entry).expect("the song is found");
        assert_eq!(found.uri, first.uri, "song {at}");
      }
    }
  }

  #[test]
  fn the_first_of_two_equal_songs_wins_alone_and_in_a_batch() {
    let mut page = crate::egui_ui::demo::local_page();
    let mut twin = page.tracks[3].clone();
    twin.uri = Some("file:///elsewhere/twin.mp3".into());
    page.tracks.push(twin);
    let entry = entry_of(&page.tracks[3]);
    for batch in [1, 5] {
      let mut snapshot = with_local_row();
      Arc::make_mut(&mut snapshot.collections).local = Some(Arc::new(page.clone()));
      let places = Places::new(&snapshot, batch);
      let (_, local) = local_entry(&places, &entry).unwrap();
      assert_eq!(
        local.and_then(|local| local.file),
        page.tracks[3].uri,
        "batch of {batch}"
      );
    }
  }

  #[test]
  fn a_song_with_the_title_but_another_length_is_not_the_entry() {
    let mut page = crate::egui_ui::demo::local_page();
    let mut other = page.tracks[3].clone();
    other.duration_ms += 60_000;
    other.uri = Some("file:///other.mp3".into());
    let entry = entry_of(&other);
    page.tracks.truncate(4);
    let mut snapshot = Snapshot::default();
    Arc::make_mut(&mut snapshot.collections).local = Some(Arc::new(page));
    let (_, local) = local_entry(&Places::new(&snapshot, 1), &entry).unwrap();
    assert!(local.is_some_and(|local| local.file.is_none()));
  }

  #[test]
  fn a_batch_of_entries_gives_each_its_own_row_and_an_unknown_one_its_own_words() {
    let mut snapshot = with_local_row();
    let page = crate::egui_ui::demo::local_page();
    let known = [entry_of(&page.tracks[1]), entry_of(&page.tracks[7])];
    Arc::make_mut(&mut snapshot.collections).local = Some(Arc::new(page.clone()));
    let call = Call::AddTracksAt {
      playlist: "p".into(),
      uris: vec![
        known[0].clone(),
        "spotify:local:X:Y:Nowhere:9".into(),
        known[1].clone(),
      ],
      position: Some(3),
    };
    optimistic(&mut snapshot, &call, |_, _| None);
    let view = held(&snapshot);
    assert_eq!(view.tracks.len(), 6);
    assert_eq!(
      view.local(3).and_then(|local| local.file.as_deref()),
      page.tracks[1].uri.as_deref()
    );
    assert!(view.local(4).is_some_and(|local| local.file.is_none()));
    assert_eq!(view.tracks[4].name, "Nowhere");
    assert_eq!(
      view.local(5).and_then(|local| local.file.as_deref()),
      page.tracks[7].uri.as_deref()
    );
  }

  #[test]
  fn nothing_is_looked_up_for_a_playlist_the_window_holds_no_page_of() {
    let looked = std::cell::Cell::new(0);
    let lookup = |_: &Snapshot, _: &str| {
      looked.set(looked.get() + 1);
      None
    };
    let mut snapshot = with_local_row();
    Arc::make_mut(&mut snapshot.collections).local =
      Some(Arc::new(crate::egui_ui::demo::local_page()));
    let before = snapshot.clone();
    let call = Call::AddTracksAt {
      playlist: "not open".into(),
      uris: vec!["spotify:track:abc".into()],
      position: Some(0),
    };
    optimistic(&mut snapshot, &call, &lookup);
    let action = Action::AddTrackToPlaylist {
      playlist: "not open".into(),
      track: "spotify:track:abc".into(),
    };
    optimistic_action(&mut snapshot, &action, &lookup);
    assert_eq!(looked.get(), 0);
    assert_eq!(held(&snapshot).tracks.len(), held(&before).tracks.len());
    // The open playlist still looks the track up.
    let open = Action::AddTrackToPlaylist {
      playlist: "p".into(),
      track: "spotify:track:abc".into(),
    };
    optimistic_action(&mut snapshot, &open, &lookup);
    assert_eq!(looked.get(), 1);
  }

  #[test]
  fn an_entry_with_an_impossible_length_is_shown_without_overflowing() {
    let mut snapshot = with_local_row();
    let entry = "spotify:local:a:b:c:18446744073709551615";
    let action = Action::AddTrackToPlaylist {
      playlist: "p".into(),
      track: entry.into(),
    };
    optimistic_action(&mut snapshot, &action, |_, _| None);
    optimistic_action(&mut snapshot, &action, |_, _| None);
    let view = held(&snapshot);
    let added = view.tracks.last().unwrap();
    assert_eq!(added.duration_ms, ENTRY_MS_MAX);
    // The page's total time (summed with a plain `+` as it is drawn) cannot overflow either.
    let total: u64 = view.tracks.iter().map(|track| track.duration_ms).sum();
    assert!(total > 2 * ENTRY_MS_MAX);
  }

  #[test]
  fn the_last_guard_lets_spotify_tracks_and_local_entries_through_and_stops_every_file() {
    let add = |track: &str| {
      Command::act(Action::AddTrackToPlaylist {
        playlist: "p".into(),
        track: track.into(),
      })
    };
    assert!(vet(add("spotify:track:abc")).is_some());
    assert!(vet(add(ENTRY)).is_some());
    assert!(vet(add("file:///music/a.mp3")).is_none());
    assert!(vet(add("spotify:episode:e")).is_none());
    let insert = |uris: &[&str]| {
      Command::Call(Call::AddTracksAt {
        playlist: "p".into(),
        uris: uris.iter().map(|uri| (*uri).to_owned()).collect(),
        position: Some(0),
      })
    };
    assert_eq!(
      vet(insert(&["file:///a.mp3", ENTRY, "spotify:track:t"])),
      Some(insert(&[ENTRY, "spotify:track:t"]))
    );
    assert_eq!(vet(insert(&["file:///a.mp3"])), None);
    // A new playlist is made of Spotify tracks only (the engine would lose a local entry).
    let create = Command::act(Action::CreatePlaylist {
      name: "N".into(),
      track_uris: vec![
        "spotify:track:t".into(),
        ENTRY.into(),
        "file:///a.mp3".into(),
      ],
    });
    assert_eq!(
      vet(create),
      Some(Command::act(Action::CreatePlaylist {
        name: "N".into(),
        track_uris: vec!["spotify:track:t".into()],
      }))
    );
    // Anything else passes untouched.
    assert!(vet(Command::act(Action::TogglePlayback)).is_some());
  }

  #[test]
  fn a_removal_by_position_takes_the_mark_only_when_no_other_copy_stays() {
    let record = Membership::default();
    let snapshot = with_local_row();
    record.set("p", [ENTRY]);
    assert_eq!(record.contains("p", ENTRY), Some(true));
    let call = Command::Call(Call::RemoveAt {
      playlist: "p".into(),
      items: vec![(ENTRY.into(), 1)],
    });
    note_membership(&record, Some(held(&snapshot)), &call);
    assert_eq!(record.contains("p", ENTRY), Some(false));
  }
}

#[cfg(test)]
mod custom_move_tests {
  use super::*;
  use crate::egui_ui::model::{Card, CardKind, LibraryView, Node};

  fn leaf(uri: &str) -> Node {
    Node {
      card: Card {
        kind: CardKind::Playlist,
        uri: uri.into(),
        name: uri.into(),
        sub: String::new(),
        image_url: None,
        pinned: false,
      },
      children: Vec::new(),
    }
  }

  #[test]
  fn a_move_changes_the_custom_tree_so_the_dropped_card_stays_where_it_was_dropped() {
    let mut snapshot = Snapshot::default();
    let tree = vec![leaf("a"), leaf("b"), leaf("c")];
    snapshot.library = Arc::new(LibraryView {
      // The sorted tree has another order (a pin lifted `c`).
      playlists: vec![leaf("c"), leaf("a"), leaf("b")],
      custom: tree,
      ..LibraryView::default()
    });
    optimistic(
      &mut snapshot,
      &Call::MoveLibraryItem {
        item: "a".into(),
        before: None,
        into: None,
      },
      |_, _| None,
    );
    let order: Vec<&str> = snapshot
      .library
      .tree(true)
      .iter()
      .map(|node| node.card.uri.as_str())
      .collect();
    assert_eq!(order, ["b", "c", "a"]);
  }

  #[test]
  fn a_switch_lists_the_new_songs_at_once_and_a_cancel_brings_the_old_ones_back() {
    let mut snapshot = Snapshot {
      queue: std::sync::Arc::new(crate::egui_ui::demo::queue()),
      ..Snapshot::default()
    };
    let before = snapshot.queue.titles();
    let split = snapshot.queue.context_start();
    let mut song = crate::egui_ui::demo::track("New", "Artist", 1);
    song.uri = Some("spotify:track:new".into());
    let switch = |preview| Call::SwitchContext {
      uri: "spotify:playlist:p".into(),
      name: "P".into(),
      start: crate::core::app::SwitchStart::Context,
      preview,
    };
    optimistic(&mut snapshot, &switch(vec![song.clone()]), |_, _| None);
    assert_eq!(snapshot.queue.len(), split + 1);
    assert_eq!(
      snapshot.queue.titles().last().map(String::as_str),
      Some("New")
    );
    assert_eq!(snapshot.queue.titles()[..split], before[..split]);
    assert!(snapshot.queue.is_coming(split) && !snapshot.queue.is_coming(split - 1));
    optimistic(&mut snapshot, &Call::CancelContextSwitch, |_, _| None);
    assert_eq!(snapshot.queue.titles(), before);
    // With shuffle on the order is not known: no rows rather than a wrong order.
    std::sync::Arc::make_mut(&mut snapshot.playback).shuffle = true;
    optimistic(&mut snapshot, &switch(vec![song]), |_, _| None);
    assert_eq!(snapshot.queue.len(), split);
    assert!(snapshot.queue.coming_shuffled);
  }
}
