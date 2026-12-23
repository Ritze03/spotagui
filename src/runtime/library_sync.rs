//! Keeps what the window holds of the user's library whole and current, beside the engine's own
//! queue (the IoEvent pump): it tries again what the start could not load ([`CatchUp`]), reads
//! the later pages of a saved list, and the songs liked since the Liked Songs were loaded
//! ([`Reads`]).
//!
//! *Why not the pump:* it is serial and carries play, pause and skip; a library of many pages, or
//! a connection attempt that has to time out, would hold those back. The requests go through the
//! shared funnel, so its pacing and its rate-limit window hold here too.

use crate::core::action::ListTarget;
use crate::core::app::{App, PluginDataKind};
use crate::core::pagination::Paged;
use crate::core::plugin_api::{ArtistInfo, ShowInfo, TrackInfo};
use crate::infra::network::mapping::{map_cursor_page, map_page, saved_album_info};
use crate::infra::network::requests::{spotify_api_request_json_for, spotify_get_typed_for};
use crate::infra::network::IoEvent;
use anyhow::Result;
use rspotify::model::{CursorBasedPage, FullArtist, Page, SavedAlbum, SavedTrack, Show};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

/// How long after the start, or after the connection, what is missing is first asked for again.
const FIRST: Duration = Duration::from_secs(30);
/// The longest pause between two tries while Spotify does not answer at all.
const OFFLINE_PAUSE: Duration = Duration::from_secs(5 * 60);

/// Asks again for what the start could not load, with growing pauses. One silent request goes
/// ahead ([`reachable`]): only when Spotify answers it are the missing parts asked for, so a
/// window without network does not show an error at every try.
#[derive(Default)]
pub struct CatchUp {
  next_at: Option<Instant>,
  pause: Duration,
  asking: bool,
}

impl CatchUp {
  /// Whether to find out now if Spotify answers; the caller reports with [`CatchUp::answered`].
  pub fn due(&mut self, missing: bool, now: Instant) -> bool {
    if !missing {
      *self = CatchUp::default();
      return false;
    }
    let at = *self.next_at.get_or_insert(now + FIRST);
    if self.asking || now < at {
      return false;
    }
    self.asking = true;
    true
  }

  /// While Spotify answers and a part still does not come, the pauses grow without a limit: each
  /// try then shows its error.
  pub fn answered(&mut self, reachable: bool, now: Instant) {
    self.asking = false;
    self.pause = (self.pause * 2).max(FIRST * 2);
    if !reachable {
      self.pause = self.pause.min(OFFLINE_PAUSE);
    }
    self.next_at = Some(now + self.pause);
  }
}

/// Whether Spotify answers.
pub async fn reachable() -> bool {
  let me = spotify_api_request_json_for(reqwest::Method::GET, "me", &[], None).await;
  if let Err(e) = &me {
    log::debug!("[library] Spotify does not answer yet: {e}");
  }
  me.is_ok()
}

/// The requests for the parts of the account and the library that never loaded.
fn missing(app: &App) -> Vec<IoEvent> {
  let library = app.library();
  let parts = [
    (app.user().is_none(), IoEvent::GetUser),
    (app.playlists().is_none(), IoEvent::GetPlaylists),
    (
      library.saved_albums.pages.is_empty(),
      IoEvent::GetCurrentUserSavedAlbums(None),
    ),
    (
      library.saved_artists.pages.is_empty(),
      IoEvent::GetFollowedArtists(None),
    ),
    (
      library.saved_shows.pages.is_empty(),
      IoEvent::GetCurrentUserSavedShows(None),
    ),
  ];
  let parts = parts.into_iter().filter(|(missing, _)| *missing);
  parts.map(|(_, event)| event).collect()
}

/// Whether anything the start asks for is still missing on a connected session.
pub fn incomplete(app: &App) -> bool {
  app.spotify_connected && (app.discover_view().shelves.is_none() || !missing(app).is_empty())
}

/// Asks for everything that is missing.
pub fn ask_missing(app: &mut App) {
  if !app.spotify_connected {
    return;
  }
  for event in missing(app) {
    app.dispatch(event);
  }
  if app.discover_view().shelves.is_none() {
    app.fetch_discover();
  }
}

/// How many entries one request asks for (Spotify's limit).
const PAGE: u32 = 50;
/// How long a read rests after a failed request before it can be started again.
const REST: Duration = Duration::from_secs(30);
/// How long Spotify may take to list a song it just accepted as liked.
const LIKE_LAG: Duration = Duration::from_secs(2);

/// The background reads under way, at most one per list.
#[derive(Default)]
pub struct Reads(Vec<(ListTarget, JoinHandle<()>)>);

impl Reads {
  fn start<F>(&mut self, target: ListTarget, read: impl FnOnce() -> F)
  where
    F: std::future::Future<Output = Result<()>> + Send + 'static,
  {
    self.0.retain(|(_, task)| !task.is_finished());
    if self.0.iter().any(|(held, _)| *held == target) {
      return;
    }
    let read = read();
    let task = tokio::spawn(async move {
      if let Err(e) = read.await {
        log::debug!("[library] {target:?} not read whole: {e}");
        tokio::time::sleep(REST).await;
      }
    });
    self.0.push((target, task));
  }

  /// Reads the rest of a saved list; false for a list that is not one of them.
  pub fn rest_of(&mut self, app: &Arc<Mutex<App>>, target: ListTarget) -> bool {
    let ours = matches!(
      target,
      ListTarget::SavedAlbums | ListTarget::SavedShows | ListTarget::SavedArtists
    );
    if ours {
      self.start(target, || read_rest(Arc::clone(app), target));
    }
    ours
  }

  /// Reads the songs liked since the Liked Songs were loaded, when there are any.
  pub fn new_likes(&mut self, app: &App, shared: &Arc<Mutex<App>>) {
    if app.liked_songs_behind() {
      self.start(ListTarget::SavedTracks, || {
        read_new_likes(Arc::clone(shared))
      });
    }
  }
}

/// Where the next page of `target` starts (an offset, or the last artist's id), with the mark
/// that changes when the list was started over meanwhile. `None` when the list is whole.
fn next_page(app: &App, target: ListTarget) -> Option<(String, u64)> {
  fn offset<T>(pages: &[Paged<T>]) -> Option<String> {
    let last = pages.last().filter(|page| page.has_next())?;
    Some((last.offset + last.limit).to_string())
  }
  let marks = &app.plugin_data_generations;
  match target {
    ListTarget::SavedAlbums => Some((
      offset(&app.library().saved_albums.pages)?,
      marks.get(PluginDataKind::SavedAlbums),
    )),
    ListTarget::SavedShows => Some((
      offset(&app.library().saved_shows.pages)?,
      marks.get(PluginDataKind::SavedShows),
    )),
    ListTarget::SavedArtists => Some((
      app.next_saved_artists_cursor()?,
      app.saved_artists_prefetch_generation() as u64,
    )),
    ListTarget::PlaylistTracks | ListTarget::SavedTracks | ListTarget::ShowEpisodes => None,
  }
}

#[derive(serde::Deserialize)]
struct Following {
  artists: CursorBasedPage<FullArtist>,
}

/// Reads the pages of `target` that are missing, one after the other. A page that comes after the
/// list was started over (a refresh, a save) is dropped and the walk goes on from the new list.
async fn read_rest(app: Arc<Mutex<App>>, target: ListTarget) -> Result<()> {
  /// An empty page ends the list, whatever it says of a next one.
  fn sealed<T>(mut page: Paged<T>) -> Paged<T> {
    if page.items.is_empty() || page.limit == 0 {
      page.next = None;
    }
    page
  }
  loop {
    let Some(at) = next_page(&*app.lock().await, target) else {
      return Ok(());
    };
    let limit = ("limit", PAGE.to_string());
    let from = ("offset", at.0.clone());
    match target {
      ListTarget::SavedAlbums => {
        let page: Page<SavedAlbum> = spotify_get_typed_for("me/albums", &[limit, from]).await?;
        let page = sealed(map_page(&page, saved_album_info));
        let mut app = app.lock().await;
        if next_page(&app, target) == Some(at) {
          app.store_saved_albums_page(page, false);
          app
            .plugin_data_generations
            .bump(PluginDataKind::SavedAlbums);
        }
      }
      ListTarget::SavedShows => {
        let page: Page<Show> = spotify_get_typed_for("me/shows", &[limit, from]).await?;
        let page = sealed(map_page(&page, |saved| ShowInfo::from(&saved.show)));
        let mut app = app.lock().await;
        if next_page(&app, target) == Some(at) {
          app.store_saved_shows_page(page, false);
          app.plugin_data_generations.bump(PluginDataKind::SavedShows);
        }
      }
      _ => {
        let query = [
          ("type", "artist".to_owned()),
          limit,
          ("after", at.0.clone()),
        ];
        let page: Following = spotify_get_typed_for("me/following", &query).await?;
        let mut page = map_cursor_page(&page.artists, |artist| ArtistInfo::from(artist));
        if page.items.is_empty() || page.cursor_after.as_ref() == Some(&at.0) {
          page.next = None;
        }
        let mut app = app.lock().await;
        if next_page(&app, target) == Some(at) {
          app.library_mut().saved_artists.add_pages(page);
          app.set_saved_artists_to_table_continuous();
        }
      }
    }
  }
}

/// Reads the top of the Liked Songs down to a song the loaded pages hold and puts it on top of
/// them. A song Spotify does not list yet is looked for once more.
async fn read_new_likes(app: Arc<Mutex<App>>) -> Result<()> {
  read_top_likes(&app).await?;
  if app.lock().await.liked_songs_behind() {
    tokio::time::sleep(LIKE_LAG).await;
    read_top_likes(&app).await?;
    app.lock().await.forget_new_likes();
  }
  Ok(())
}

async fn read_top_likes(app: &Arc<Mutex<App>>) -> Result<()> {
  // An own like or unlike, or a reload of the page, while the read runs makes it out of date.
  let mark = |app: &App| (app.saved_tracks_prefetch_generation, app.liked_state_epoch);
  let began = mark(&*app.lock().await);
  let mut fresh: Vec<TrackInfo> = Vec::new();
  let mut offset = 0;
  loop {
    let query = [("limit", PAGE.to_string()), ("offset", offset.to_string())];
    let page: Page<SavedTrack> = spotify_get_typed_for("me/tracks", &query).await?;
    let page = map_page(&page, |saved| TrackInfo::from(&saved.track));
    let mut app = app.lock().await;
    if mark(&app) != began {
      return Ok(());
    }
    let held = |track: &TrackInfo| {
      let mut pages = app.library().saved_tracks.pages.iter();
      track.id.is_some() && pages.any(|page| page.items.iter().any(|held| held.id == track.id))
    };
    let last = page.items.is_empty() || !page.has_next() || page.items.iter().any(held);
    offset = page.offset + page.limit.max(1);
    fresh.extend(page.items);
    if last {
      app.merge_new_likes(fresh, page.total);
      app
        .plugin_data_generations
        .bump(PluginDataKind::SavedTracks);
      return Ok(());
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::user_config::UserConfig;
  use crate::infra::network::metadata::tests::{fake_spotify_login, read_http_request};
  use serde_json::{json, Value};
  use tokio::io::AsyncWriteExt;

  fn at(t0: Instant, seconds: u64) -> Instant {
    t0 + Duration::from_secs(seconds)
  }

  #[test]
  fn what_is_missing_is_tried_again_with_growing_pauses_until_it_is_there() {
    let mut retry = CatchUp::default();
    let t0 = Instant::now();
    assert!(!retry.due(true, t0), "the start's own requests go first");
    assert!(!retry.due(true, at(t0, 29)));
    assert!(retry.due(true, at(t0, 30)));
    assert!(!retry.due(true, at(t0, 40)), "one at a time");
    retry.answered(false, at(t0, 40));
    assert!(!retry.due(true, at(t0, 99)));
    assert!(retry.due(true, at(t0, 100)), "60 s");
    retry.answered(false, at(t0, 100));
    assert!(!retry.due(true, at(t0, 219)));
    assert!(retry.due(true, at(t0, 220)), "120 s");
    // Offline for hours: never more than five minutes.
    let mut now = at(t0, 220);
    for _ in 0..6 {
      retry.answered(false, now);
      now += OFFLINE_PAUSE;
      assert!(retry.due(true, now));
    }
    // All there, and missing again later: from the start.
    assert!(!retry.due(false, now));
    assert!(!retry.due(true, now));
    assert!(retry.due(true, now + FIRST));
  }

  #[test]
  fn only_what_never_loaded_is_asked_for_again() {
    let (tx, events) = std::sync::mpsc::channel();
    let mut app = App::new(tx, UserConfig::new(), None);
    app.spotify_connected = false;
    assert!(!incomplete(&app), "without a login nothing is missing");
    app.spotify_connected = true;
    *app.playlists_mut() = Some(Paged::default());
    app.store_saved_albums_page(Paged::default(), true);
    app.store_saved_shows_page(Paged::default(), true);
    assert!(incomplete(&app));
    ask_missing(&mut app);
    let asked: Vec<IoEvent> = events.try_iter().collect();
    assert_eq!(asked.len(), 3);
    assert!(matches!(asked[0], IoEvent::GetUser));
    assert!(matches!(asked[1], IoEvent::GetFollowedArtists(None)));
    assert!(matches!(asked[2], IoEvent::GetMadeForYou));
    *app.user_mut() = Some(crate::core::test_helpers::user_info("me"));
    app
      .library_mut()
      .saved_artists
      .add_pages(Default::default());
    app.end_discover_fetch(Some(Vec::new()));
    app.note_display_changes();
    assert!(!incomplete(&app), "an empty library is a loaded one");
  }

  /// A Spotify that answers every request with what `answer` makes of its first line.
  async fn serve(answer: impl Fn(&str) -> Value + Send + 'static) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1/", listener.local_addr().unwrap());
    tokio::spawn(async move {
      loop {
        let (mut stream, _) = listener.accept().await.unwrap();
        let request = read_http_request(&mut stream).await;
        let body = answer(request.lines().next().unwrap_or_default()).to_string();
        let response = format!(
          "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
          body.len()
        );
        let _ = stream.write_all(response.as_bytes()).await;
      }
    });
    base
  }

  fn offset_of(line: &str) -> usize {
    let rest = line.split("offset=").nth(1).unwrap_or("0");
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().unwrap()
  }

  fn page(line: &str, total: usize, item: impl Fn(usize) -> Value) -> Value {
    let offset = offset_of(line);
    let end = (offset + PAGE as usize).min(total);
    json!({
      "href": "", "limit": PAGE, "offset": offset, "total": total, "previous": null,
      "next": (end < total).then_some("more"),
      "items": (offset..end).map(item).collect::<Vec<_>>(),
    })
  }

  fn id(n: usize) -> String {
    format!("{n:022}")
  }

  fn album(n: usize) -> Value {
    json!({
      "album_type": "album", "artists": [], "copyrights": [], "external_ids": {}, "external_urls": {}, "genres": [], "href": "",
      "id": id(n), "images": [], "name": format!("Album {n}"), "popularity": 0,
      "release_date": "2020", "release_date_precision": "year", "total_tracks": 0,
      "tracks": { "href": "", "items": [], "limit": 50, "next": null, "offset": 0,
                  "previous": null, "total": 0 },
    })
  }

  fn track(n: usize) -> Value {
    let mut album = album(n);
    album.as_object_mut().unwrap().remove("tracks");
    json!({
      "artists": [], "disc_number": 1, "duration_ms": 1000, "explicit": false, "popularity": 0,
      "external_ids": {}, "external_urls": {}, "href": "", "id": id(n), "is_local": false,
      "name": format!("Song {n}"), "track_number": 1, "type": "track", "album": album,
    })
  }

  fn saved(what: &str, value: Value) -> Value {
    json!({ "added_at": "2020-01-01T00:00:00Z", what: value })
  }

  #[tokio::test]
  async fn the_rest_of_the_saved_albums_is_read_to_the_end_and_a_restart_does_not_mix_in() {
    let base = serve(|line| page(line, 120, |n| saved("album", album(n)))).await;
    let (_login, _fake) = fake_spotify_login(base);
    let app = Arc::new(Mutex::new(App::default()));
    let first = |app: &mut App| {
      let paged: Page<SavedAlbum> =
        serde_json::from_value(page("offset=0", 120, |n| saved("album", album(n)))).unwrap();
      app.store_saved_albums_page(map_page(&paged, saved_album_info), true);
      app
        .plugin_data_generations
        .bump(PluginDataKind::SavedAlbums);
    };
    first(&mut *app.lock().await);
    let walk = tokio::spawn(read_rest(Arc::clone(&app), ListTarget::SavedAlbums));
    tokio::task::yield_now().await;
    first(&mut *app.lock().await);
    walk.await.unwrap().unwrap();
    let app = app.lock().await;
    let pages = &app.library().saved_albums.pages;
    let mut names: Vec<_> = pages
      .iter()
      .flat_map(|page| page.items.iter().map(|saved| saved.album.name.clone()))
      .collect();
    assert_eq!((pages.len(), names.len()), (3, 120));
    names.sort();
    names.dedup();
    assert_eq!(names.len(), 120);
    assert_eq!(next_page(&app, ListTarget::SavedAlbums), None);
  }

  #[tokio::test]
  async fn a_song_liked_elsewhere_reaches_the_loaded_liked_songs() {
    // The service has 60 songs: song 0 is new, the app loaded 1 to 59.
    let base = serve(|line| page(line, 60, |n| saved("track", track(n)))).await;
    let (_login, _fake) = fake_spotify_login(base);
    let mut app = App::default();
    let items: Vec<TrackInfo> = (1..60)
      .map(|n| TrackInfo {
        id: Some(id(n)),
        ..crate::egui_ui::demo::track(&format!("Song {n}"), "A", 1)
      })
      .collect();
    *app.liked_song_ids_set_mut() = (0..60).map(id).collect();
    app.saved_tracks_mut().add_pages(Paged {
      items,
      limit: 60,
      total: 59,
      ..Paged::default()
    });
    let shared = Arc::new(Mutex::new(app));
    let mut reads = Reads::default();
    reads.new_likes(&*shared.lock().await, &shared);
    assert!(reads.0.is_empty(), "nothing new, nothing read");
    shared.lock().await.note_new_like(&id(0));
    reads.new_likes(&*shared.lock().await, &shared);
    // The task itself rests after a failure: run the read to see its error.
    reads.0.pop().unwrap().1.abort();
    read_new_likes(Arc::clone(&shared)).await.unwrap();
    let app = shared.lock().await;
    let (tracks, _, _) = app.saved_tracks_prefix();
    let ids: Vec<_> = tracks.into_iter().filter_map(|track| track.id).collect();
    assert_eq!(ids, (0..60).map(id).collect::<Vec<_>>());
    assert_eq!(app.library().saved_tracks.pages[0].total, 60);
    assert!(!app.liked_songs_behind());
  }
}
