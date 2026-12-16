//! What the window shows of a playlist edit before the engine's answer: the moved or inserted
//! rows already in place and the new name already on its title, so nothing flickers while the
//! request is on its way. The engine's own reload replaces them. The same edits are the offline
//! echo. Pure functions on the model, tested without a window.

use super::cache::Membership;
use super::link::{Call, Command};
use super::model::{CollectionView, Kind, Node, Snapshot};
use crate::core::action::Action;
use crate::core::plugin_api::TrackInfo;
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

/// The rows of an open playlist after a move; the positions stay 0..n as the list is whole.
pub fn apply_move(view: &mut CollectionView, from: usize, count: usize, insert_before: usize) {
  move_block(&mut view.tracks, from, count, insert_before);
}

/// The rows of an open playlist after an insert at `at`.
pub fn apply_insert(view: &mut CollectionView, at: usize, tracks: &[TrackInfo]) {
  let at = at.min(view.tracks.len());
  for (n, track) in tracks.iter().enumerate() {
    view.tracks.insert(at + n, track.clone());
  }
  if let Some(positions) = view.positions.as_mut() {
    let len = view.tracks.len();
    *positions = (0..len).collect();
  }
  view.total = view
    .total
    .saturating_add(u32::try_from(tracks.len()).unwrap_or(u32::MAX));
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
      let tracks: Vec<TrackInfo> = uris
        .iter()
        .filter_map(|uri| lookup(snapshot, uri))
        .collect();
      if tracks.len() == uris.len() {
        on_playlist(snapshot, playlist, |view| {
          apply_insert(view, *position, &tracks)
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
    Call::ForgetPlaylist { uri } => forget_playlist(snapshot, uri),
    Call::TrackDetails { .. }
    | Call::SmartDj(_)
    | Call::QueueNext(_)
    | Call::SwitchContext { .. }
    | Call::CancelContextSwitch => {}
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
    Call::RemoveFromPlaylist { playlist, uris, .. } => on_playlist(snapshot, playlist, |view| {
      let gone: Vec<usize> = view
        .tracks
        .iter()
        .enumerate()
        .filter(|(_, track)| track.uri.as_ref().is_some_and(|uri| uris.contains(uri)))
        .map(|(at, _)| at)
        .collect();
      for at in gone.into_iter().rev() {
        view.tracks.remove(at);
        view.total = view.total.saturating_sub(1);
      }
      if let Some(positions) = view.positions.as_mut() {
        *positions = (0..view.tracks.len()).collect();
      }
    }),
  }
}

/// The row a removal by position takes off the open playlist at once (the engine's reload,
/// which follows, is slow on a long list and would leave the row on screen meanwhile). Only a
/// row that is at that position and is that track goes, so a stale click changes nothing.
pub fn optimistic_action(
  snapshot: &mut Snapshot,
  action: &Action,
  lookup: impl Fn(&Snapshot, &str) -> Option<TrackInfo>,
) {
  if let Action::AddTrackToPlaylist { playlist, track } = action {
    // The track lands at the end. Only a page that holds the whole list can show that at once;
    // a list still paging in gets it with the engine's reload. An unknown track waits for it too.
    if let Some(info) = lookup(snapshot, track) {
      on_playlist(snapshot, playlist, |view| {
        if !view.has_more {
          let end = view.tracks.len();
          apply_insert(view, end, std::slice::from_ref(&info));
        }
      });
    }
  }
  if let Action::RemoveTrackFromPlaylist {
    playlist,
    track,
    position,
  } = action
  {
    on_playlist(snapshot, playlist, |view| {
      let at = match view.positions.as_ref() {
        Some(positions) => positions.iter().position(|held| held == position),
        None => Some(*position),
      };
      let Some(at) = at.filter(|at| {
        view
          .tracks
          .get(*at)
          .is_some_and(|row| row.uri.as_deref() == Some(track.as_str()))
      }) else {
        return;
      };
      view.tracks.remove(at);
      view.total = view.total.saturating_sub(1);
      if let Some(positions) = view.positions.as_mut() {
        *positions = (0..view.tracks.len()).collect();
      }
    });
  }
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

#[cfg(test)]
mod tests {
  use super::*;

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
      name: "P".into(),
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
}
