use super::*;
use std::time::{Duration, Instant};

/// How long the playlist data may count as "in between" after its last activity (a refresh began,
/// a library move was sent): the safety net for a lost answer (a dropped event, a logout, two
/// refreshes that overlapped), so a frontend that holds its picture never holds it for ever.
const HOLD_LIMIT: Duration = Duration::from_secs(20);

/// The last accepted library move, and what the fetched rootlist must show for it.
#[derive(Clone, Debug)]
struct MoveExpect {
  /// `answered` when it was accepted: a refresh that began at or after it can judge it.
  seq: u64,
  item: String,
  before: Option<String>,
  into: Option<String>,
  /// How many more times a rootlist that lacks the move is fetched again.
  retries_left: u8,
}

/// An edit of a playlist made here that a refresh begun before its answer does not know of.
#[derive(Clone, Debug)]
struct OwnEdit {
  uri: String,
  /// The new name; `None` for a deleted playlist.
  name: Option<String>,
  /// `answered` when the service took it; `None` while it is on its way.
  seq: Option<u64>,
}

/// Whether the playlist data is in between (see `App::playlists_settled`), and what the library's
/// owner knows better than an answer that is older or not whole yet.
#[derive(Clone, Debug, Default)]
pub(super) struct LibrarySettle {
  /// The refresh that published page one and has not finished: (generation, library moves
  /// answered when its request began).
  open: Option<(u64, u64)>,
  /// Library moves dispatched, answered by the service (accepted or refused), and covered by a
  /// finished refresh that began after the answer.
  asked: u64,
  answered: u64,
  covered: u64,
  last_activity: Option<Instant>,
  expect: Option<MoveExpect>,
  /// Renames and deletions made here, in order, until a refresh that began after their answer.
  own_edits: Vec<OwnEdit>,
  /// The uris of albums, artists and shows taken out of the library in this session.
  dropped: HashSet<String>,
  /// Songs known to be liked that the loaded Liked Songs pages lack.
  new_likes: HashSet<String>,
}

/// Where `item` stands in the rootlist: the uri after it in its list and the folder holding it
/// (`None` at the top level). `None` when it is not in the tree.
fn place_of(
  nodes: &[PlaylistFolderNode],
  item: &str,
  folder: Option<&str>,
) -> Option<(Option<String>, Option<String>)> {
  for (index, node) in nodes.iter().enumerate() {
    if node.uri == item {
      return Some((
        nodes.get(index + 1).map(|next| next.uri.clone()),
        folder.map(str::to_owned),
      ));
    }
    if let Some(found) = place_of(&node.children, item, Some(&node.uri)) {
      return Some(found);
    }
  }
  None
}

impl MoveExpect {
  /// Does the fetched rootlist show the item where it was asked to go? An item the tree does not
  /// hold cannot be judged, so it counts as there.
  fn shown_in(&self, nodes: &[PlaylistFolderNode]) -> bool {
    let Some((next, folder)) = place_of(nodes, &self.item, None) else {
      return true;
    };
    match &self.before {
      Some(before) => next.as_deref() == Some(before.as_str()),
      None => next.is_none() && folder == self.into,
    }
  }
}

impl App {
  /// False while the playlist data is in between: a refresh has published page one (50 playlists
  /// and flat folders over the old tree) and is not finished, or a library move was sent and no
  /// refresh that began after its answer has been published. A frontend that draws the playlists
  /// keeps its picture meanwhile. It ends at the latest `HOLD_LIMIT` after the last activity.
  /// Why: the move's refetch publishes a truncated list first, which made the window's grid jump.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn playlists_settled(&self) -> bool {
    self.playlists_settled_at(Instant::now())
  }

  pub(super) fn playlists_settled_at(&self, now: Instant) -> bool {
    let state = &self.library_settle;
    if state.open.is_none() && state.asked <= state.covered {
      return true;
    }
    state
      .last_activity
      .is_none_or(|at| now.saturating_duration_since(at) >= HOLD_LIMIT)
  }

  /// A library move was dispatched.
  pub(super) fn note_library_move_asked(&mut self) {
    let state = &mut self.library_settle;
    state.asked += 1;
    state.last_activity = Some(Instant::now());
  }

  /// The pump dropped a library move without sending it (no session).
  pub fn note_library_move_dropped(&mut self) {
    let state = &mut self.library_settle;
    state.asked = state.asked.saturating_sub(1).max(state.answered);
    self.tidy_library_settle();
  }

  /// The service answered a library move: `accepted` is the asked place of an accepted one,
  /// `None` for a refusal. The refresh the caller dispatches next is the one that covers it.
  pub fn note_library_move_answered(
    &mut self,
    accepted: Option<(String, Option<String>, Option<String>)>,
  ) {
    let state = &mut self.library_settle;
    state.answered += 1;
    state.last_activity = Some(Instant::now());
    if let Some((item, before, into)) = accepted {
      state.expect = Some(MoveExpect {
        seq: state.answered,
        item,
        before,
        into,
        retries_left: 1,
      });
    }
  }

  /// How many library moves the service has answered; a refresh reads it before its first request.
  pub fn library_moves_answered(&self) -> u64 {
    self.library_settle.answered
  }

  /// A refresh published page one: the playlist data is in between until it finishes.
  /// `answered` is `library_moves_answered` from before its request.
  pub fn begin_playlist_refresh(&mut self, generation: u64, answered: u64) {
    let state = &mut self.library_settle;
    state.open = Some((generation, answered));
    state.last_activity = Some(Instant::now());
  }

  /// A refresh failed before it published anything: what it began after is as covered as it gets.
  pub fn playlist_refresh_failed(&mut self, answered: u64) {
    let state = &mut self.library_settle;
    state.covered = state.covered.max(answered);
    self.tidy_library_settle();
  }

  /// The refresh of `generation` published its final list (or kept the previous one after a page
  /// failed: `check` false). A newer refresh owns the state when the generation moved on: nothing
  /// happens. Returns true when a move was accepted but the fetched rootlist does not show it:
  /// the caller fetches once more after a moment, and the data stays in between.
  pub fn finish_playlist_refresh(&mut self, generation: u64, check: bool) -> bool {
    let Some((open, seen)) = self.library_settle.open else {
      return false;
    };
    if open != generation {
      return false;
    }
    let state = &mut self.library_settle;
    state.open = None;
    if check {
      if let Some(expect) = state.expect.clone() {
        if seen >= expect.seq {
          let shown = self
            .playlist_folder_nodes()
            .as_deref()
            .is_none_or(|nodes| expect.shown_in(nodes));
          let state = &mut self.library_settle;
          if shown || expect.retries_left == 0 {
            state.expect = None;
          } else if let Some(open_expect) = state.expect.as_mut() {
            // Spotify may still answer with the list from before the move.
            open_expect.retries_left -= 1;
            state.last_activity = Some(Instant::now());
            return true;
          }
        }
      }
    }
    let state = &mut self.library_settle;
    state.covered = state.covered.max(seen);
    self.tidy_library_settle();
    false
  }

  /// A playlist gets a new name here: refreshes keep it until one began after the answer.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn note_playlist_renamed(&mut self, uri: &str, name: &str) {
    self.library_settle.own_edits.push(OwnEdit {
      uri: uri.to_owned(),
      name: Some(name.to_owned()),
      seq: None,
    });
  }

  /// The oldest rename of `uri` still on its way was answered. The caller fetches the playlists
  /// again; until then the data is in between.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn note_rename_answered(&mut self, uri: &str, accepted: bool) {
    let edits = &self.library_settle.own_edits;
    let Some(at) = edits.iter().position(|e| e.uri == uri && e.seq.is_none()) else {
      return;
    };
    if accepted {
      let seq = self.own_edit_answered();
      self.library_settle.own_edits[at].seq = Some(seq);
    } else {
      self.library_settle.own_edits.remove(at);
    }
  }

  /// The service deleted a playlist (or the user left it): an older answer must not bring it back.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn note_playlist_deleted(&mut self, uri: &str) {
    let seq = self.own_edit_answered();
    self.library_settle.own_edits.push(OwnEdit {
      uri: uri.to_owned(),
      name: None,
      seq: Some(seq),
    });
  }

  /// Counts an accepted edit like an answered move: the refresh dispatched next covers it.
  fn own_edit_answered(&mut self) -> u64 {
    let state = &mut self.library_settle;
    state.asked += 1;
    state.answered += 1;
    state.last_activity = Some(Instant::now());
    state.answered
  }

  /// Lays the own edits over `playlists`, fetched by a refresh that began when `seen` answers
  /// were in; an edit that refresh began after is in what it fetched, so it is over.
  pub fn keep_own_edits(&mut self, playlists: &mut Vec<PlaylistInfo>, seen: u64) {
    let edits = &mut self.library_settle.own_edits;
    edits.retain(|edit| edit.seq.is_none_or(|seq| seq > seen));
    for edit in edits.iter() {
      match &edit.name {
        Some(name) => {
          for held in playlists.iter_mut().filter(|held| held.uri == edit.uri) {
            held.name.clone_from(name);
          }
        }
        None => playlists.retain(|held| held.uri != edit.uri),
      }
    }
  }

  /// `library_moves_answered` from before the refresh that is open now began.
  pub fn open_refresh_seen(&self) -> u64 {
    self.library_settle.open.map_or(0, |(_, seen)| seen)
  }

  /// An album, artist or show left the library (`kept` false) or came into it.
  pub fn note_library_kept(&mut self, uri: String, kept: bool) {
    if kept {
      self.library_settle.dropped.remove(&uri);
    } else {
      self.library_settle.dropped.insert(uri);
    }
  }

  /// Whether the user took it out of the library in this session.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn library_dropped(&self, uri: &str) -> bool {
    self.library_settle.dropped.contains(uri)
  }

  /// A song turned out to be liked that was not known to be: loaded Liked Songs pages lack it.
  pub fn note_new_like(&mut self, id: &str) {
    if !self.library.saved_tracks.pages.is_empty() {
      self.library_settle.new_likes.insert(id.to_owned());
    }
  }

  /// The loaded Liked Songs are whole but lack a song known to be liked.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn liked_songs_behind(&self) -> bool {
    !self.library_settle.new_likes.is_empty() && self.library.saved_tracks.is_complete()
  }

  /// The known likes the Liked Songs pages still lack, which are then no longer waited for.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn forget_new_likes(&mut self) {
    self.library_settle.new_likes.clear();
  }

  /// Puts the newest liked songs on top of the loaded pages, without reading the rest again.
  /// `fresh` is the start of the list as the service has it now, up to a song the pages hold.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn merge_new_likes(&mut self, fresh: Vec<TrackInfo>, total: u32) {
    // A local file among the liked songs has no id.
    let key = |track: &TrackInfo| match &track.id {
      Some(id) => id.clone(),
      None => format!("{}|{}|{}", track.name, track.album, track.duration_ms),
    };
    let on_top: HashSet<String> = fresh.iter().map(key).collect();
    let ids = fresh.iter().filter_map(|track| track.id.clone());
    self.liked_song_ids_set_mut().extend(ids);
    let liked = &self.liked_song_ids_set;
    for page in &mut self.library.saved_tracks.pages {
      page.total = total;
      page.items.retain(|track| {
        !on_top.contains(&key(track)) && track.id.as_ref().is_none_or(|id| liked.contains(id))
      });
    }
    if let Some(first) = self.library.saved_tracks.pages.first_mut() {
      first.items.splice(0..0, fresh);
    }
    let new_likes = &mut self.library_settle.new_likes;
    new_likes.retain(|id| !on_top.contains(id));
    self.display_revisions.bump(DisplayDomain::LikedSongs);
    self.refresh_saved_tracks_table();
  }

  /// With nothing in between any more, the time stamp has nothing left to limit.
  fn tidy_library_settle(&mut self) {
    let state = &mut self.library_settle;
    if state.open.is_none() && state.asked <= state.covered {
      state.last_activity = None;
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn node(uri: &str, children: Vec<PlaylistFolderNode>) -> PlaylistFolderNode {
    PlaylistFolderNode {
      name: None,
      node_type: if uri.starts_with("spotify:folder:") {
        PlaylistFolderNodeType::Folder
      } else {
        PlaylistFolderNodeType::Playlist
      },
      uri: uri.into(),
      children,
    }
  }

  fn moved(app: &mut App, item: &str, before: Option<&str>) {
    app.note_library_move_asked();
    app.note_library_move_answered(Some((item.into(), before.map(Into::into), None)));
  }

  fn names(playlists: &[PlaylistInfo]) -> Vec<&str> {
    playlists.iter().map(|p| p.name.as_str()).collect()
  }

  #[test]
  fn an_answer_older_than_an_own_rename_or_deletion_does_not_undo_it() {
    use crate::core::test_helpers::playlist_info;
    let fetched = || {
      vec![
        playlist_info("a", "Old", "me", false),
        playlist_info("b", "Gone", "me", false),
      ]
    };
    let (a, b) = ("spotify:playlist:a", "spotify:playlist:b");
    let mut app = App::default();
    let before = app.library_moves_answered();
    app.note_playlist_renamed(a, "New");
    app.note_playlist_deleted(b);
    let mut list = fetched();
    app.keep_own_edits(&mut list, before);
    assert_eq!(names(&list), ["New"], "a rename on its way counts too");
    app.note_rename_answered(a, true);
    assert!(!app.playlists_settled(), "the next refresh covers it");
    let mut list = fetched();
    app.keep_own_edits(&mut list, before);
    assert_eq!(
      names(&list),
      ["New"],
      "this refresh began before the answer"
    );
    // A refresh that began after both: the service's word counts, whatever it is.
    let mut list = fetched();
    app.keep_own_edits(&mut list, app.library_moves_answered());
    assert_eq!(names(&list), ["Old", "Gone"]);
  }

  #[test]
  fn a_refused_rename_is_not_kept_but_a_newer_one_that_waits_is() {
    use crate::core::test_helpers::playlist_info;
    let a = "spotify:playlist:a";
    let mut app = App::default();
    app.note_playlist_renamed(a, "One");
    app.note_playlist_renamed(a, "Two");
    app.note_rename_answered(a, false);
    let mut list = vec![playlist_info("a", "Old", "me", false)];
    app.keep_own_edits(&mut list, 0);
    assert_eq!(names(&list), ["Two"]);
    app.note_rename_answered(a, false);
    let mut list = vec![playlist_info("a", "Old", "me", false)];
    app.keep_own_edits(&mut list, 0);
    assert_eq!(names(&list), ["Old"]);
  }

  #[test]
  fn new_likes_go_on_top_once_and_songs_taken_out_leave() {
    use crate::core::app::test_support::{full_track, saved_tracks_page};
    let id = |n: usize| format!("000000000000000000000{n}");
    let page = |offset, ids: &[&str], more| {
      crate::infra::network::mapping::map_page(&saved_tracks_page(offset, 4, ids, more), |st| {
        TrackInfo::from(&st.track)
      })
    };
    let mut app = App::default();
    app.note_new_like(&id(9));
    assert!(!app.liked_songs_behind(), "nothing is loaded");
    let (one, two, three, four) = (id(1), id(2), id(3), id(4));
    app
      .library
      .saved_tracks
      .add_pages(page(0, &[&one, &two], true));
    app.note_new_like(&id(9));
    assert!(!app.liked_songs_behind(), "the list is still paging in");
    app
      .library
      .saved_tracks
      .add_pages(page(2, &[&three, &four], false));
    assert!(app.liked_songs_behind());
    // Song 2 was taken out, song 4 was liked again.
    *app.liked_song_ids_set_mut() = [&one, &three, &four].map(Clone::clone).into();
    let fresh = [&id(9), &four, &one].map(|id| TrackInfo::from(&full_track(id, id)));
    app.merge_new_likes(fresh.into(), 4);
    let (tracks, _, more) = app.saved_tracks_prefix();
    let shown: Vec<_> = tracks.into_iter().filter_map(|track| track.id).collect();
    assert_eq!(shown, [id(9), four, one, three]);
    assert!(!more && !app.liked_songs_behind());
    assert!(app.liked_song_ids_set().contains(&id(9)));
  }

  #[test]
  fn a_fresh_app_is_settled() {
    assert!(App::default().playlists_settled());
  }

  #[test]
  fn an_open_refresh_holds_until_it_finishes() {
    let mut app = App::default();
    app.begin_playlist_refresh(1, 0);
    assert!(!app.playlists_settled());
    assert!(!app.finish_playlist_refresh(1, true));
    assert!(app.playlists_settled());
  }

  #[test]
  fn a_superseded_refresh_leaves_the_state_to_the_newer_one() {
    let mut app = App::default();
    app.begin_playlist_refresh(1, 0);
    app.begin_playlist_refresh(2, 0);
    assert!(!app.finish_playlist_refresh(1, true), "no retry either");
    assert!(!app.playlists_settled(), "the newer refresh is still open");
    app.finish_playlist_refresh(2, true);
    assert!(app.playlists_settled());
  }

  #[test]
  fn a_move_holds_until_a_refresh_begun_after_its_answer_finishes() {
    let mut app = App::default();
    app.note_library_move_asked();
    assert!(!app.playlists_settled(), "held from the drop");
    // A refresh that began before the answer cannot settle it.
    let early = app.library_moves_answered();
    app.begin_playlist_refresh(1, early);
    app.note_library_move_answered(None);
    app.finish_playlist_refresh(1, true);
    assert!(!app.playlists_settled());
    let seen = app.library_moves_answered();
    app.begin_playlist_refresh(2, seen);
    assert!(!app.playlists_settled());
    app.finish_playlist_refresh(2, true);
    assert!(app.playlists_settled());
  }

  #[test]
  fn two_quick_moves_each_wait_for_their_own_refresh() {
    let mut app = App::default();
    app.note_library_move_asked();
    app.note_library_move_answered(None);
    app.note_library_move_asked();
    let seen = app.library_moves_answered();
    app.begin_playlist_refresh(1, seen);
    app.finish_playlist_refresh(1, true);
    assert!(!app.playlists_settled(), "the second move is not covered");
    app.note_library_move_answered(None);
    let seen = app.library_moves_answered();
    app.begin_playlist_refresh(2, seen);
    app.finish_playlist_refresh(2, true);
    assert!(app.playlists_settled());
  }

  #[test]
  fn a_failed_first_page_and_a_dropped_move_settle() {
    let mut app = App::default();
    app.note_library_move_asked();
    app.note_library_move_answered(None);
    let seen = app.library_moves_answered();
    app.playlist_refresh_failed(seen);
    assert!(app.playlists_settled());

    app.note_library_move_asked();
    assert!(!app.playlists_settled());
    app.note_library_move_dropped();
    assert!(app.playlists_settled());
  }

  #[test]
  fn the_time_limit_ends_a_hold_nobody_answered() {
    let mut app = App::default();
    app.note_library_move_asked();
    assert!(!app.playlists_settled_at(Instant::now()));
    assert!(app.playlists_settled_at(Instant::now() + HOLD_LIMIT));
  }

  #[test]
  fn a_pagination_error_settles_without_judging_the_move() {
    let mut app = App::default();
    moved(&mut app, "spotify:playlist:a", Some("spotify:playlist:b"));
    let seen = app.library_moves_answered();
    app.begin_playlist_refresh(1, seen);
    assert!(!app.finish_playlist_refresh(1, false));
    assert!(app.playlists_settled());
  }

  #[test]
  fn a_rootlist_without_the_move_is_fetched_once_more_then_accepted() {
    let mut app = App::default();
    // `a` should sit before `b`, but the fetched tree still has the old order.
    *app.playlist_folder_nodes_mut() = Some(vec![
      node("spotify:playlist:b", vec![]),
      node("spotify:playlist:c", vec![]),
      node("spotify:playlist:a", vec![]),
    ]);
    app.note_library_move_asked();
    app.note_library_move_answered(Some((
      "spotify:playlist:a".into(),
      Some("spotify:playlist:b".into()),
      None,
    )));
    let seen = app.library_moves_answered();
    app.begin_playlist_refresh(1, seen);
    assert!(app.finish_playlist_refresh(1, true), "fetch again");
    assert!(!app.playlists_settled(), "still held while it waits");
    app.begin_playlist_refresh(2, seen);
    assert!(!app.finish_playlist_refresh(2, true), "only once");
    assert!(app.playlists_settled());
  }

  #[test]
  fn a_rootlist_that_shows_the_move_settles_at_once() {
    let mut app = App::default();
    *app.playlist_folder_nodes_mut() = Some(vec![
      node("spotify:playlist:c", vec![]),
      node(
        "spotify:folder:f",
        vec![
          node("spotify:playlist:a", vec![]),
          node("spotify:playlist:b", vec![]),
        ],
      ),
    ]);
    moved(&mut app, "spotify:playlist:a", Some("spotify:playlist:b"));
    let seen = app.library_moves_answered();
    app.begin_playlist_refresh(1, seen);
    assert!(
      !app.finish_playlist_refresh(1, true),
      "a stands before b: shown"
    );
    assert!(app.playlists_settled());
  }

  #[test]
  fn a_refresh_that_began_before_the_answer_does_not_judge_the_move() {
    let mut app = App::default();
    *app.playlist_folder_nodes_mut() = Some(vec![node("spotify:playlist:a", vec![])]);
    app.note_library_move_asked();
    let before_answer = app.library_moves_answered();
    app.begin_playlist_refresh(1, before_answer);
    app.note_library_move_answered(Some((
      "spotify:playlist:a".into(),
      Some("spotify:playlist:z".into()),
      None,
    )));
    assert!(
      !app.finish_playlist_refresh(1, true),
      "no retry for a refresh that predates the move"
    );
    assert!(!app.playlists_settled());
  }

  #[test]
  fn the_end_of_a_level_is_judged_by_its_folder() {
    let expect = MoveExpect {
      seq: 1,
      item: "spotify:playlist:a".into(),
      before: None,
      into: Some("spotify:folder:f".into()),
      retries_left: 1,
    };
    let inside = vec![node(
      "spotify:folder:f",
      vec![
        node("spotify:playlist:x", vec![]),
        node("spotify:playlist:a", vec![]),
      ],
    )];
    assert!(expect.shown_in(&inside));
    let outside = vec![
      node("spotify:folder:f", vec![]),
      node("spotify:playlist:a", vec![]),
    ];
    assert!(!expect.shown_in(&outside));
  }
}
