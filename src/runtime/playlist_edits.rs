//! The edits of playlists and of the liked songs, from the window to Spotify: one worker beside
//! the engine's own queue (the IoEvent pump) sends them one at a time, in the order they were
//! made, and reports each answer to the engine thread.
//!
//! *Why not the pump:* it is serial and carries play, pause and skip, so an edit of 50 songs held
//! playback back until the last request was through. *Why one at a time:* every edit names places
//! in the list as the edit before it leaves it. *Why its own answers:* the window shows an edit
//! at once, and only the answer to that very edit may take it back; it used to watch for any
//! error on screen instead, so an unrelated one undid an edit that had worked.

use crate::core::app::App;
use crate::egui_ui::cache::{PageKey, Pages};
use crate::egui_ui::edit::{self, done_text, refused_text};
use crate::egui_ui::link::{add_requests, Answer, Call, Shared};
use crate::egui_ui::model::{Cached, CollectionView, Kind};
use crate::egui_ui::publish::Publisher;
use crate::infra::network::requests::{
  is_rate_limited_error, shared_rate_gate, spotify_api_request_json_for,
};
use crate::infra::network::IoEvent;
use reqwest::Method;
use serde_json::{json, Value};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

/// How long an edit waits for Spotify's rate-limit window to pass before it counts as refused.
const LONGEST_WAIT: Duration = Duration::from_secs(30);

/// The most uris one liked-songs request carries.
const LIKED_BATCH: usize = 40;

/// How long a refusal stays on screen, in seconds.
const REFUSED_TTL: u64 = 10;

/// One edit on its way.
pub struct Job {
  call: Call,
  /// The name the engine gave the playlist before a rename.
  old_name: Option<String>,
}

/// One edit, answered.
pub struct Done {
  job: Job,
  /// How many songs Spotify took (added, removed, liked).
  count: usize,
  /// What a read answered.
  text: String,
  error: Option<String>,
}

/// Notes `call` on the engine and makes the job of it. A rename is written into the engine's list
/// at once: a rebuild of the library for another reason must not show the old name again.
pub fn start(app: &mut App, call: Call) -> Job {
  let mut old_name = None;
  if let Call::RenamePlaylist { playlist, name } = &call {
    old_name = name_of(app, playlist);
    set_name(app, playlist, name);
    app.note_playlist_renamed(playlist, name);
  }
  Job { call, old_name }
}

/// Sends the jobs one after the other until the window is gone.
pub async fn work(mut jobs: UnboundedReceiver<Job>, answers: UnboundedSender<Done>) {
  while let Some(job) = jobs.recv().await {
    let (count, text, error) = run(&job.call, &ask).await;
    let done = Done {
      job,
      count,
      text,
      error,
    };
    if answers.send(done).is_err() {
      return;
    }
  }
}

type Query = Vec<(&'static str, String)>;

/// One request through the funnel. A rate-limit window is waited out (the request was not
/// carried out, so sending it again is safe), but not for longer than [`LONGEST_WAIT`].
async fn ask(
  method: Method,
  path: String,
  query: Query,
  body: Option<Value>,
) -> Result<Value, String> {
  let mut waited = Duration::ZERO;
  loop {
    if let Some(left) = shared_rate_gate().rate_limit_remaining() {
      if waited + left <= LONGEST_WAIT {
        tokio::time::sleep(left).await;
        waited += left.max(Duration::from_millis(100));
        continue;
      }
    }
    match spotify_api_request_json_for(method.clone(), &path, &query, body.clone()).await {
      Err(e)
        if is_rate_limited_error(&e)
          && shared_rate_gate()
            .rate_limit_remaining()
            .is_some_and(|left| waited + left <= LONGEST_WAIT) => {}
      answer => return answer.map_err(|e| format!("{e:#}")),
    }
  }
}

fn id_of(playlist: &str) -> &str {
  playlist
    .strip_prefix("spotify:playlist:")
    .unwrap_or(playlist)
}

/// The requests `call` is. Returns how many songs went through, what a read said and the first
/// error, at which the rest of the call is given up.
async fn run<F, A>(call: &Call, ask: &F) -> (usize, String, Option<String>)
where
  F: Fn(Method, String, Query, Option<Value>) -> A,
  A: Future<Output = Result<Value, String>>,
{
  let mut count = 0;
  let mut text = String::new();
  let list = call.edits().unwrap_or_default();
  let details = format!("playlists/{}", id_of(list));
  let items = format!("{details}/items");
  let short = &list[list.len().saturating_sub(8)..];
  let sent = match call {
    Call::MovePlaylistItems {
      first_uri,
      from,
      count,
      insert_before,
      ..
    } => {
      log::debug!(
        "[playlist] move {short}: from={from} count={count} insert_before={insert_before}"
      );
      let body = json!({
        "uri": first_uri,
        "range_start": from,
        "range_length": count,
        "insert_before": insert_before,
      });
      ask(Method::PUT, items, vec![], Some(body))
        .await
        .map(|_| ())
    }
    Call::AddTracksAt { uris, position, .. } => {
      let mut sent = Ok(());
      for (at, chunk) in add_requests(uris, *position) {
        log::debug!(
          "[playlist] add {short}: count={} insert_before={at:?}",
          chunk.len()
        );
        let mut body = json!({ "uris": chunk });
        if let Some(at) = at {
          body["position"] = json!(at);
        }
        sent = ask(Method::POST, items.clone(), vec![], Some(body))
          .await
          .map(|_| ());
        if sent.is_err() {
          break;
        }
        count += chunk.len();
      }
      sent
    }
    Call::RemoveFromPlaylist { uris, .. } => {
      log::debug!("[playlist] remove {short}: count={}", uris.len());
      let gone: Vec<Value> = uris.iter().map(|uri| json!({ "uri": uri })).collect();
      ask(
        Method::DELETE,
        items,
        vec![],
        Some(json!({ "items": gone })),
      )
      .await
      .map(|answer| count = removed(&answer, uris.len()))
    }
    // The position is what tells two copies of one entry apart, and the service skips a position
    // that holds another entry (`infra/spotify/playlists.rs:removal_positions`).
    Call::RemoveAt { items: rows, .. } => {
      log::debug!("[playlist] remove at {short}: count={}", rows.len());
      let gone: Vec<Value> = rows
        .iter()
        .map(|(uri, position)| json!({ "uri": uri, "positions": [position] }))
        .collect();
      ask(
        Method::DELETE,
        items,
        vec![],
        Some(json!({ "items": gone })),
      )
      .await
      .map(|answer| count = removed(&answer, rows.len()))
    }
    Call::RenamePlaylist { name, .. } => {
      log::debug!("[playlist] rename {short}");
      ask(Method::PUT, details, vec![], Some(json!({ "name": name })))
        .await
        .map(|_| ())
    }
    Call::DescribePlaylist { description, .. } => {
      log::debug!("[playlist] describe {short}");
      let body = json!({ "description": description });
      ask(Method::PUT, details, vec![], Some(body))
        .await
        .map(|_| ())
    }
    Call::ReadDescription { playlist } => {
      let path = format!("playlists/{}", id_of(playlist));
      ask(Method::GET, path, vec![], None)
        .await
        .and_then(|answer| match answer["description"].as_str() {
          Some(held) => {
            text = held.to_owned();
            Ok(())
          }
          None => Err("Spotify did not say what it is".to_owned()),
        })
    }
    Call::DeletePlaylist { playlist, .. } => {
      library(ask, Method::DELETE, std::slice::from_ref(playlist)).await
    }
    Call::SetLiked { uris, liked } => {
      let method = if *liked { Method::PUT } else { Method::DELETE };
      let mut sent = Ok(());
      for chunk in uris.chunks(LIKED_BATCH) {
        sent = library(ask, method.clone(), chunk).await;
        if sent.is_err() {
          break;
        }
        count += chunk.len();
      }
      sent
    }
    _ => Ok(()),
  };
  (count, text, sent.err())
}

/// Saves `uris` to the user's library or takes them out.
async fn library<F, A>(ask: &F, method: Method, uris: &[String]) -> Result<(), String>
where
  F: Fn(Method, String, Query, Option<Value>) -> A,
  A: Future<Output = Result<Value, String>>,
{
  let query = vec![("uris", uris.join(","))];
  ask(
    method,
    "me/library".to_owned(),
    query,
    Some(json!({ "uris": uris })),
  )
  .await
  .map(|_| ())
}

/// How many items a removal took out, as the service counts them.
fn removed(answer: &Value, asked: usize) -> usize {
  answer["removed"].as_u64().map_or(asked, |n| n as usize)
}

fn name_of(app: &App, playlist: &str) -> Option<String> {
  app
    .all_playlists()
    .iter()
    .find(|held| held.uri == playlist)
    .map(|held| held.name.clone())
}

/// The name in both of the engine's lists of playlists.
fn set_name(app: &mut App, playlist: &str, name: &str) {
  for held in app.all_playlists_mut().iter_mut() {
    if held.uri == playlist {
      held.name = name.to_owned();
    }
  }
  if let Some(page) = app.playlists_mut() {
    for held in page.items.iter_mut().filter(|held| held.uri == playlist) {
      held.name = name.to_owned();
    }
  }
}

/// Applies an answer: the engine's own data, the message line, the window's records, and the
/// list read again once no other edit of it is under way.
pub fn settle(
  app: &mut App,
  shared: &Arc<Shared>,
  publisher: &mut Publisher,
  pages: &Pages,
  done: Done,
) {
  let Done {
    job: Job { call, old_name },
    count,
    text,
    error,
  } = done;
  if let Call::ReadDescription { playlist } = call {
    let text = error.map_or(Ok(text), Err);
    if let Ok(text) = &text {
      shared.set_description(&playlist, text);
    }
    shared.answer(Answer::Description { playlist, text });
    return;
  }
  let Some(list) = call.edits().map(str::to_owned) else {
    return;
  };
  let last = shared.edit_answered(&list);
  let name = match &call {
    Call::RemoveFromPlaylist { name, .. } | Call::DeletePlaylist { name, .. } => name.clone(),
    _ => name_of(app, &list).unwrap_or_else(|| "the playlist".to_owned()),
  };
  match &error {
    None => {
      if let Some(text) = done_text(&call, count, &name) {
        app.set_status_message(text, 4);
      }
    }
    Some(error) => {
      let mut text = refused_text(&call, &name, error);
      if count > 0 {
        text = format!("{text} ({count} went through)");
      }
      app.set_error_status_message(text, REFUSED_TTL);
    }
  }
  match &call {
    Call::SetLiked { uris, liked } => {
      // Also when nothing went through: the marks and the list are published again as the
      // engine has them.
      let _ = app.saved_tracks_mut();
      let mut new = Vec::new();
      let ids = app.liked_song_ids_set_mut();
      for id in uris[..count]
        .iter()
        .filter_map(|uri| uri.strip_prefix("spotify:track:"))
      {
        if !*liked {
          ids.remove(id);
        } else if ids.insert(id.to_owned()) {
          new.push(id.to_owned());
        }
      }
      for id in new {
        app.note_new_like(&id);
      }
      app.liked_state_epoch = app.liked_state_epoch.wrapping_add(1);
      if error.is_some() {
        put_page_back(shared, pages, &PageKey::Liked);
      }
      return;
    }
    Call::DeletePlaylist { playlist, .. } => {
      if error.is_none() {
        app.forget_playlist_pin(playlist);
        app.note_playlist_deleted(playlist);
        app.all_playlists_mut().retain(|held| held.uri != *playlist);
        if let Some(page) = app.playlists_mut() {
          page.items.retain(|held| held.uri != *playlist);
        }
        app.dispatch(IoEvent::GetPlaylists);
        shared.membership.forget(playlist);
        publisher.forget_playlist(playlist);
        shared.update(|snapshot| edit::forget_playlist(snapshot, playlist));
        shared.answer(Answer::Deleted {
          playlist: playlist.clone(),
        });
      }
      return;
    }
    Call::RenamePlaylist { playlist, name } => {
      app.note_rename_answered(playlist, error.is_none());
      if let Some(old) = old_name.filter(|_| error.is_some()) {
        // A newer rename may wait behind this one: its name stays.
        if name_of(app, playlist).as_deref() == Some(name) {
          set_name(app, playlist, &old);
          let back = Call::RenamePlaylist {
            playlist: playlist.clone(),
            name: old,
          };
          shared.update(|snapshot| edit::optimistic(snapshot, &back, |_, _| None));
        }
      }
      // The sidebar list and an open page read the name from these.
      app.dispatch(IoEvent::GetPlaylists);
    }
    Call::DescribePlaylist { description, .. } if error.is_none() => {
      shared.set_description(&list, description);
    }
    Call::AddTracksAt { .. } if error.is_some() => shared.membership.forget(&list),
    Call::RemoveAt { items, .. } => {
      if error.is_some() {
        // The window dropped the marks when it sent the removal: the playlist still holds them.
        let held = items.iter().map(|(uri, _)| uri.as_str());
        shared.membership.added(&list, held);
      } else if count < items.len() {
        shared.membership.forget(&list);
      }
    }
    Call::RemoveFromPlaylist { uris, .. } if error.is_some() => {
      shared
        .membership
        .added(&list, uris.iter().map(String::as_str));
    }
    _ => {}
  }
  if error.is_some() {
    put_page_back(shared, pages, &PageKey::Playlist(list.clone()));
  } else {
    app.mixed_playlist_edited(&list);
  }
  let Ok(id) = rspotify::model::PlaylistId::from_id(id_of(&list).to_owned()) else {
    return;
  };
  app.mark_playlist_track_pages_stale(&id);
  // Either way the open list is read again, but only after the last edit under way: a read in
  // between would show the later ones undone.
  if last {
    app.reload_playlist_tracks(id);
  }
}

/// A refused edit also shows on a page the window opened from disk, which no reload of the
/// engine's replaces while another list is open there: the saved page is what it was before.
fn put_page_back(shared: &Shared, pages: &Pages, key: &PageKey) {
  let shows = |view: &CollectionView| match key {
    PageKey::Playlist(uri) => view.key == *uri,
    _ => view.kind == Kind::Liked,
  };
  let held = |cached: &[Cached]| cached.iter().any(|page| shows(&page.view));
  if !held(&shared.snapshot().cached) {
    return;
  }
  if let Some(saved) = pages.load::<CollectionView>(key) {
    shared.update(|snapshot| {
      snapshot.cached = Arc::new(Cached::push(&snapshot.cached, saved, true));
    });
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::app::TrackTableContext;
  use crate::core::test_helpers::playlist_info;
  use crate::core::user_config::UserConfig;
  use crate::egui_ui::demo;
  use std::sync::mpsc::Receiver;
  use std::sync::Mutex;
  use std::time::Instant;

  const LIST: &str = "spotify:playlist:a";

  fn uris(count: usize) -> Vec<String> {
    (0..count).map(|n| format!("spotify:track:{n}")).collect()
  }

  fn add(count: usize) -> Call {
    Call::AddTracksAt {
      playlist: LIST.into(),
      uris: uris(count),
      position: Some(5),
    }
  }

  fn songs(app: &App) -> Vec<String> {
    let tracks = &app.track_table_view().tracks;
    tracks.iter().map(|track| track.name.clone()).collect()
  }

  /// The open playlist "Mine" of three songs, published, and the edits' rig around it.
  struct Rig {
    app: App,
    events: Receiver<IoEvent>,
    shared: Arc<Shared>,
    publisher: Publisher,
    pages: Arc<Pages>,
    _dir: tempfile::TempDir,
  }

  impl Rig {
    fn new() -> Rig {
      let (tx, events) = std::sync::mpsc::channel();
      let mut app = App::new(tx, UserConfig::new(), None);
      *app.all_playlists_mut() = vec![playlist_info("a", "Mine", "me", false)];
      let tracks = (0..3).map(|n| demo::track(["A", "B", "C"][n], "x", n as u32));
      app.set_track_table(tracks.collect(), TrackTableContext::MyPlaylists);
      app.playlist_track_table_id = rspotify::model::PlaylistId::from_id("a").ok();
      app.playlist_track_positions = Some(vec![0, 1, 2]);
      app.note_display_changes();
      let dir = tempfile::tempdir().unwrap();
      let shared = Shared::new(eframe::egui::Context::default());
      let pages = Arc::new(Pages::open(
        dir.path().to_path_buf(),
        1 << 20,
        Duration::from_millis(1),
      ));
      let mut publisher = Publisher::new(Arc::clone(&shared), Arc::clone(&pages));
      publisher.publish(&app, Instant::now());
      Rig {
        app,
        events,
        shared,
        publisher,
        pages,
        _dir: dir,
      }
    }

    /// The window sends `call` and shows it.
    fn send(&mut self, call: Call) -> Job {
      if let Some(list) = call.edits() {
        self.shared.edit_sent(list);
      }
      self
        .shared
        .update(|snapshot| edit::optimistic(snapshot, &call, |_, _| None));
      start(&mut self.app, call)
    }

    fn answer(&mut self, job: Job, count: usize, error: Option<&str>) {
      let done = Done {
        job,
        count,
        text: String::new(),
        error: error.map(str::to_owned),
      };
      settle(
        &mut self.app,
        &self.shared,
        &mut self.publisher,
        &self.pages,
        done,
      );
      self.app.note_display_changes();
      self.publisher.publish(&self.app, Instant::now());
    }

    fn shown(&self) -> Vec<String> {
      let view = self.shared.snapshot().collections.playlist.clone().unwrap();
      view.tracks.iter().map(|track| track.name.clone()).collect()
    }

    fn reloads(&self) -> usize {
      let read = |event: &IoEvent| matches!(event, IoEvent::GetPlaylistItems(id, 0) if id == "a");
      self.events.try_iter().filter(read).count()
    }

    fn message(&self) -> String {
      self.app.status_message().unwrap_or_default().to_owned()
    }
  }

  fn move_first_to_end() -> Call {
    Call::MovePlaylistItems {
      playlist: LIST.into(),
      first_uri: "spotify:track:a".into(),
      from: 0,
      count: 1,
      insert_before: 3,
    }
  }

  #[tokio::test]
  async fn fifty_songs_are_one_request_and_a_long_paste_stops_at_the_first_refusal() {
    let sent = Mutex::new(Vec::new());
    let ask = |method: Method, path: String, _: Query, body: Option<Value>| {
      let mut sent = sent.lock().unwrap();
      let body = body.unwrap();
      let songs = body["uris"].as_array().unwrap().len();
      sent.push((method, path, songs, body["position"].as_u64()));
      let refused = sent.len() == 3;
      async move {
        if refused {
          Err("no".to_owned())
        } else {
          Ok(json!({}))
        }
      }
    };
    assert_eq!(run(&add(50), &ask).await, (50, String::new(), None));
    let items = "playlists/a/items".to_owned();
    assert_eq!(*sent.lock().unwrap(), [(Method::POST, items, 50, Some(5))]);
    let long = run(&add(250), &ask).await;
    assert_eq!(long, (100, String::new(), Some("no".to_owned())));
    assert_eq!(sent.lock().unwrap().len(), 3, "the third chunk never left");
  }

  #[tokio::test]
  async fn a_description_is_read_raw_and_saved_alone_and_empty_when_it_is_emptied() {
    let sent = Mutex::new(Vec::new());
    let ask = |method: Method, path: String, _: Query, body: Option<Value>| {
      sent.lock().unwrap().push((method, path, body));
      async { Ok(json!({ "name": "Mine", "description": "my own words" })) }
    };
    let read = Call::ReadDescription {
      playlist: LIST.into(),
    };
    assert_eq!(run(&read, &ask).await, (0, "my own words".to_owned(), None));
    let clear = Call::DescribePlaylist {
      playlist: LIST.into(),
      description: String::new(),
    };
    assert_eq!(run(&clear, &ask).await.2, None);
    let path = "playlists/a".to_owned();
    assert_eq!(
      *sent.lock().unwrap(),
      [
        (Method::GET, path.clone(), None),
        (Method::PUT, path, Some(json!({ "description": "" }))),
      ]
    );
    // An answer without the text is a failure, never "empty".
    let bare = |_: Method, _: String, _: Query, _: Option<Value>| async { Ok(json!({})) };
    assert!(run(&read, &bare).await.2.is_some());
  }

  #[test]
  fn what_was_read_reaches_the_dialog() {
    let mut rig = Rig::new();
    let read = Call::ReadDescription {
      playlist: LIST.into(),
    };
    let job = rig.send(read);
    rig.answer(job, 0, Some("offline"));
    let text = Err("offline".to_owned());
    assert_eq!(
      rig.shared.take_answers(),
      [Answer::Description {
        playlist: LIST.into(),
        text
      }]
    );
  }

  #[test]
  fn the_engines_old_rows_are_never_shown_over_an_edit_and_only_the_last_answer_reloads() {
    let mut rig = Rig::new();
    let first = rig.send(move_first_to_end());
    let second = rig.send(move_first_to_end());
    assert_eq!(rig.shown(), ["C", "A", "B"]);
    // Something else moves the engine's lists meanwhile.
    let _ = rig.app.all_playlists_mut();
    rig.publisher.publish(&rig.app, Instant::now());
    assert_eq!(rig.shown(), ["C", "A", "B"], "no flash back");
    // An error of something else is on screen: it is not this edit's.
    rig.app.set_error_status_message("The device is gone", 5);
    rig.answer(first, 0, None);
    assert_eq!(rig.shown(), ["C", "A", "B"]);
    assert_eq!(rig.reloads(), 0, "the second move is not in yet");
    rig.answer(second, 0, None);
    assert_eq!(rig.reloads(), 1);
  }

  #[test]
  fn a_refused_removal_says_so_reads_the_list_again_and_gives_the_marks_back() {
    let mut rig = Rig::new();
    let uri = rig.app.track_table_view().tracks[0].uri.clone().unwrap();
    rig.shared.membership.set(LIST, [uri.as_str()]);
    rig.shared.membership.removed(LIST, [uri.as_str()]);
    let job = rig.send(Call::RemoveAt {
      playlist: LIST.into(),
      items: vec![(uri.clone(), 0)],
    });
    assert_eq!(rig.shown(), ["B", "C"]);
    assert_eq!(songs(&rig.app), ["A", "B", "C"]);
    rig.answer(job, 0, Some("no connection"));
    assert_eq!(rig.message(), "Could not remove from Mine: no connection");
    assert!(rig.app.status_message_is_error());
    assert_eq!(rig.reloads(), 1);
    assert_eq!(rig.shared.membership.contains(LIST, &uri), Some(true));
  }

  #[test]
  fn a_removal_that_took_only_some_of_the_rows_says_so() {
    let mut rig = Rig::new();
    let job = rig.send(Call::RemoveAt {
      playlist: LIST.into(),
      items: uris(3).into_iter().zip(0..).collect(),
    });
    rig.answer(job, 2, None);
    assert!(rig.message().starts_with("Only 2 of 3 songs were removed"));
  }

  #[test]
  fn a_refused_rename_puts_the_old_name_back_unless_a_newer_one_waits() {
    let mut rig = Rig::new();
    let rename = |name: &str| Call::RenamePlaylist {
      playlist: LIST.into(),
      name: name.into(),
    };
    let name = |rig: &Rig| rig.app.all_playlists()[0].name.clone();
    let job = rig.send(rename("Mine again"));
    assert_eq!(name(&rig), "Mine again", "a rebuild shows the new name");
    // An unrelated error is no answer.
    rig.app.set_error_status_message("The device is gone", 5);
    rig.publisher.publish(&rig.app, Instant::now());
    assert_eq!(name(&rig), "Mine again");
    rig.answer(job, 0, Some("no"));
    assert_eq!(name(&rig), "Mine");
    let first = rig.send(rename("One"));
    let second = rig.send(rename("Two"));
    rig.answer(first, 0, Some("no"));
    assert_eq!(name(&rig), "Two");
    rig.answer(second, 0, None);
    assert_eq!(name(&rig), "Two");
  }

  #[test]
  fn a_playlist_list_read_before_the_answer_undoes_neither_a_rename_nor_a_deletion() {
    let mut rig = Rig::new();
    let before = rig.app.library_moves_answered();
    let old = || vec![playlist_info("a", "Mine", "me", false)];
    let rename = Call::RenamePlaylist {
      playlist: LIST.into(),
      name: "New".into(),
    };
    let job = rig.send(rename);
    let mut list = old();
    rig.app.keep_own_edits(&mut list, before);
    assert_eq!(list[0].name, "New", "under way");
    rig.answer(job, 0, None);
    let mut list = old();
    rig.app.keep_own_edits(&mut list, before);
    assert_eq!(list[0].name, "New", "answered since");
    let delete = Call::DeletePlaylist {
      playlist: LIST.into(),
      name: "New".into(),
    };
    let job = rig.send(delete);
    let mut list = old();
    rig.app.keep_own_edits(&mut list, before);
    assert_eq!(list.len(), 1, "not deleted yet");
    rig.answer(job, 0, None);
    rig.app.keep_own_edits(&mut list, before);
    assert!(list.is_empty());
  }

  #[test]
  fn a_playlist_is_only_forgotten_once_spotify_deleted_it() {
    let mut rig = Rig::new();
    let delete = Call::DeletePlaylist {
      playlist: LIST.into(),
      name: "Mine".into(),
    };
    let job = rig.send(delete.clone());
    rig.answer(job, 0, Some("no connection"));
    assert_eq!(rig.app.all_playlists().len(), 1);
    assert_eq!(rig.shown(), ["A", "B", "C"]);
    assert!(rig.shared.take_answers().is_empty(), "the page stays open");
    assert_eq!(rig.message(), "Could not remove Mine: no connection");
    let job = rig.send(delete);
    rig.answer(job, 0, None);
    assert!(rig.app.all_playlists().is_empty());
    let deleted = Answer::Deleted {
      playlist: LIST.into(),
    };
    assert_eq!(rig.shared.take_answers(), [deleted]);
  }

  #[test]
  fn an_unliked_song_leaves_the_liked_songs_and_a_refusal_brings_it_back() {
    let mut rig = Rig::new();
    let tracks: Vec<_> = (0..3)
      .map(|n| demo::track(["L", "M", "N"][n], "x", n as u32))
      .collect();
    for track in &tracks {
      let id = track.id.clone().unwrap();
      rig.app.liked_song_ids_set_mut().insert(id);
    }
    let gone = tracks[1].uri.clone().unwrap();
    rig
      .app
      .saved_tracks_mut()
      .upsert_page_by_offset(crate::core::pagination::Paged {
        items: tracks,
        limit: 50,
        total: 3,
        ..Default::default()
      });
    rig.app.note_display_changes();
    rig.publisher.publish(&rig.app, Instant::now());
    let shown = |rig: &Rig| {
      let snapshot = rig.shared.snapshot();
      let view = snapshot.collections.liked.clone().unwrap();
      let names: Vec<_> = view.tracks.iter().map(|track| track.name.clone()).collect();
      (names.concat(), view.total, snapshot.liked.len())
    };
    assert_eq!(shown(&rig), ("LMN".into(), 3, 3));
    let unlike = || Call::SetLiked {
      uris: vec![gone.clone()],
      liked: false,
    };
    let job = rig.send(unlike());
    assert_eq!(shown(&rig), ("LN".into(), 2, 2), "at once");
    rig.answer(job, 0, Some("no"));
    assert_eq!(shown(&rig), ("LMN".into(), 3, 3), "refused");
    // Twice in a row: the second one is not a like.
    for _ in 0..2 {
      let job = rig.send(unlike());
      rig.answer(job, 1, None);
      assert_eq!(shown(&rig), ("LN".into(), 2, 2));
    }
  }
}
