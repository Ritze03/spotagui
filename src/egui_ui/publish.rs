//! The engine's half of the one-way state flow. After each tick and each handled event the
//! loop calls [`Publisher::publish`]: it compares the display revisions with the last ones
//! it published, rebuilds only the views whose domain moved, and wakes the window. When
//! nothing moved it does no snapshot work at all. The window never locks `App`.

use super::cache::{pick, pick_partial, Backfill, Mosaics, Outcome, PageKey, Pages, Recents};
use super::catalogue;
use super::collections;
use super::link::Shared;
use super::local_match::Matcher;
use super::model::{
  quality_label, ChoiceOption, CollectionView, Collections, ConnectionView, HistoryView, HomeView,
  Kind, LibraryView, LyricLine, LyricsState, LyricsView, NowPlaying, Pairing, PartyPhase,
  PartyView, PlaybackEngine, PlaybackView, Position, PrefsView, QueueView, Repeat, RowButton,
  RowValue, SavedPlayback, SearchView, SettingRow, SettingsView, Snapshot, SoloistTexts,
  StatusView,
};
use super::queue_locals;
use crate::core::action::RepeatSetting;
use crate::core::app::{App, DisplayDomain, DisplayRevisions, SettingItem, SettingValue};
use crate::core::plugin_api::{
  device_list, queue_snapshot, recently_played_snapshot, PlayableInfo, PlaylistInfo,
  QueueItemSnapshot, QueueSnapshot, TrackInfo,
};
use rspotify::model::RepeatState;
use rspotify::prelude::Id as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What reading the first tracks of a playlist in the background came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Lookup {
  /// The covers of the first tracks, and whether those were all the tracks.
  Covers { covers: Vec<String>, complete: bool },
  /// This playlist cannot be read; go on with the others.
  Skip,
  /// The request failed in a way that may repeat: pause the run.
  Stop,
}

/// What the window's own read of the playing track found: the album and the credited artists
/// with ids (the engine's playback view holds names only).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Credits {
  pub album_id: Option<String>,
  pub artists: Vec<crate::core::plugin_api::ArtistRef>,
}

/// The revisions that matter to the views, one counter per view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
  playback: u64,
  lyrics: u64,
  queue: u64,
  history: u64,
  devices: u64,
  status: u64,
  settings: u64,
  connection: u64,
  party: u64,
  /// The library lists and the liked songs' count.
  library: u64,
  discover: u64,
  /// The collection pages: the track table, the album, the artist, the show, the liked songs
  /// (apart from the library), the liked marks, and the library lists they read their header
  /// facts and saved flags from.
  table: u64,
  album: u64,
  artist: u64,
  show: u64,
  liked_songs: u64,
  marks: u64,
  lists: u64,
  /// The last search's hits.
  search: u64,
}

impl Seen {
  pub fn of(revisions: &DisplayRevisions) -> Seen {
    let get = |domain| revisions.get(domain);
    Seen {
      playback: get(DisplayDomain::Playback),
      lyrics: get(DisplayDomain::Lyrics),
      queue: get(DisplayDomain::Queue),
      history: get(DisplayDomain::RecentlyPlayed),
      devices: get(DisplayDomain::Devices),
      status: get(DisplayDomain::Status),
      settings: get(DisplayDomain::Settings),
      // The user loads with the library, and a login finishing bumps the settings.
      connection: get(DisplayDomain::Library)
        .wrapping_add(get(DisplayDomain::Settings))
        .wrapping_add(get(DisplayDomain::Source)),
      party: get(DisplayDomain::Party),
      library: get(DisplayDomain::Library).wrapping_add(get(DisplayDomain::LikedSongs)),
      discover: get(DisplayDomain::Discover),
      table: get(DisplayDomain::TrackTable),
      album: get(DisplayDomain::Album),
      artist: get(DisplayDomain::Artist),
      show: get(DisplayDomain::Show),
      liked_songs: get(DisplayDomain::LikedSongs),
      marks: get(DisplayDomain::LikedMarks),
      lists: get(DisplayDomain::Library),
      search: get(DisplayDomain::Search),
    }
  }
}

/// Which views must be rebuilt.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Changes {
  pub playback: bool,
  pub lyrics: bool,
  pub queue: bool,
  pub history: bool,
  pub devices: bool,
  pub status: bool,
  pub settings: bool,
  pub connection: bool,
  pub party: bool,
  pub library: bool,
  pub discover: bool,
  pub table: bool,
  pub album: bool,
  pub artist: bool,
  pub show: bool,
  pub liked_songs: bool,
  pub marks: bool,
  pub lists: bool,
  pub search: bool,
}

impl Changes {
  /// Everything counts as changed before the first publish.
  pub fn between(before: Option<&Seen>, after: &Seen) -> Changes {
    let Some(before) = before else {
      return Changes {
        playback: true,
        lyrics: true,
        queue: true,
        history: true,
        devices: true,
        status: true,
        settings: true,
        connection: true,
        party: true,
        library: true,
        discover: true,
        table: true,
        album: true,
        artist: true,
        show: true,
        liked_songs: true,
        marks: true,
        lists: true,
        search: true,
      };
    };
    Changes {
      playback: before.playback != after.playback,
      lyrics: before.lyrics != after.lyrics,
      queue: before.queue != after.queue,
      history: before.history != after.history,
      devices: before.devices != after.devices,
      status: before.status != after.status,
      settings: before.settings != after.settings,
      connection: before.connection != after.connection,
      party: before.party != after.party,
      library: before.library != after.library,
      discover: before.discover != after.discover,
      table: before.table != after.table,
      album: before.album != after.album,
      artist: before.artist != after.artist,
      show: before.show != after.show,
      liked_songs: before.liked_songs != after.liked_songs,
      marks: before.marks != after.marks,
      lists: before.lists != after.lists,
      search: before.search != after.search,
    }
  }

  pub fn any(&self) -> bool {
    *self != Changes::default()
  }
}

/// Fills the snapshot from the last session's page files, marking those views stale. Playback
/// is shown paused with the saved playhead, whatever it was doing when it was saved.
pub fn restore(snapshot: &mut Snapshot, pages: &Pages, now: Instant) {
  if let Some(saved) = pages.load::<SavedPlayback<PlaybackView>>(&PageKey::Playback) {
    let mut view = saved.view;
    if let Some(item) = view.item.as_mut() {
      item.is_playing = false;
    }
    snapshot.playback = Arc::new(view);
    snapshot.position = Position::new(saved.position_ms, now);
    snapshot.stale.playback = true;
  }
  if let Some(view) = pages.load::<QueueView>(&PageKey::Queue) {
    snapshot.queue = Arc::new(view);
    snapshot.stale.queue = true;
  }
  if let Some(view) = pages.load::<HistoryView>(&PageKey::History) {
    snapshot.history = Arc::new(view);
    snapshot.stale.history = true;
  }
  if let Some(view) = pages.load::<HomeView>(&PageKey::Home) {
    snapshot.home = Arc::new(view);
    snapshot.stale.home = true;
  }
  if let Some(view) = pages.load::<LibraryView>(&PageKey::Library) {
    snapshot.library = Arc::new(view);
    snapshot.stale.library = true;
  }
}

pub struct Publisher {
  shared: Arc<Shared>,
  pages: Arc<Pages>,
  seen: Option<Seen>,
  position: Option<Position>,
  playback: Option<Arc<PlaybackView>>,
  settings: Option<Arc<SettingsView>>,
  prefs: Option<Arc<PrefsView>>,
  /// The four covers of each opened playlist that has no picture of its own.
  mosaics: Mosaics,
  /// A playlist's mosaic changed since the views were last rebuilt.
  mosaics_moved: bool,
  /// When each playlist was last played or opened here.
  recents: Recents,
  /// The playing context the last playback build saw, so only a change counts as playing.
  playing_context: Option<String>,
  /// A playlist was touched since the Library was last rebuilt.
  recents_moved: bool,
  backfill: Backfill,
  /// The credits read for the playing tracks so far (a handful: it is cleared when it grows).
  credits: std::collections::HashMap<String, Credits>,
  /// The uri the memory lookup of the playing track last missed (`MemoryLookup`).
  lookup: MemoryLookup,
  /// The local song held on screen while the player still holds the old Spotify song (`Bridge`).
  bridge: Bridge,
  /// The track whose credits were asked for last: asked once, whatever the answer.
  credits_asked: Option<String>,
  /// A credits lookup came back: the playback view is rebuilt.
  credits_moved: bool,
  /// The tracks the Info dialog asked details of, oldest first (the last few are published).
  info_watch: Vec<String>,
  /// What the info view was last built from, so a tick with nothing new builds nothing.
  info_key: Option<InfoKey>,
  /// The `search_page_revision` the search page's lists were last built at.
  search_page_revision: Option<u64>,
  /// Since when a playlist's reload (after a move, add or removal) shows fewer rows than the
  /// page held: the held rows stay up meanwhile (`collections`).
  reload_hold: Option<Instant>,
  /// The playlist whose rows were left alone during a hold because the window was editing it: they
  /// are looked at again once the edit is answered.
  hold_skipped: Option<String>,
  /// The engine's playlists were whole (settled) at some build: from then on the playlist section
  /// of the Library is held while they are in between (`App::playlists_settled`). Until then (the
  /// first load, or only last session's page) page one shows early.
  library_complete: bool,
  /// The last Library build held its playlist section: it is rebuilt when the engine settles,
  /// whether or not anything else moved.
  library_hold: bool,
  /// What matches the local rows of an open playlist to the music folder's files (set by the
  /// runtime when a scan ends or the folder changes).
  matcher: Matcher,
  /// The matcher changed since the open playlist was last built: its local rows resolve again.
  locals_moved: bool,
  /// The engine's `track_info_revision` at the last build: a playlist page's local entries arrive
  /// under it, after the rows themselves.
  info_revision: Option<u64>,
  /// When the playhead was last saved.
  playhead_saved: Option<Instant>,
}

/// How often a playing song's playhead is saved.
const PLAYHEAD_SAVE: Duration = Duration::from_secs(15);

/// What [`InfoView`] depends on, cheap to compare.
#[derive(Debug, Clone, PartialEq, Eq)]
struct InfoKey {
  revision: u64,
  watched: usize,
  playlist: Option<String>,
  rows: usize,
}

impl Publisher {
  pub fn new(shared: Arc<Shared>, pages: Arc<Pages>) -> Self {
    let mosaics = Mosaics::load(&pages);
    let recents = Recents::load(&pages);
    Publisher {
      mosaics,
      mosaics_moved: false,
      recents,
      playing_context: None,
      recents_moved: false,
      backfill: Backfill::default(),
      credits: Default::default(),
      lookup: MemoryLookup::default(),
      bridge: Bridge::default(),
      credits_asked: None,
      credits_moved: false,
      info_watch: Vec::new(),
      info_key: None,
      search_page_revision: None,
      reload_hold: None,
      hold_skipped: None,
      library_complete: false,
      library_hold: false,
      matcher: Matcher::default(),
      locals_moved: false,
      info_revision: None,
      playhead_saved: None,
      shared,
      pages,
      seen: None,
      position: None,
      playback: None,
      settings: None,
      prefs: None,
    }
  }

  /// The music folder's matcher changed (a scan ended, the folder was read again or changed): the
  /// open playlist's local rows resolve again at the next publish. One that resolves the same
  /// changes nothing.
  pub fn set_matcher(&mut self, matcher: Matcher) {
    if !self.matcher.same_as(&matcher) {
      self.matcher = matcher;
      self.locals_moved = true;
    }
  }

  /// The image-less playlist to read the first covers of now, if one is due: only with the
  /// library loaded and no playlist being opened, and never one that has a mosaic.
  pub fn backfill_next(&mut self, app: &App, now: Instant) -> Option<String> {
    if !app.spotify_connected || app.playlists().is_none() {
      return None;
    }
    // The library's image-less playlists first, then the Made For You ones (Spotify's own mixes
    // often come without a picture; they are not in the library, so they are asked for here).
    let imageless = |uri: &str, image: Option<&str>| {
      uri.starts_with("spotify:playlist:") && !crate::egui_ui::cache::has_picture(image)
    };
    let library = app
      .all_playlists()
      .iter()
      .filter(|playlist| {
        playlist.track_count > 0 && imageless(&playlist.uri, playlist.image_url.as_deref())
      })
      .map(|playlist| playlist.uri.as_str());
    let made = app
      .discover_view()
      .shelves
      .iter()
      .flat_map(|shelves| shelves.iter())
      .flat_map(|shelf| shelf.playlists.iter())
      .filter(|playlist| imageless(&playlist.uri, playlist.image_url.as_deref()))
      .map(|playlist| playlist.uri.as_str());
    let wanted = library.chain(made);
    let mosaics = &self.mosaics;
    self
      .backfill
      .next(now, app.pending_playlist_open.is_some(), wanted, |uri| {
        mosaics.cover_of(uri).is_some()
      })
  }

  /// The playing Spotify track whose album and artist ids the window does not hold yet: the
  /// engine's playback view carries names only, so the window asks once per track (through the
  /// request funnel, off the engine's thread) instead of guessing from lists it may not have.
  pub fn credits_next(&mut self, app: &App) -> Option<String> {
    if !app.spotify_connected {
      return None;
    }
    let uri = app
      .playback_view()
      .0
      .as_ref()?
      .item_uri
      .clone()
      .filter(|uri| uri.starts_with("spotify:track:"))?;
    if self.credits.contains_key(&uri) || self.credits_asked.as_deref() == Some(&uri) {
      return None;
    }
    self.credits_asked = Some(uri.clone());
    Some(uri)
  }

  /// The lookup of `uri` came back (`None`: it failed; the names stay unlinked).
  pub fn credits_done(&mut self, uri: &str, found: Option<Credits>) {
    let Some(found) = found else { return };
    if self.credits.len() >= 32 {
      self.credits.clear();
    }
    self.credits.insert(uri.to_owned(), found);
    self.credits_moved = true;
  }

  /// A playlist was played now. Opening its page does not count: a playlist that was only looked
  /// at is not "recently played" (round 4, N14).
  fn touch_playlist(&mut self, uri: &str) {
    if uri.starts_with("spotify:playlist:") && !self.recents.is_newest(uri) {
      self.recents.touch_now(uri);
      self.recents_moved = true;
    }
  }

  /// The engine began playing another playlist: that counts as playing it.
  fn note_playing_context(&mut self, app: &App, playback_moved: bool) {
    if !playback_moved {
      return;
    }
    let raw = app.playback_view().0.as_ref();
    let raw = raw.and_then(|snapshot| snapshot.context_uri.clone());
    self.playing_started(context_shown(app, raw));
  }

  /// The playing context is `context` now: a new playlist counts as played.
  fn playing_started(&mut self, context: Option<String>) {
    if context != self.playing_context {
      if let Some(uri) = &context {
        self.touch_playlist(uri);
      }
      self.playing_context = context;
    }
  }

  /// The lookup of `uri` came back. A mosaic the user's opening of the playlist made meanwhile
  /// is newer and stays.
  pub fn backfill_done(&mut self, uri: &str, result: Lookup, now: Instant) {
    let outcome = match result {
      Lookup::Covers { covers, complete } => {
        if self.mosaics.cover_of(uri).is_none() {
          let urls = || covers.iter().map(String::as_str);
          // A long playlist's first ten tracks may hold only two or three albums: show those
          // rather than an empty card (opening the playlist makes the real one).
          if let Some(four) = pick(urls(), complete).or_else(|| pick_partial(urls())) {
            self.mosaics_moved |= self.mosaics.set(uri.to_owned(), four);
          }
        }
        Outcome::Read
      }
      Lookup::Skip => Outcome::Skip,
      Lookup::Stop => Outcome::Stop,
    };
    self.backfill.done(uri, &outcome, now);
  }

  /// The engine is stopping: save the playhead where it ended.
  pub fn finish(&self, app: &App) {
    // An idle engine never overwrites the last played track.
    if let Some(view) = self.playback.as_ref().filter(|view| view.item.is_some()) {
      self.store_playback(view, app);
    }
    self.pages.flush();
  }

  /// Saves the playhead of a playing song every [`PLAYHEAD_SAVE`]; a paused one was saved when it
  /// paused.
  ///
  /// Why: a process that is killed or crashes runs no `finish`, and the views only change with
  /// the song, so the next start resumed minutes back.
  fn keep_playhead(&mut self, app: &App, now: Instant) {
    let due = (self.playhead_saved).is_none_or(|at| now.duration_since(at) >= PLAYHEAD_SAVE);
    let playing = |view: &&PlaybackView| view.item.as_ref().is_some_and(|item| item.is_playing);
    let Some(view) = self.playback.as_deref().filter(|view| due && playing(view)) else {
      return;
    };
    if app.playback_position_ms().is_some() {
      self.store_playback(view, app);
      self.playhead_saved = Some(now);
    }
  }

  fn store_playback(&self, view: &PlaybackView, app: &App) {
    let position_ms = app.playback_position_ms().map_or(0, |ms| ms as u64);
    self
      .pages
      .store(&PageKey::Playback, &SavedPlayback { view, position_ms });
  }

  /// Publishes what changed since the last call, and the playhead.
  /// A playlist was deleted: its play time, mosaic and saved page go, and the views rebuild.
  pub fn forget_playlist(&mut self, uri: &str) {
    self.recents_moved |= self.recents.forget(uri);
    self.mosaics_moved |= self.mosaics.forget(uri);
    self.pages.remove(&PageKey::Playlist(uri.to_owned()));
  }

  /// The Info dialog asked for this track: its details are published from now on.
  pub fn watch_details(&mut self, uri: &str) {
    self.info_watch.retain(|held| held != uri);
    self.info_watch.push(uri.to_owned());
    if self.info_watch.len() > 8 {
      self.info_watch.remove(0);
    }
    self.info_key = None;
  }

  /// The search page's lists, rebuilt only when the engine's `search_page_revision` moved.
  fn publish_search_page(&mut self, app: &App) {
    let revision = app.search_page_revision();
    if self.search_page_revision == Some(revision) {
      return;
    }
    self.search_page_revision = Some(revision);
    let view = search_page_view(app);
    if view != *self.shared.snapshot().search_page {
      self
        .shared
        .update(move |snapshot| snapshot.search_page = Arc::new(view));
    }
  }

  /// The track details, analysis progress and added-on dates, rebuilt only when what they read
  /// moved (the engine's `track_info_revision`, the open playlist, its row count).
  fn publish_info(&mut self, app: &App) {
    let playlist = app.current_playlist_track_table_id();
    let rows = app.playlist_track_positions.as_ref().map_or(0, Vec::len);
    let key = InfoKey {
      revision: app.track_info_revision(),
      watched: self.info_watch.len(),
      playlist: playlist.as_ref().map(|id| id.id().to_owned()),
      rows,
    };
    if self.info_key.as_ref() == Some(&key) {
      return;
    }
    self.info_key = Some(key);
    let progress = app.track_features_progress();
    let mut added = std::collections::HashMap::new();
    if let (Some(id), Some(positions)) = (&playlist, app.playlist_track_positions.as_ref()) {
      for &position in positions {
        if let Some(at) = app
          .playlist_item_meta(id.id(), position)
          .and_then(|meta| meta.added_at.clone())
        {
          added.insert(position, at);
        }
      }
    }
    let view = super::model::InfoView {
      details: self
        .info_watch
        .iter()
        .filter_map(|uri| app.track_details(uri).cloned())
        .collect(),
      analysis: super::model::AnalysisProgress {
        requested: progress.requested,
        done: progress.done,
        missing: progress.missing,
        failed: progress.failed,
        running: progress.running,
      },
      added_for: playlist.map(|id| format!("spotify:playlist:{}", id.id())),
      added,
    };
    if view != *self.shared.snapshot().info {
      self
        .shared
        .update(move |snapshot| snapshot.info = Arc::new(view));
    }
  }

  pub fn publish(&mut self, app: &App, now: Instant) {
    self.publish_views(app, now);
    self.publish_info(app);
    self.publish_search_page(app);
    self.publish_position(app, now);
    self.keep_playhead(app, now);
  }

  fn publish_views(&mut self, app: &App, now: Instant) {
    let seen = Seen::of(&app.display_revisions());
    let mut changes = Changes::between(self.seen.as_ref(), &seen);
    self.seen = Some(seen);
    // The playlist data is in between (a move was dropped, a refresh is running): whatever the
    // Library shows is kept, and rebuilt from the engine once it settles, even when nothing else
    // moved in between (a refused move puts its card back then).
    if self.library_complete && !app.playlists_settled() {
      self.library_hold = true;
    }
    if std::mem::take(&mut self.credits_moved) {
      changes.playback = true;
    }
    // A song the lookup missed may be in the queue or the table by now.
    if changes.queue || changes.table {
      self.lookup.forget();
    }
    // The held local song's limit ran out: the build shows what the player reports.
    if self.bridge.due(now) {
      changes.playback = true;
    }
    // A playlist page's local entries are recorded under the engine's `track_info_revision`,
    // which also moves for details and features: only a playlist with local rows is rebuilt for it.
    let info_revision = app.track_info_revision();
    let entries_moved = self.info_revision != Some(info_revision)
      && self
        .shared
        .snapshot()
        .collections
        .playlist
        .as_ref()
        .is_some_and(|view| view.tracks.iter().any(|track| track.is_local));
    self.info_revision = Some(info_revision);
    let hold_due = self.hold_due(now);
    if !changes.any()
      && !self.mosaics_moved
      && !self.recents_moved
      && !hold_due
      && !(self.library_hold && app.playlists_settled())
      && !self.locals_moved
      && !entries_moved
    {
      return;
    }
    self.note_playing_context(app, changes.playback);
    // First: an opened playlist's rows may give it a mosaic, which every view that shows the
    // playlist's cover then carries.
    let collections = self.collections(app, &changes, now, entries_moved || hold_due);
    if std::mem::take(&mut self.recents_moved) {
      changes.library = true;
      self.recents.save(&self.pages);
    }
    if std::mem::take(&mut self.mosaics_moved) {
      changes.library = true;
      changes.playback = true;
      changes.search = true;
      self.mosaics.save(&self.pages);
    }
    // The library moves the playing playlist's cover in, so it rebuilds this view too; one that
    // came out the same publishes nothing.
    let engine_playback = (changes.playback || changes.connection)
      .then(|| {
        playback_view(
          app,
          &self.mosaics,
          &self.credits,
          &mut self.lookup,
          &mut self.bridge,
          now,
        )
      })
      .filter(|view| self.playback.as_deref() != Some(view))
      .map(Arc::new);
    // What the window shows now is last session's, still marked stale: the engine may hold
    // nothing until the first play (Soloist and Spotify report no track for a paused, idle
    // device), and "nothing" must not wipe the track Play would resume.
    let held = self.shared.engine_snapshot();
    let mut waiting = held.stale.playback && held.playback.item.is_some();
    let playback = engine_playback.map(|view| {
      let shown = if view.item.is_none() && waiting {
        (Arc::new(remembered(&view, &held.playback)), true)
      } else {
        waiting = false;
        (Arc::clone(&view), false)
      };
      (view, shown)
    });
    // Only a real track is saved: an idle engine never overwrites the last played one.
    if let Some((view, _)) = &playback {
      if view.item.is_some() {
        self.store_playback(view, app);
        self.playhead_saved = Some(now);
      }
      self.playback = Some(Arc::clone(view));
    }
    let playback = playback.map(|(_, shown)| shown);
    // The same for the lists: an empty one the engine has not filled yet keeps last session's.
    // A pending switch's rows depend on the shuffle, which only moves the playback view.
    let queue = (changes.queue || (changes.playback && app.pending_context_switch().is_some()))
      .then(|| {
        let held = self.shared.engine_snapshot();
        let scanned = held
          .collections
          .local
          .as_ref()
          .map_or(&[][..], |list| &list.tracks[..]);
        let mut view = queue_view(app, scanned);
        saved_coming(&mut view, &self.pages);
        view
      })
      .filter(|view| !(waiting && view.len() == 0 && held.stale.queue))
      // Like every view here: one that came out the same publishes nothing (a stale one is fresh
      // from now on, which does show).
      .filter(|view| held.stale.queue || *view != *held.queue)
      .map(Arc::new);
    if let Some(view) = &queue {
      self.pages.store(&PageKey::Queue, &**view);
    }
    let history = changes
      .history
      .then(|| history_view(app))
      .filter(|view| {
        !(view.tracks.is_empty() && held.stale.history && app.recently_played.is_none())
      })
      .filter(|view| held.stale.history || *view != *held.history)
      .map(Arc::new);
    if let Some(view) = &history {
      self.pages.store(&PageKey::History, &**view);
    }
    let (library, home, fresh) = self.catalogue(app, &changes);
    // `liked_songs` too: the answer to a like moves it even when it changed no mark, and takes
    // back what the window showed.
    let liked = ((changes.marks || changes.liked_songs)
      && !self.shared.editing(super::link::LIKED_LIST))
    .then(|| collections::liked_ids(app))
    .filter(|ids| *ids != *self.shared.engine_snapshot().liked)
    .map(Arc::new);
    // The liked marks bump the search revision too; hits that came out the same publish nothing.
    let search = changes
      .search
      .then(|| {
        let mut view = search_view(app);
        for playlist in &mut view.playlists {
          playlist.image_url = self
            .mosaics
            .dress(&playlist.uri, playlist.image_url.as_deref());
        }
        view
      })
      .filter(|view| *view != *self.shared.engine_snapshot().search)
      .map(Arc::new);
    let devices = changes
      .devices
      .then(|| device_list(app))
      .filter(|view| *view != *held.devices)
      .map(Arc::new);
    // The lines change a few times a track; a rebuild that came out the same publishes nothing.
    let lyrics = changes
      .lyrics
      .then(|| lyrics_view(app))
      .filter(|view| *view != *self.shared.engine_snapshot().lyrics)
      .map(Arc::new);
    let status = changes
      .status
      .then(|| status_view(app))
      .filter(|view| *view != *held.status)
      .map(Arc::new);
    // The Soloist state moves with the settings, the status line (pairing, a finished download)
    // and the playback (the stream measured); a rebuilt view that came out the same publishes nothing.
    let settings = (changes.settings || changes.status || changes.playback)
      .then(|| settings_view(app))
      .filter(|view| self.settings.as_deref() != Some(view))
      .map(Arc::new);
    if let Some(view) = &settings {
      self.settings = Some(Arc::clone(view));
    }
    let prefs = (changes.settings || changes.connection)
      .then(|| prefs_view(app))
      .filter(|view| self.prefs.as_deref() != Some(view))
      .map(Arc::new);
    if let Some(view) = &prefs {
      self.prefs = Some(Arc::clone(view));
    }
    let connection = changes
      .connection
      .then(|| connection_view(app))
      .filter(|view| *view != *held.connection)
      .map(Arc::new);
    // The failure text lives in the status and the Spotify session in the connection; a rebuild
    // that came out the same publishes nothing.
    let party = (changes.party || changes.status || changes.connection)
      .then(|| party_view(app))
      .filter(|view| *view != *self.shared.engine_snapshot().party)
      .map(Arc::new);
    let fresh = fresh && (held.stale.library || held.stale.home);
    let shows = playback.is_some()
      || queue.is_some()
      || history.is_some()
      || library.is_some()
      || home.is_some()
      || fresh
      || collections.is_some()
      || liked.is_some()
      || search.is_some()
      || lyrics.is_some()
      || devices.is_some()
      || status.is_some()
      || settings.is_some()
      || prefs.is_some()
      || connection.is_some()
      || party.is_some();
    // An update draws the whole window again: not for revisions that moved without a visible change.
    if !shows {
      return;
    }
    self.shared.update(move |snapshot: &mut Snapshot| {
      if let Some((view, stale)) = playback {
        snapshot.playback = view;
        snapshot.stale.playback = stale;
      }
      if let Some(view) = queue {
        snapshot.queue = view;
        snapshot.stale.queue = false;
      }
      if let Some(view) = history {
        snapshot.history = view;
        snapshot.stale.history = false;
      }
      if let Some(view) = library {
        snapshot.library = view;
      }
      if let Some(view) = home {
        snapshot.home = view;
      }
      if fresh {
        // The playlists are the main section: once they are in, the pages are no longer last session's.
        snapshot.stale.library = false;
        snapshot.stale.home = false;
      }
      if let Some(view) = collections {
        snapshot.collections = view;
      }
      if let Some(ids) = liked {
        snapshot.liked = ids;
      }
      if let Some(view) = search {
        snapshot.search = view;
      }
      if let Some(view) = lyrics {
        snapshot.lyrics = view;
      }
      if let Some(view) = devices {
        snapshot.devices = view;
      }
      if let Some(view) = status {
        snapshot.status = view;
      }
      if let Some(view) = settings {
        snapshot.settings = view;
      }
      if let Some(view) = prefs {
        snapshot.prefs = view;
      }
      if let Some(view) = connection {
        snapshot.connection = view;
      }
      if let Some(view) = party {
        snapshot.party = view;
      }
    });
  }

  /// The Home and Library views when something they read moved and they came out different from
  /// the ones on screen, and whether the engine has loaded the playlists (the pages are fresh).
  /// A changed view is also saved as a page snapshot.
  fn catalogue(
    &mut self,
    app: &App,
    changes: &Changes,
  ) -> (Option<Arc<LibraryView>>, Option<Arc<HomeView>>, bool) {
    let fresh = app.playlists().is_some();
    let settled = app.playlists_settled();
    let release = self.library_hold && settled;
    if !(changes.library || changes.discover || changes.history || release) {
      return (None, None, false);
    }
    let hold = !settled && self.library_complete;
    self.library_hold = hold;
    if settled && fresh {
      self.library_complete = true;
    }
    let before = self.shared.snapshot();
    let mut library = catalogue::library_view(app, &before.library, hold).0;
    catalogue::dress(&mut library, &self.mosaics);
    library.played = self.recents.times();
    let home = catalogue::home_view(
      &library,
      app.discover_view().shelves.as_deref(),
      app
        .recently_played
        .as_ref()
        .map(|page| page.items.as_slice()),
      &before.home,
    );
    let mut home = home;
    catalogue::dress_home(&mut home, &self.mosaics);
    let library = (library != *before.library).then(|| Arc::new(library));
    let home = (home != *before.home).then(|| Arc::new(home));
    if let Some(view) = &library {
      self.pages.store(&PageKey::Library, &**view);
    }
    if let Some(view) = &home {
      self.pages.store(&PageKey::Home, &**view);
    }
    (library, home, fresh)
  }

  /// Whether a held playlist must be looked at though its rows did not move: its time is up, or an
  /// edit that kept it from being read was answered. Anything else that ends a hold moves a
  /// revision, so the whole view is not built again on every tick of a long reload.
  fn hold_due(&mut self, now: Instant) -> bool {
    let Some(since) = self.reload_hold else {
      self.hold_skipped = None;
      return false;
    };
    let answered = self
      .hold_skipped
      .as_deref()
      .is_some_and(|list| !self.shared.editing(list));
    if answered {
      self.hold_skipped = None;
    }
    answered || now.saturating_duration_since(since) >= RELOAD_HOLD
  }

  /// The collection pages' content when one of the five views moved (a builder that finds nothing
  /// it can vouch for leaves the published one in place). Each changed view is saved as a page
  /// snapshot under its own key.
  fn collections(
    &mut self,
    app: &App,
    changes: &Changes,
    now: Instant,
    playlist_due: bool,
  ) -> Option<Arc<Collections>> {
    // A liked mark or a library list moving touches the header facts and hearts of every kind.
    let shared = changes.lists || changes.marks;
    type Builder = fn(&App) -> Option<CollectionView>;
    let builders: [(Kind, bool, Builder); 5] = [
      (
        Kind::Playlist,
        changes.table || shared || std::mem::take(&mut self.locals_moved) || playlist_due,
        collections::playlist_view,
      ),
      (
        Kind::Album,
        changes.album || shared,
        collections::album_view,
      ),
      (
        Kind::Artist,
        changes.artist || shared,
        collections::artist_view,
      ),
      (
        Kind::Podcast,
        changes.show || shared,
        collections::show_view,
      ),
      (
        Kind::Liked,
        changes.liked_songs || changes.marks,
        collections::liked_view,
      ),
    ];
    let mut next: Option<Collections> = None;
    let current = self.shared.snapshot().collections;
    for (kind, wanted, build) in builders {
      if !wanted {
        continue;
      }
      let Some(mut view) = build(app) else {
        if kind == Kind::Playlist {
          self.reload_hold = None;
        }
        continue;
      };
      // The window shows an edit that is not answered yet: the engine's rows are older. The answer
      // makes the engine publish the list again (`runtime/playlist_edits.rs`).
      if self.shared.editing(&view.key) {
        if kind == Kind::Playlist && self.reload_hold.is_some() {
          self.hold_skipped = Some(view.key);
        }
        continue;
      }
      if let Some(text) = self.shared.description(&view.key) {
        view.description = text;
      }
      if kind == Kind::Playlist {
        collections::resolve_locals(&mut view, app, &self.matcher);
        self.mosaics_moved |= collections::dress_playlist(&mut view, &mut self.mosaics);
      }
      if current.slot(kind).is_some_and(|held| **held == view) {
        if kind == Kind::Playlist {
          // The reload ended on what the page shows (a move's echo was right): its hold is over.
          self.reload_hold = None;
        }
        continue;
      }
      if kind == Kind::Playlist {
        let reloading = current.slot(kind).is_some_and(|held| {
          held.key == view.key && view.has_more && view.tracks.len() < held.tracks.len()
        });
        if reloading {
          // After a move, add or removal the engine reads the playlist again from its first
          // page. Its first pages are shorter than the list the page shows: publishing them
          // would shrink the table, the scroll area would clamp its offset and the page would
          // stay thrown up the list while the rest arrives. Keep the held rows until the reload
          // is as long (or whole), but not for ever: a read that stalls must not freeze the page.
          let since = *self.reload_hold.get_or_insert(now);
          if now.saturating_duration_since(since) < RELOAD_HOLD {
            continue;
          }
        }
        self.reload_hold = None;
      }
      // A list that is still paging in is saved when it opens (its first rows) and again once
      // complete, not after each of its pages: a long playlist would be encoded dozens of times.
      let opening = current.slot(kind).is_none_or(|held| held.key != view.key);
      if opening || !view.has_more {
        if let Some(key) = collections::page_key(view.kind, &view.key) {
          self.pages.store(&key, &view);
        }
      }
      *next
        .get_or_insert_with(|| (*current).clone())
        .slot_mut(kind) = Some(Arc::new(view));
    }
    next.map(Arc::new)
  }

  /// The position is no revision: send it every tick, and wake the window only when it jumped
  /// (a seek while paused), because a playing window repaints on its own.
  fn publish_position(&mut self, app: &App, now: Instant) {
    let Some(ms) = app.playback_position_ms() else {
      return;
    };
    // The remembered track keeps its remembered playhead until the engine reports a track.
    if self.shared.engine_snapshot().stale.playback {
      return;
    }
    let next = Position::new(ms as u64, now);
    let playing = app
      .playback_view()
      .0
      .as_ref()
      .is_some_and(|snapshot| snapshot.is_playing);
    let jumped = self
      .position
      .is_some_and(|previous| previous.jumped_to(&next, playing));
    self.position = Some(next);
    if jumped {
      self.shared.update(|snapshot| snapshot.position = next);
    } else {
      self
        .shared
        .update_quietly(|snapshot| snapshot.position = next);
    }
  }
}

/// How long a playlist's reload may keep the page's held rows up before its partial rows show.
pub(crate) const RELOAD_HOLD: std::time::Duration = std::time::Duration::from_secs(30);

/// How many hits of each kind are published: the dropdown lists a few of each.
const SEARCH_KEEP: usize = 10;

/// The engine's last search, from the same state the web page reads (`App::search_results`).
fn search_view(app: &App) -> SearchView {
  fn items<T: Clone>(page: &Option<crate::core::pagination::Paged<T>>) -> Vec<T> {
    page
      .as_ref()
      .map(|page| page.items.iter().take(SEARCH_KEEP).cloned().collect())
      .unwrap_or_default()
  }
  let results = app.search_results();
  SearchView {
    query: results.query.clone(),
    tracks: items(&results.tracks),
    artists: items(&results.artists),
    albums: items(&results.albums),
    playlists: items(&results.playlists),
    shows: items(&results.shows),
  }
}

/// The engine's deep search lists, as the window shows them.
fn search_page_view(app: &App) -> super::model::SearchPageView {
  use super::model::HitList;
  use crate::core::app::SearchList;
  fn list<T: Clone>(list: &SearchList<T>) -> HitList<T> {
    HitList {
      items: list.items.clone(),
      total: list.total,
      loading: list.loading,
      failed: list.failed,
      more: list.has_more(),
    }
  }
  let state = app.search_page();
  super::model::SearchPageView {
    query: state.query().map(str::to_owned),
    tracks: list(state.tracks()),
    artists: list(state.artists()),
    albums: list(state.albums()),
    playlists: list(state.playlists()),
    shows: list(state.shows()),
  }
}

/// The engine's view with the remembered track in it, paused: the engine's own volume, device
/// and modes stay, the item and the context's cover and name are last session's.
fn remembered(engine: &PlaybackView, last: &PlaybackView) -> PlaybackView {
  let mut view = engine.clone();
  view.item = last.item.clone().map(|mut item| {
    item.is_playing = false;
    item
  });
  view.context_image_url = last.context_image_url.clone();
  view.context_label = last.context_label.clone();
  view.context_uri = last.context_uri.clone();
  view
}

fn playback_view(
  app: &App,
  mosaics: &Mosaics,
  credits: &std::collections::HashMap<String, Credits>,
  lookup: &mut MemoryLookup,
  bridge: &mut Bridge,
  now: Instant,
) -> PlaybackView {
  let (snapshot, volume, device, liked, quality, _context) = app.playback_view();
  let known = snapshot
    .as_ref()
    .and_then(|snapshot| snapshot.item_uri.as_deref())
    .and_then(|uri| credits.get(uri));
  let reported = app.soloist_reported_uri();
  let mut item = snapshot.as_ref().map(|snapshot| NowPlaying {
    title: snapshot.metadata.title.clone(),
    artists: snapshot.metadata.artists.clone(),
    album: snapshot.metadata.album.clone(),
    image_url: snapshot.metadata.image_url.clone(),
    duration_ms: snapshot.metadata.duration_ms,
    uri: snapshot.item_uri.clone(),
    is_playing: snapshot.is_playing,
    is_live: snapshot.is_live,
    album_id: known.and_then(|credits| credits.album_id.clone()),
    artist_refs: known
      .map(|credits| credits.artists.clone())
      .unwrap_or_default(),
  });
  if let Some(item) = item.as_mut() {
    match bridge.step(item, reported.as_deref(), app.mixed_target(), now) {
      Bridged::Pass => {
        show_known(item, reported.as_deref(), |uri| {
          lookup.find(uri, |uri| known_track(app, uri))
        });
        dress_song_file(item);
      }
      Bridged::Keep(local) => *item = local,
      Bridged::Target(uri, local) => match lookup.find(&uri, |uri| known_track(app, uri)) {
        Some(track) => {
          adopt(item, &uri, &track);
          item.image_url = track.image_url.clone();
          item.is_playing = local.is_playing;
        }
        None => *item = local,
      },
    }
  }
  // A file of a playlist that mixes Spotify songs with local files plays from that playlist
  // (the engine has no context for the file): the line names it, and its row is marked.
  let file_context = app
    .mixed_context()
    .filter(|_| {
      item
        .as_ref()
        .and_then(|item| item.uri.as_deref())
        .is_some_and(|uri| uri.starts_with("file:"))
    })
    .map(str::to_owned);
  let context_of = |snapshot: &crate::infra::media_metadata::PlaybackSnapshot| {
    file_context
      .clone()
      .or_else(|| context_shown(app, snapshot.context_uri.clone()))
  };
  PlaybackView {
    item,
    volume_percent: (*volume).min(100) as u8,
    device: device.clone(),
    liked: *liked,
    // A party guest's buttons show the host's modes: its own are put aside.
    shuffle: match app.party_host_list() {
      Some(host) => host.shuffle,
      None => snapshot.as_ref().is_some_and(|snapshot| snapshot.shuffle),
    },
    repeat: match app.party_host_list() {
      Some(host) => match host.repeat {
        Some(RepeatSetting::Context) => Repeat::Context,
        Some(RepeatSetting::Track) => Repeat::Track,
        _ => Repeat::Off,
      },
      None => match snapshot.as_ref().and_then(|snapshot| snapshot.repeat) {
        Some(RepeatState::Context) => Repeat::Context,
        Some(RepeatState::Track) => Repeat::Track,
        _ => Repeat::Off,
      },
    },
    engine: engine_of(
      app.soloist_is_target(),
      app.is_streaming_active && app.native_device_id.is_some(),
      device.as_deref(),
      &app.user_config.behavior.streaming_device_name,
    ),
    quality: quality_label(quality.as_deref()).map(str::to_owned),
    context_image_url: snapshot.as_ref().and_then(|snapshot| {
      context_image(
        context_of(snapshot).as_deref(),
        app.all_playlists(),
        snapshot.metadata.image_url.as_deref(),
        mosaics,
      )
    }),
    context_uri: snapshot.as_ref().and_then(context_of),
    context_label: snapshot.as_ref().and_then(|snapshot| {
      context_label(
        context_of(snapshot).as_deref(),
        app.all_playlists(),
        &snapshot.metadata.album,
      )
    }),
  }
}

/// What a song file needs that the engine's playback view does not carry: no picture URL (its
/// cover is read from the file, see `local_cover_key`), and the artists joined into one string,
/// which is empty for a song with none (an empty name is no artist).
fn dress_song_file(item: &mut NowPlaying) {
  if item.image_url.is_none() {
    item.image_url = item.uri.as_deref().and_then(super::model::local_cover_key);
  }
  item.artists.retain(|artist| !artist.trim().is_empty());
}

/// Shows the track that really plays from what the window already knows. The engine's item can
/// lag it: Soloist's push brings the new uri at once while the title and the cover wait for the
/// next poll (`reported` is that uri), and under the built-in player the cover follows the
/// identity by seconds. A track in the queue, the native queue or the history is the same track by
/// uri, so its title, artists, album, duration and cover are shown at once.
fn show_known(
  item: &mut NowPlaying,
  reported: Option<&str>,
  known: impl FnOnce(&str) -> Option<TrackInfo>,
) -> bool {
  let uri = reported.or(item.uri.as_deref()).map(str::to_owned);
  let Some(uri) = uri else { return false };
  let switched = item.uri.as_deref() != Some(uri.as_str());
  if !switched && item.image_url.is_some() {
    return false;
  }
  let Some(track) = known(&uri) else {
    return false;
  };
  if switched {
    adopt(item, &uri, &track);
  }
  if track.image_url.is_some() {
    item.image_url = track.image_url.clone();
  }
  true
}

/// `item` becomes the known `track` (title, artists, album, length and credits' ids).
fn adopt(item: &mut NowPlaying, uri: &str, track: &TrackInfo) {
  item.title = track.name.clone();
  item.artists = track.artists.clone();
  item.album = track.album.clone();
  item.duration_ms = u32::try_from(track.duration_ms).unwrap_or(u32::MAX);
  item.uri = Some(uri.to_owned());
  item.album_id = track.album_id.clone();
  item.artist_refs = track.artist_refs.clone();
}

/// The memory lookup of a playing track, asked once per uri: a miss is remembered until the
/// queue or the table moves, so an unchanged uri costs nothing on the builds that follow.
#[derive(Default)]
struct MemoryLookup {
  missed: Option<String>,
}

impl MemoryLookup {
  fn find(&mut self, uri: &str, find: impl FnOnce(&str) -> Option<TrackInfo>) -> Option<TrackInfo> {
    if self.missed.as_deref() == Some(uri) {
      return None;
    }
    let found = find(uri);
    if found.is_none() {
      self.missed = Some(uri.to_owned());
    }
    found
  }

  fn forget(&mut self) {
    self.missed = None;
  }
}

/// How long the local song stays on screen after its end while the player still holds the old
/// Spotify song; then whatever the player reports shows.
const BRIDGE_LIMIT: std::time::Duration = std::time::Duration::from_secs(2);

/// What a mixed playlist's step from a local song to a Spotify song shows meanwhile. The decoded
/// session is dropped before the player reports the new song, and the player still holds the old
/// (paused) one, so without this the window would show that old song for a moment, with the
/// title typed out and the cover revealed twice.
#[derive(Default)]
struct Bridge {
  /// The Spotify song the player held while the local song played.
  held: Option<String>,
  /// The local song last shown, kept on screen while the player has not reported another.
  local: Option<NowPlaying>,
  /// Since when the player is seen still holding `held` after the local song.
  since: Option<Instant>,
}

enum Bridged {
  /// Show what the engine reports.
  Pass,
  /// Keep showing the local song.
  Keep(NowPlaying),
  /// Show the song the session sends the player to (the local one if it is not known).
  Target(String, NowPlaying),
}

impl Bridge {
  fn clear(&mut self) {
    *self = Bridge::default();
  }

  /// The hold has run out and wants a rebuild to end it.
  fn due(&self, now: Instant) -> bool {
    self
      .since
      .is_some_and(|since| now.saturating_duration_since(since) >= BRIDGE_LIMIT)
  }

  /// `arriving` is `App::mixed_target`: a mixed session plays a Spotify song. With none, or when
  /// the player reports a song other than the held one, or nothing, the hold ends: a stop or an
  /// error is never covered.
  fn step(
    &mut self,
    item: &NowPlaying,
    reported: Option<&str>,
    arriving: Option<Option<String>>,
    now: Instant,
  ) -> Bridged {
    let uri = item.uri.as_deref();
    if uri.is_some_and(|uri| uri.starts_with("file:")) {
      let mut local = item.clone();
      dress_song_file(&mut local);
      *self = Bridge {
        held: reported.map(str::to_owned),
        local: Some(local),
        since: None,
      };
      return Bridged::Pass;
    }
    let (Some(held), Some(local)) = (self.held.clone(), self.local.clone()) else {
      return Bridged::Pass;
    };
    let live = reported.or(uri);
    let target = arriving.clone().flatten();
    if arriving.is_none()
      || live != Some(held.as_str())
      || target.as_deref() == Some(held.as_str())
      || self.due(now)
    {
      self.clear();
      return Bridged::Pass;
    }
    self.since.get_or_insert(now);
    match target {
      Some(target) => Bridged::Target(target, local),
      None => Bridged::Keep(local),
    }
  }
}

/// A track the window already holds, by uri: the queues first, then the history, then the
/// tracks the engine saw playing lately, then the lists the engine holds (`App::loaded_track`).
fn known_track(app: &App, uri: &str) -> Option<TrackInfo> {
  let spotify = app.queue.as_ref().into_iter().flat_map(|queue| {
    queue.queue.iter().filter_map(|item| match item {
      crate::core::plugin_api::PlayableInfo::Track(track) => Some(track),
      _ => None,
    })
  });
  let native = app.queue_view().1.iter();
  let history = app
    .recently_played
    .iter()
    .flat_map(|page| page.items.iter());
  native
    .chain(spotify)
    .chain(history)
    .find(|track| track.uri.as_deref() == Some(uri))
    .cloned()
    // Stepping back to a track just heard: the engine remembers the last few it saw playing.
    .or_else(|| app.recent_played_track(uri))
    // A song of the playing playlist (its page was opened), the liked songs, an album or the last
    // search: whatever the engine already holds in memory, never a request.
    .or_else(|| app.loaded_track(uri))
}

/// What the playing context is called: a playlist by its name in the library, an album by the
/// playing track's album. `None` for a context the engine knows no name of.
fn context_label(
  uri: Option<&str>,
  playlists: &[PlaylistInfo],
  album: &str,
) -> Option<(String, String)> {
  let uri = uri?;
  match uri.split(':').nth(1)? {
    "playlist" => playlists
      .iter()
      .find(|playlist| playlist.uri == uri)
      .map(|playlist| ("playlist".to_owned(), playlist.name.clone())),
    "album" if !album.is_empty() => Some(("album".to_owned(), album.to_owned())),
    _ => None,
  }
}

/// The cover of the playing context: a playlist's own from the library, an album's is the
/// playing track's. Other contexts (Liked Songs, an artist) have none the engine knows cheaply.
fn context_image(
  uri: Option<&str>,
  playlists: &[PlaylistInfo],
  track_image: Option<&str>,
  mosaics: &Mosaics,
) -> Option<String> {
  let uri = uri?;
  match uri.split(':').nth(1)? {
    "playlist" => playlists
      .iter()
      .find(|playlist| playlist.uri == uri)
      .and_then(|playlist| mosaics.dress(uri, playlist.image_url.as_deref())),
    "album" => track_image.map(str::to_owned),
    _ => None,
  }
}

/// Which engine plays on this app's own device, if the playback runs there: Soloist when it is
/// the target, librespot when its device is up and the playing device carries this app's name.
fn engine_of(
  soloist_is_target: bool,
  librespot_up: bool,
  playing_device: Option<&str>,
  own_device_name: &str,
) -> Option<PlaybackEngine> {
  if soloist_is_target {
    Some(PlaybackEngine::Soloist)
  } else if librespot_up && playing_device == Some(own_device_name) {
    Some(PlaybackEngine::Librespot)
  } else {
    None
  }
}

/// The rows the Soloist setup shows, in the order it shows them.
const SOLOIST_ROWS: [&str; 5] = [
  "behavior.playback_engine",
  "behavior.soloist_path",
  "behavior.soloist_api_key",
  "behavior.soloist_audio_quality",
  "behavior.streaming_bitrate",
];

/// One schema row as a view row. A password becomes "set or not" here and nowhere else, so the
/// key's text goes no further than this function's argument.
pub fn setting_row(
  item: &SettingItem,
  label_of: impl Fn(&str, &str) -> String,
  hint: Option<String>,
  button: Option<(String, bool)>,
) -> SettingRow {
  let value = match &item.value {
    SettingValue::Bool(value) => RowValue::Bool(*value),
    SettingValue::Number(value) => RowValue::Number(*value),
    SettingValue::String(value)
    | SettingValue::Color(value)
    | SettingValue::Key(value)
    | SettingValue::Preset(value) => RowValue::Text(value.clone()),
    SettingValue::Cycle(value, options) => RowValue::Choice {
      value: value.clone(),
      options: options
        .iter()
        .map(|option| ChoiceOption {
          value: (*option).to_owned(),
          label: label_of(&item.id, option),
        })
        .collect(),
    },
    SettingValue::Secret(value) => RowValue::Secret {
      set: !value.trim().is_empty(),
    },
  };
  SettingRow {
    id: item.id.clone(),
    name: item.name.clone(),
    description: item.description.clone(),
    value,
    button: button.map(|(label, busy)| RowButton { label, busy }),
    enabled: hint.is_none(),
    hint,
  }
}

/// How far Soloist has got, from the three facts that tell.
pub fn pairing_of(waiting_for_pairing: bool, logged_in: bool, running: bool) -> Pairing {
  if waiting_for_pairing {
    Pairing::Waiting
  } else if logged_in {
    Pairing::Paired
  } else if running {
    Pairing::Starting
  } else {
    Pairing::Off
  }
}

/// A settings text shared with the terminal client, with the name this window's device carries in
/// Spotify's device menu in place of the terminal client's.
pub fn own_device_text(text: &str, device: &str) -> String {
  text.replace("spotatui", device)
}

/// The engine's texts for the Soloist setup: the web GUI's offer and pairing dialogs, in the
/// language the engine runs in.
pub fn soloist_texts(strings: &crate::core::i18n::Strings, device: &str) -> SoloistTexts {
  let popups = &strings.popups;
  SoloistTexts {
    title: popups.soloist_offer_title.to_owned(),
    body: popups.soloist_offer_body.to_owned(),
    steps: vec![
      popups.soloist_offer_step_download.to_owned(),
      popups.soloist_offer_step_key.to_owned(),
      popups.soloist_offer_step_engine.to_owned(),
    ],
    pair_title: popups.soloist_pair_title.to_owned(),
    pair_steps: vec![
      popups.soloist_pair_open.to_owned(),
      popups.soloist_pair_pick(device),
    ],
    waiting: popups.soloist_pair_waiting.to_owned(),
    paired: strings.status.infra.soloist_paired.to_owned(),
    key_env: strings.status.infra.soloist_key_env_wins.to_owned(),
  }
}

/// The schema row `id` as a view row, with its option labels, the engine's hint when its
/// requirement is not met and its button.
fn row_of(app: &App, items: &[SettingItem], id: &str) -> Option<SettingRow> {
  let item = items.iter().find(|item| item.id == id)?;
  let strings = app.strings();
  let hint = app
    .availability(crate::core::app::setting_requirement(&item.id))
    .localized_hint(strings);
  let label_of = |id: &str, option: &str| strings.settings.option_label(id, option).to_owned();
  Some(setting_row(
    item,
    label_of,
    hint,
    app
      .setting_button_label(&item.id)
      .map(|(label, busy)| (label.to_owned(), busy)),
  ))
}

/// The engine settings of the Preferences page that the Soloist setup does not carry: the
/// librespot audio cache, the global song counter and Discord Rich Presence.
pub const AUDIO_CACHE: &str = "behavior.streaming_audio_cache";
pub const NORMALIZE_VOLUME: &str = "behavior.normalize_volume";
pub const SONG_COUNT: &str = "behavior.enable_global_song_count";
pub const DISCORD: &str = "behavior.enable_discord_rpc";

pub fn prefs_view(app: &App) -> PrefsView {
  let items = app.behavior_setting_items();
  PrefsView {
    audio_cache: row_of(app, &items, AUDIO_CACHE),
    normalize_volume: row_of(app, &items, NORMALIZE_VOLUME),
    song_count: row_of(app, &items, SONG_COUNT),
    discord: row_of(app, &items, DISCORD),
  }
}

/// The settings rows of the Soloist setup, with their option labels and availability from the
/// engine's schema, and the Soloist state beside them.
pub fn settings_view(app: &App) -> SettingsView {
  let items = app.behavior_setting_items();
  let strings = app.strings();
  let mut rows: Vec<SettingRow> = SOLOIST_ROWS
    .iter()
    .filter_map(|id| row_of(app, &items, id))
    .collect();
  let device = app.user_config.behavior.streaming_device_name.clone();
  for row in &mut rows {
    row.description = own_device_text(&row.description, &device);
  }
  let installed = rows.iter().any(|row| {
    row.id == "behavior.soloist_path"
      && matches!(&row.value, RowValue::Text(path) if !path.is_empty() && std::path::Path::new(path).is_file())
  });
  let logged_in = app
    .soloist_link()
    .is_some_and(|link| link.snapshot().logged_in);
  let running = app.soloist_engine_installed() || crate::infra::soloist::supervisor::running();
  SettingsView {
    has_soloist: rows.iter().any(|row| row.id == "behavior.playback_engine"),
    rows,
    installed,
    key_from_env: crate::infra::soloist::auth::key_with(
      std::env::var(crate::infra::soloist::auth::KEY_ENV).ok(),
      None,
    )
    .is_some(),
    pairing: pairing_of(app.soloist_pairing_device().is_some(), logged_in, running),
    texts: soloist_texts(strings, &device),
    device_name: device,
  }
}

/// The engine's lyrics with the track the engine is fetching for (its identity latch, read when
/// the view is published). It is the track the lines are for except in the instant between a
/// track change and the engine writing Loading; the page also checks it against the playing item.
fn lyrics_view(app: &App) -> LyricsView {
  use crate::core::app::{LyricsGap, LyricsStatus};
  LyricsView {
    track: app.desired_lyrics_identity.clone(),
    state: match app.lyrics_status() {
      LyricsStatus::NotStarted => LyricsState::NotStarted,
      LyricsStatus::Loading => LyricsState::Loading,
      LyricsStatus::Found => LyricsState::Found,
      LyricsStatus::NotFound => match app.lyrics_gap() {
        Some(LyricsGap::Failed) => LyricsState::Failed,
        Some(LyricsGap::Off) => LyricsState::Off,
        None => LyricsState::NotFound,
      },
    },
    synced: app.lyrics_synced(),
    lines: app
      .lyrics()
      .unwrap_or_default()
      .iter()
      .map(|(at, text)| LyricLine {
        at_ms: (*at).min(u128::from(u64::MAX)) as u64,
        text: text.clone(),
      })
      .collect(),
    words: if app.lyrics_have_word_timing() {
      (0..app.lyrics().map_or(0, <[_]>::len))
        .map(|line| {
          app
            .lyric_words(line)
            .iter()
            .map(|word| crate::egui_ui::model::LyricWord {
              start_ms: word.start_ms,
              end_ms: word.end_ms,
              text: word.text.clone(),
            })
            .collect()
        })
        .collect()
    } else {
      Vec::new()
    },
  }
}

fn history_view(app: &App) -> HistoryView {
  HistoryView {
    tracks: recently_played_snapshot(app),
  }
}

/// The songs of a pending target the window brought none of, from its saved page, if there is
/// one, until the engine's read answers.
fn saved_coming(view: &mut QueueView, pages: &Pages) {
  let Some((uri, _)) = view.switch.as_ref() else {
    return;
  };
  if view.coming_shuffled || !view.coming.is_empty() {
    return;
  }
  let (kind, key) = match uri.split(':').nth(1) {
    Some("playlist") => (Kind::Playlist, uri.as_str()),
    Some("album") => (Kind::Album, uri.rsplit(':').next().unwrap_or(uri)),
    _ => return,
  };
  let saved = crate::egui_ui::collections::page_key(kind, key)
    .and_then(|key| pages.load::<CollectionView>(&key));
  if let Some(saved) = saved {
    view.coming = saved.tracks;
    view.coming.truncate(crate::core::app::SORTED_PREVIEW_MAX);
  }
}

fn queue_view(app: &App, scanned: &[TrackInfo]) -> QueueView {
  // A party guest sees what plays next for everyone: the host's queue and list, not its own
  // player's.
  if let Some(host) = app.party_host_list() {
    return QueueView {
      spotify: QueueSnapshot {
        currently_playing: None,
        items: app
          .party_host_rows()
          .into_iter()
          .map(|track| QueueItemSnapshot::from_playable(&PlayableInfo::Track(track)))
          .collect(),
      },
      manual: host.queued,
      loaded: host.next.is_some(),
      // Play now on a row asks the host to jump there.
      editable: true,
      shared: true,
      party: app.party_list_label(),
      ..QueueView::default()
    };
  }
  let mut spotify = queue_snapshot(app);
  let mut manual = app.queue_manual_count();
  let mut origin: Vec<usize> = (0..spotify.items.len()).collect();
  hide_mirrored_entries(
    &app.handed_queue_uris(),
    &mut spotify.items,
    &mut origin,
    &mut manual,
  );
  let mut view = QueueView {
    origin,
    spotify,
    native: app.queue_view().1.clone(),
    manual,
    loaded: app.queue.is_some(),
    editable: app.spotify_queue_is_editable(),
    switch: app
      .pending_context_switch()
      .map(|switch| (switch.uri.clone(), switch.name.clone())),
    coming: app
      .pending_context_switch()
      .filter(|_| !app.context_switch_shuffled())
      .map(|switch| switch.preview.clone())
      .unwrap_or_default(),
    coming_shuffled: app.context_switch_shuffled(),
    locals: Vec::new(),
    party: app.party_list_label(),
    shared: false,
  };
  // A mixed playlist's local songs at the place where they will play.
  if let Some(next) = app.mixed_upcoming(&queue_locals::context_uris(&view)) {
    queue_locals::lay(&mut view, next, scanned);
  } else if let Some(next) = app.sorted_upcoming(crate::core::app::SORTED_PREVIEW_MAX) {
    // A sorted list's continuation is its own order, whatever the player lists.
    queue_locals::lay_sorted(&mut view, next);
  }
  view
}

/// Takes the rows of Spotify's queue group that the own queue mirrors out of the Spotify list, so
/// the user group is listed once (as the own queue's rows) and "Next from <context>" follows it.
/// A queue entry the own queue does not know (a phone's, not adopted yet) stays. `origin` holds the
/// engine index of each item and is thinned the same way, so a row still names its engine place.
fn hide_mirrored_entries(
  mirrored: &[String],
  items: &mut Vec<crate::core::plugin_api::QueueItemSnapshot>,
  origin: &mut Vec<usize>,
  manual: &mut usize,
) {
  if mirrored.is_empty() {
    return;
  }
  let group = (*manual).min(items.len());
  let uris: Vec<String> = items[..group]
    .iter()
    .map(|item| {
      item
        .track
        .as_ref()
        .and_then(|track| track.uri.clone())
        .unwrap_or_default()
    })
    .collect();
  let hide = crate::core::queue_plan::mirrored_manual(mirrored, &uris);
  let mut at = 0;
  let keep = |at: usize| !hide.get(at).copied().unwrap_or(false);
  items.retain(|_| {
    let kept = keep(at);
    at += 1;
    kept
  });
  let mut at = 0;
  origin.retain(|_| {
    let kept = keep(at);
    at += 1;
    kept
  });
  *manual -= hide.iter().filter(|hidden| **hidden).count();
}

/// The context the window names for `raw`, the player's own. A list spotagui controls reaches the
/// player song by song, which then names only that song: the list's own playlist is meant.
fn context_shown(app: &App, raw: Option<String>) -> Option<String> {
  let one_song =
    |uri: &String| uri.starts_with("spotify:track:") || uri.starts_with("spotify:episode:");
  if raw.as_ref().is_some_and(|uri| !one_song(uri)) {
    return raw;
  }
  app.sorted_context().map(str::to_owned).or(raw)
}

fn status_view(app: &App) -> StatusView {
  let loading = !app.status_message_is_error() && app.status_message().is_some_and(is_loading);
  let started = !app.status_message_is_error() && app.status_message().is_some_and(is_song_start);
  let infra = &app.strings().status.infra;
  let notices = [infra.soloist_streams, infra.soloist_lossy_hint];
  StatusView {
    message: app
      .status_message()
      .filter(|message| !loading && !started && !is_quality_notice(message, &notices))
      .map(str::to_owned),
    loading,
    is_error: app.status_message_is_error(),
    api_error: app.api_error().to_owned(),
    soloist_offer: app.soloist_offer_shows(),
    soloist_pairing: app.soloist_pairing_device().map(str::to_owned),
  }
}

/// Whether a status message only says something is loading ("Loading <playlist>…").
fn is_loading(message: &str) -> bool {
  message.starts_with("Loading")
}

/// Whether a status message is the local source's "♪ <song>" start note. The terminal frontend
/// needs it (it has no player bar to say so); the window does not toast it, since a Spotify song
/// starts silently and a local one should be just like it. Errors never count (a file that cannot
/// be played still toasts), which is why `status_view` only asks for a non-error message.
fn is_song_start(message: &str) -> bool {
  message.starts_with("\u{266a} ")
}

/// Whether a status message is the engine's "Soloist streams <quality>" start-up notice (the plain
/// one or the lossless hint). `templates` are the engine's texts with their `{quality}`
/// placeholder; a message is the notice when it begins with the text before the placeholder. The
/// window does not toast it; "Soloist dropped to ..."
/// stays, because that one reports a change.
fn is_quality_notice(message: &str, templates: &[&str]) -> bool {
  templates.iter().any(|template| {
    let head = template.split("{quality}").next().unwrap_or("");
    !head.is_empty() && message.starts_with(head)
  })
}

/// The party as the engine holds it. A failure to start or join has no field of its own: the
/// engine writes it to the live API error ("Failed to join party: …"), so the error is that text
/// while no party runs and it begins with the words of one of the party failures.
fn party_view(app: &App) -> PartyView {
  use crate::infra::network::sync::{ControlMode, PartyStatus};
  let phase = match app.party_status() {
    PartyStatus::Disconnected => PartyPhase::Disconnected,
    PartyStatus::Connecting => PartyPhase::Connecting,
    PartyStatus::Hosting => PartyPhase::Hosting,
    PartyStatus::Joined => PartyPhase::Joined,
  };
  let infra = &app.strings().status.infra;
  let failures = [
    infra.party_start_failed(""),
    infra.party_join_failed(""),
    infra.party_error(""),
  ];
  let error = app.api_error();
  let failed = phase == PartyPhase::Disconnected
    && failures
      .iter()
      .any(|prefix| !prefix.trim().is_empty() && error.starts_with(prefix.trim_end()));
  let mut view = PartyView {
    phase,
    available: app.spotify_connected,
    error: failed.then(|| error.to_owned()),
    account_name: app.party_account_name(),
    account_pic: app.party_account_pic(),
    ..PartyView::default()
  };
  if let Some(session) = app.party_session() {
    view.code = session.code.clone();
    view.host_name = session.host_name.clone();
    view.guests = session.guests.clone();
    (view.host_pic, view.guest_pics) = app.party_pics();
    view.shared_control = session.control_mode == ControlMode::SharedControl;
  }
  view
}

fn connection_view(app: &App) -> ConnectionView {
  ConnectionView {
    spotify_connected: app.spotify_connected,
    user: app
      .user()
      .as_ref()
      .map(|user| user.display_name.clone().unwrap_or_else(|| user.id.clone())),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn queue_item(uri: &str) -> crate::core::plugin_api::QueueItemSnapshot {
    crate::core::plugin_api::QueueItemSnapshot::from_playable(
      &crate::core::plugin_api::PlayableInfo::Track(crate::core::test_helpers::queued_track(
        uri, uri,
      )),
    )
  }

  #[test]
  fn the_user_group_is_listed_once_and_the_context_follows() {
    let mut items = vec![queue_item("a"), queue_item("b"), queue_item("c1")];
    let mut manual = 2;
    let mut origin: Vec<usize> = (0..items.len()).collect();
    hide_mirrored_entries(
      &["a".into(), "b".into()],
      &mut items,
      &mut origin,
      &mut manual,
    );
    assert_eq!(origin, [2]);
    assert_eq!(manual, 0);
    assert_eq!(items.len(), 1);
  }

  #[test]
  fn a_queue_entry_the_own_queue_does_not_know_stays_listed() {
    let mut items = vec![queue_item("a"), queue_item("phone"), queue_item("c1")];
    let mut manual = 2;
    let mut origin: Vec<usize> = (0..items.len()).collect();
    hide_mirrored_entries(&["a".into()], &mut items, &mut origin, &mut manual);
    assert_eq!(origin, [1, 2]);
    assert_eq!(manual, 1);
    assert_eq!(items.len(), 2);
  }

  #[test]
  fn a_context_track_that_is_also_queued_is_not_hidden() {
    let mut items = vec![queue_item("a"), queue_item("a")];
    let mut manual = 1;
    let mut origin: Vec<usize> = (0..items.len()).collect();
    hide_mirrored_entries(&["a".into()], &mut items, &mut origin, &mut manual);
    assert_eq!(origin, [1]);
    assert_eq!(items.len(), 1);
    assert_eq!(manual, 0);
  }

  #[test]
  fn a_local_song_start_note_is_not_a_toast_but_other_messages_and_errors_are() {
    let mut app = App::default();
    app.set_status_message("\u{266a} Song", 5);
    assert_eq!(status_view(&app).message, None);
    app.set_status_message("hello", 5);
    assert_eq!(status_view(&app).message.as_deref(), Some("hello"));
    app.set_error_status_message("\u{266a} cannot play", 5);
    let view = status_view(&app);
    assert!(view.is_error);
    assert_eq!(view.message.as_deref(), Some("\u{266a} cannot play"));
  }

  #[test]
  fn the_soloist_start_up_quality_notice_is_not_a_toast_but_a_drop_is() {
    let infra = &crate::core::i18n::status_infra::EN;
    let notices = [infra.soloist_streams, infra.soloist_lossy_hint];
    assert!(is_quality_notice("Soloist streams FLAC 44.1.", &notices));
    assert!(is_quality_notice(
      "Soloist streams OGG 320. For lossless, pick the app.",
      &notices
    ));
    assert!(!is_quality_notice("Soloist dropped to OGG 320.", &notices));
    assert!(!is_quality_notice("Added to Mix", &notices));
    assert!(!is_quality_notice("anything", &["{quality}"]));
  }

  #[test]
  fn the_playing_contexts_cover_is_the_playlists_own_or_the_albums_track_cover() {
    let mut playlist = crate::core::test_helpers::playlist_info("p1", "Mix", "me", false);
    playlist.image_url = Some("https://i.scdn.co/image/playlist".into());
    let lists = [playlist];
    let track = Some("https://i.scdn.co/image/track");
    let of = |uri| context_image(uri, &lists, track, &Mosaics::default());
    assert_eq!(
      of(Some("spotify:playlist:p1")).as_deref(),
      Some("https://i.scdn.co/image/playlist")
    );
    assert_eq!(of(Some("spotify:playlist:other")), None);
    assert_eq!(of(Some("spotify:album:a1")).as_deref(), track);
    assert_eq!(of(Some("spotify:artist:a1")), None);
    assert_eq!(of(Some("spotify:user:me:collection")), None);
    assert_eq!(of(None), None);
  }

  fn seen() -> Seen {
    Seen {
      playback: 1,
      lyrics: 1,
      queue: 1,
      history: 1,
      devices: 1,
      status: 1,
      settings: 1,
      connection: 1,
      party: 1,
      library: 1,
      discover: 1,
      table: 1,
      album: 1,
      artist: 1,
      show: 1,
      liked_songs: 1,
      marks: 1,
      lists: 1,
      search: 1,
    }
  }

  #[test]
  fn soloist_is_the_engine_when_it_is_the_target_and_librespot_only_on_its_own_device() {
    assert_eq!(
      engine_of(true, false, Some("Phone"), "spotagui"),
      Some(PlaybackEngine::Soloist)
    );
    assert_eq!(
      engine_of(false, true, Some("spotagui"), "spotagui"),
      Some(PlaybackEngine::Librespot)
    );
    assert_eq!(engine_of(false, true, Some("Phone"), "spotagui"), None);
    assert_eq!(engine_of(false, false, Some("spotagui"), "spotagui"), None);
  }

  #[test]
  fn the_party_view_offers_the_display_name_and_never_the_account_id() {
    let mut app = App::default();
    let account = |name: Option<&str>| crate::core::app::UserInfo {
      id: "acct-1".into(),
      display_name: name.map(str::to_owned),
      country: None,
      image_url: Some("https://i.scdn.co/image/me".into()),
    };
    assert_eq!(party_view(&app).account_name, None);
    *app.user_mut() = Some(account(Some("Nia Okafor")));
    let view = party_view(&app);
    assert_eq!(view.account_name.as_deref(), Some("Nia Okafor"));
    assert_eq!(
      view.account_pic.as_deref(),
      Some("https://i.scdn.co/image/me")
    );
    // Spotify answers the account id when the profile has no name: nothing to offer.
    *app.user_mut() = Some(account(Some("acct-1")));
    assert_eq!(party_view(&app).account_name, None);
  }

  #[test]
  fn the_party_view_follows_each_state_of_the_engines_party() {
    use crate::infra::network::sync::{ControlMode, PartyRole, PartySession, PartyStatus};
    let session = |role, mode| PartySession {
      role,
      code: "ABC123".into(),
      guests: vec!["Sam".into(), "Kim".into()],
      control_mode: mode,
      host_name: "Nia".into(),
      host_state_at: None,
    };
    let mut app = App::default();
    let none = party_view(&app);
    assert_eq!(none.phase, PartyPhase::Disconnected);
    assert!(!none.available && none.error.is_none() && !none.in_party());
    app.spotify_connected = true;
    assert!(party_view(&app).available);
    app.set_party_status(PartyStatus::Connecting);
    assert_eq!(party_view(&app).phase, PartyPhase::Connecting);
    app.set_party_status(PartyStatus::Hosting);
    app.set_party_session(Some(session(PartyRole::Host, ControlMode::HostOnly)));
    let hosting = party_view(&app);
    assert_eq!(hosting.phase, PartyPhase::Hosting);
    assert_eq!((hosting.code.as_str(), hosting.guests.len()), ("ABC123", 2));
    assert!(!hosting.shared_control && hosting.is_host());
    assert_eq!(hosting.members(), 3);
    app.set_party_status(PartyStatus::Joined);
    app.set_party_session(Some(session(PartyRole::Guest, ControlMode::SharedControl)));
    let joined = party_view(&app);
    assert_eq!(joined.phase, PartyPhase::Joined);
    assert_eq!(joined.host_name, "Nia");
    assert!(joined.shared_control && !joined.is_host());
    assert_eq!(joined.members(), 4);
  }

  #[test]
  fn a_party_failure_is_the_error_only_while_no_party_runs_and_other_errors_are_not() {
    use crate::infra::network::sync::PartyStatus;
    let mut app = App::default();
    app.handle_error_with_message(
      anyhow::anyhow!("x"),
      app.strings().status.infra.party_join_failed("no such code"),
    );
    let failed = party_view(&app);
    assert_eq!(
      failed.error.as_deref(),
      Some("Failed to join party: no such code")
    );
    app.set_party_status(PartyStatus::Connecting);
    assert!(party_view(&app).error.is_none());
    app.set_party_status(PartyStatus::Disconnected);
    assert!(party_view(&app).error.is_some());
    // The window's DismissError is `clear_api_error`: the failure is gone from the view.
    app.clear_api_error();
    assert!(party_view(&app).error.is_none());
    app.handle_error_with_message(anyhow::anyhow!("x"), "Spotify said no".into());
    assert!(party_view(&app).error.is_none());
  }

  #[test]
  fn the_search_view_is_the_engines_last_search_with_the_query_it_answers() {
    use crate::core::app::SearchResult;
    use crate::core::pagination::Paged;
    let mut app = App::default();
    assert_eq!(search_view(&app), SearchView::default());
    let hits = |n: usize| Paged {
      items: (0..n)
        .map(|i| crate::egui_ui::demo::track(&format!("t{i}"), "a", i as u32))
        .collect(),
      ..Default::default()
    };
    app.set_search_results(SearchResult {
      query: Some("kygo".into()),
      tracks: Some(hits(30)),
      ..Default::default()
    });
    let view = search_view(&app);
    assert_eq!(view.query.as_deref(), Some("kygo"));
    assert_eq!(view.tracks.len(), SEARCH_KEEP);
    assert!(view.albums.is_empty());
    // A newer search replaces the older one wholesale, query included.
    app.set_search_results(SearchResult {
      query: Some("kyg".into()),
      ..Default::default()
    });
    let view = search_view(&app);
    assert_eq!(view.query.as_deref(), Some("kyg"));
    assert!(view.tracks.is_empty());
  }

  #[test]
  fn a_new_search_rebuilds_only_the_search_view() {
    let after = Seen {
      search: 2,
      ..seen()
    };
    assert_eq!(
      Changes::between(Some(&seen()), &after),
      Changes {
        search: true,
        ..Changes::default()
      }
    );
  }

  #[test]
  fn the_first_publish_rebuilds_every_view() {
    let changes = Changes::between(None, &seen());
    assert!(
      changes.playback && changes.queue && changes.devices && changes.status && changes.connection
    );
  }

  #[test]
  fn unchanged_revisions_rebuild_nothing() {
    let changes = Changes::between(Some(&seen()), &seen());
    assert!(!changes.any());
  }

  #[test]
  fn only_the_domain_that_moved_is_rebuilt() {
    let after = Seen { queue: 2, ..seen() };
    let changes = Changes::between(Some(&seen()), &after);
    assert_eq!(
      changes,
      Changes {
        queue: true,
        ..Changes::default()
      }
    );
  }

  #[test]
  fn a_wrapped_counter_still_counts_as_moved() {
    let before = Seen {
      status: u64::MAX,
      ..seen()
    };
    let after = Seen {
      status: 0,
      ..seen()
    };
    assert!(Changes::between(Some(&before), &after).status);
  }

  pub(super) fn saved_pages(dir: &std::path::Path) -> Pages {
    Pages::open(
      dir.to_path_buf(),
      1 << 20,
      std::time::Duration::from_millis(1),
    )
  }

  fn playing_view() -> PlaybackView {
    PlaybackView {
      item: Some(NowPlaying {
        title: "Last song".into(),
        is_playing: true,
        duration_ms: 200_000,
        ..NowPlaying::default()
      }),
      ..PlaybackView::default()
    }
  }

  #[test]
  fn the_queue_and_history_views_survive_a_restart_through_the_page_cache() {
    let dir = tempfile::tempdir().unwrap();
    let pages = saved_pages(dir.path());
    let track = |name: &str| crate::core::plugin_api::TrackInfo {
      name: name.into(),
      uri: Some(format!("spotify:track:{name}")),
      ..crate::egui_ui::demo::track(name, "Someone", 1)
    };
    let queue = QueueView {
      spotify: Default::default(),
      native: vec![track("queued")],
      ..Default::default()
    };
    let history = HistoryView {
      tracks: vec![track("heard"), track("heard before")],
    };
    pages.store(&PageKey::Queue, &queue);
    pages.store(&PageKey::History, &history);
    pages.flush();
    let mut snapshot = Snapshot::default();
    restore(&mut snapshot, &saved_pages(dir.path()), Instant::now());
    assert_eq!(*snapshot.queue, queue);
    assert_eq!(*snapshot.history, history);
    assert!(snapshot.stale.queue && snapshot.stale.history);
  }

  #[test]
  fn a_restored_playback_is_paused_at_the_saved_position_and_marked_stale() {
    let dir = tempfile::tempdir().unwrap();
    let pages = saved_pages(dir.path());
    let view = playing_view();
    pages.store(
      &PageKey::Playback,
      &SavedPlayback {
        view: &view,
        position_ms: 42_000,
      },
    );
    pages.flush();
    let mut snapshot = Snapshot::default();
    let now = Instant::now();
    restore(&mut snapshot, &saved_pages(dir.path()), now);
    assert!(snapshot.stale.playback && !snapshot.stale.queue);
    assert_eq!(snapshot.playback.item.as_ref().unwrap().title, "Last song");
    assert!(!snapshot.is_playing());
    let later = now + std::time::Duration::from_secs(30);
    assert_eq!(snapshot.position_now(later), 42_000);
  }

  fn stale_shared(playback: PlaybackView) -> Arc<Shared> {
    let shared = Shared::new(eframe::egui::Context::default());
    shared.update(|snapshot| {
      snapshot.playback = Arc::new(playback);
      snapshot.position = Position::new(42_000, Instant::now());
      snapshot.queue = Arc::new(QueueView {
        spotify: Default::default(),
        native: vec![crate::egui_ui::demo::track("queued", "Someone", 1)],
        ..Default::default()
      });
      snapshot.stale = crate::egui_ui::model::Stale {
        playback: true,
        queue: true,
        history: true,
        home: false,
        library: false,
      };
    });
    shared
  }

  #[test]
  fn an_idle_engine_keeps_the_remembered_track_paused_and_does_not_overwrite_the_saved_one() {
    let dir = tempfile::tempdir().unwrap();
    let pages = Arc::new(super::tests::saved_pages(dir.path()));
    let view = playing_view();
    pages.store(
      &PageKey::Playback,
      &SavedPlayback {
        view: &view,
        position_ms: 42_000,
      },
    );
    pages.flush();
    let shared = stale_shared(view);
    let mut publisher = Publisher::new(Arc::clone(&shared), Arc::clone(&pages));
    let mut app = App::default();
    app.note_display_changes();
    publisher.publish(&app, Instant::now());
    publisher.finish(&app);
    let snapshot = shared.snapshot();
    let item = snapshot
      .playback
      .item
      .as_ref()
      .expect("the remembered track stays");
    assert_eq!(item.title, "Last song");
    assert_eq!(item.duration_ms, 200_000);
    assert!(!item.is_playing && !snapshot.is_playing());
    assert!(snapshot.stale.playback && snapshot.stale.queue && snapshot.stale.history);
    assert_eq!(snapshot.queue.len(), 1);
    // The playhead is the remembered one, not the idle engine's 0:00.
    assert!(snapshot.position_now(Instant::now()) >= 42_000);
    // And the file on disk still names the track for the next start.
    let saved: SavedPlayback<PlaybackView> = saved_pages(dir.path())
      .load(&PageKey::Playback)
      .expect("saved playback");
    assert_eq!(saved.view.item.unwrap().title, "Last song");
    assert_eq!(saved.position_ms, 42_000);
  }

  #[test]
  fn real_playback_replaces_the_remembered_track_and_clears_the_stale_marks() {
    let dir = tempfile::tempdir().unwrap();
    let pages = Arc::new(super::tests::saved_pages(dir.path()));
    let shared = stale_shared(playing_view());
    let mut publisher = Publisher::new(Arc::clone(&shared), pages);
    let mut app = App::default();
    app.note_display_changes();
    publisher.publish(&app, Instant::now());
    app.current_playback_context = Some(crate::core::test_helpers::playing_with_art("a", "u"));
    app.note_display_changes();
    publisher.publish(&app, Instant::now());
    let snapshot = shared.snapshot();
    assert_eq!(snapshot.playback.item.as_ref().unwrap().title, "Cover Song");
    assert!(snapshot.is_playing());
    assert!(!snapshot.stale.playback);
  }

  #[test]
  fn a_playing_songs_playhead_is_saved_every_fifteen_seconds_and_a_paused_ones_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let pages = Arc::new(super::tests::saved_pages(dir.path()));
    let saved = || {
      pages.flush();
      pages
        .load::<SavedPlayback<PlaybackView>>(&PageKey::Playback)
        .unwrap()
        .position_ms
    };
    let shared = Shared::new(eframe::egui::Context::default());
    let mut publisher = Publisher::new(shared, Arc::clone(&pages));
    let mut app = App::default();
    app.current_playback_context = Some(crate::core::test_helpers::playing_with_art("a", "u"));
    app.note_display_changes();
    let start = Instant::now();
    let after = |seconds| start + Duration::from_secs(seconds);
    app.song_progress_ms = 1_000;
    publisher.publish(&app, start);
    assert_eq!(saved(), 1_000);
    app.song_progress_ms = 11_000;
    publisher.publish(&app, after(10));
    assert_eq!(saved(), 1_000, "not on every tick");
    app.song_progress_ms = 17_000;
    publisher.publish(&app, after(16));
    assert_eq!(saved(), 17_000);
    let mut paused = crate::core::test_helpers::playing_with_art("a", "u");
    paused.is_playing = false;
    app.current_playback_context = Some(paused);
    app.note_display_changes();
    publisher.publish(&app, after(17));
    app.song_progress_ms = 99_000;
    publisher.publish(&app, after(60));
    assert_eq!(saved(), 17_000, "a paused song is not written again");
  }

  #[test]
  fn nothing_remembered_and_nothing_playing_shows_nothing_playing() {
    let dir = tempfile::tempdir().unwrap();
    let pages = Arc::new(super::tests::saved_pages(dir.path()));
    let shared = Shared::new(eframe::egui::Context::default());
    let mut publisher = Publisher::new(Arc::clone(&shared), pages);
    publisher.publish(&App::default(), Instant::now());
    let snapshot = shared.snapshot();
    assert!(snapshot.playback.item.is_none());
    assert!(!snapshot.stale.any());
  }

  #[test]
  fn a_damaged_remembered_file_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("playback.json"), b"{not json").unwrap();
    let mut snapshot = Snapshot::default();
    restore(&mut snapshot, &saved_pages(dir.path()), Instant::now());
    assert!(snapshot.playback.item.is_none() && !snapshot.stale.playback);
  }

  #[test]
  fn the_first_publish_fills_the_settings_view_and_an_unchanged_one_is_not_published_again() {
    let dir = tempfile::tempdir().unwrap();
    let pages = Arc::new(super::tests::saved_pages(dir.path()));
    let shared = Shared::new(eframe::egui::Context::default());
    let mut publisher = Publisher::new(Arc::clone(&shared), pages);
    let app = App::default();
    publisher.publish(&app, Instant::now());
    let first = shared.snapshot().settings;
    assert!(first.has_soloist);
    assert_eq!(first.rows.len(), 5);
    // A status-only change rebuilds the view, finds it equal and keeps the same `Arc`.
    let mut app = app;
    app.set_status_message("hello", 5);
    publisher.publish(&app, Instant::now());
    assert!(Arc::ptr_eq(&first, &shared.snapshot().settings));
  }

  #[test]
  fn the_prefs_view_reflects_each_published_engine_setting() {
    let mut app = App::default();
    app.spotify_connected = true;
    let view = prefs_view(&app);
    let on = |row: &Option<SettingRow>| match row.as_ref().unwrap().value {
      RowValue::Bool(on) => on,
      ref other => panic!("not a switch: {other:?}"),
    };
    let behavior = &app.user_config.behavior;
    assert_eq!(on(&view.audio_cache), behavior.streaming_audio_cache);
    assert_eq!(on(&view.song_count), behavior.enable_global_song_count);
    assert_eq!(on(&view.discord), behavior.enable_discord_rpc);
    // Each one follows the config on its own.
    let flipped = !behavior.streaming_audio_cache;
    app.user_config.behavior.streaming_audio_cache = flipped;
    let view = prefs_view(&app);
    assert_eq!(on(&view.audio_cache), flipped);
    assert_eq!(
      on(&view.song_count),
      app.user_config.behavior.enable_global_song_count
    );
    let flipped = !app.user_config.behavior.enable_global_song_count;
    app.user_config.behavior.enable_global_song_count = flipped;
    assert_eq!(on(&prefs_view(&app).song_count), flipped);
    let flipped = !app.user_config.behavior.enable_discord_rpc;
    app.user_config.behavior.enable_discord_rpc = flipped;
    assert_eq!(on(&prefs_view(&app).discord), flipped);
    let audio = prefs_view(&app).audio_cache.unwrap();
    assert_eq!(audio.id, AUDIO_CACHE);
    assert!(audio.enabled && audio.hint.is_none());
  }

  #[test]
  fn the_normalize_volume_row_follows_the_config_and_says_it_applies_on_restart() {
    let mut app = App::default();
    app.spotify_connected = true;
    let row = prefs_view(&app).normalize_volume.unwrap();
    assert_eq!(row.id, NORMALIZE_VOLUME);
    assert_eq!(row.value, RowValue::Bool(false));
    assert!(row.description.contains("restart"));
    app.user_config.behavior.normalize_volume = true;
    let row = prefs_view(&app).normalize_volume.unwrap();
    assert_eq!(row.value, RowValue::Bool(true));
  }

  #[test]
  fn the_audio_cache_row_is_off_with_the_engines_hint_until_there_is_a_session() {
    let app = App::default();
    let row = prefs_view(&app).audio_cache.unwrap();
    assert!(!row.enabled);
    assert!(row.hint.is_some());
    // The counter and Discord need no session.
    let view = prefs_view(&app);
    assert!(view.song_count.unwrap().enabled);
    assert!(view.discord.unwrap().enabled);
  }

  #[test]
  fn a_changed_setting_publishes_a_new_prefs_view_and_an_unchanged_one_keeps_the_old() {
    let dir = tempfile::tempdir().unwrap();
    let pages = Arc::new(super::tests::saved_pages(dir.path()));
    let shared = Shared::new(eframe::egui::Context::default());
    let mut publisher = Publisher::new(Arc::clone(&shared), pages);
    let mut app = App::default();
    publisher.publish(&app, Instant::now());
    let first = shared.snapshot().prefs;
    assert!(first.discord.is_some());
    app.set_status_message("hello", 5);
    publisher.publish(&app, Instant::now());
    assert!(Arc::ptr_eq(&first, &shared.snapshot().prefs));
  }

  #[test]
  fn the_playing_contexts_name_is_a_playlists_library_name_or_the_albums_name() {
    let playlists = vec![PlaylistInfo {
      generated_name: None,
      uri: "spotify:playlist:p1".into(),
      name: "Road Trip".into(),
      owner: "Me".into(),
      track_count: 3,
      id: Some("p1".into()),
      owner_id: None,
      collaborative: false,
      public: None,
      image_url: None,
    }];
    let label = |uri| context_label(uri, &playlists, "Blue Hour");
    assert_eq!(
      label(Some("spotify:playlist:p1")),
      Some(("playlist".into(), "Road Trip".into()))
    );
    assert_eq!(
      label(Some("spotify:album:a1")),
      Some(("album".into(), "Blue Hour".into()))
    );
    assert_eq!(label(Some("spotify:playlist:other")), None);
    assert_eq!(label(Some("spotify:artist:x")), None);
    assert_eq!(label(None), None);
  }

  #[test]
  fn fresh_revisions_read_as_zero() {
    let revisions = DisplayRevisions::default();
    assert_eq!(Seen::of(&revisions).connection, 0);
  }

  #[test]
  fn the_saved_library_brings_its_play_times_back_so_the_playlists_tab_orders_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let pages = saved_pages(dir.path());
    let mut library = crate::egui_ui::demo::library();
    library.played.insert("spotify:playlist:a".into(), 1_000);
    pages.store(&PageKey::Library, &library);
    pages.flush();
    let mut snapshot = Snapshot::default();
    restore(&mut snapshot, &saved_pages(dir.path()), Instant::now());
    assert_eq!(snapshot.library.played, library.played);
    assert!(snapshot.stale.library);
  }

  #[test]
  fn home_and_library_survive_a_restart_stale_and_the_engines_answer_replaces_them_quietly() {
    let dir = tempfile::tempdir().unwrap();
    let pages = Arc::new(super::tests::saved_pages(dir.path()));
    pages.store(&PageKey::Home, &crate::egui_ui::demo::home());
    pages.store(&PageKey::Library, &crate::egui_ui::demo::library());
    pages.flush();
    let mut snapshot = Snapshot::default();
    restore(&mut snapshot, &saved_pages(dir.path()), Instant::now());
    assert_eq!(*snapshot.home, crate::egui_ui::demo::home());
    assert_eq!(*snapshot.library, crate::egui_ui::demo::library());
    assert!(snapshot.stale.home && snapshot.stale.library);

    let shared = Shared::new(eframe::egui::Context::default());
    shared.update(|s| *s = snapshot);
    let mut publisher = Publisher::new(Arc::clone(&shared), pages);
    // The engine is up but has loaded nothing yet: the saved pages stay, still stale.
    let mut app = App::default();
    publisher.publish(&app, Instant::now());
    let waiting = shared.snapshot();
    assert_eq!(*waiting.library, crate::egui_ui::demo::library());
    assert!(waiting.stale.library && waiting.stale.home);
    // The playlists arrive: that section is replaced, the others keep their saved content, and
    // the pages are no longer stale.
    *app.playlists_mut() = Some(Default::default());
    *app.all_playlists_mut() = vec![crate::core::test_helpers::playlist_info(
      "n", "New list", "me", false,
    )];
    publisher.publish(&app, Instant::now());
    let fresh = shared.snapshot();
    assert_eq!(fresh.library.playlists.len(), 1);
    assert_eq!(fresh.library.playlists[0].card.name, "New list");
    assert_eq!(fresh.library.albums, crate::egui_ui::demo::library().albums);
    assert_eq!(fresh.home.jump_back[0].name, "New list");
    assert!(!fresh.stale.library && !fresh.stale.home);
  }

  #[test]
  fn an_opened_playlist_is_saved_comes_back_stale_after_a_restart_and_the_engines_rows_replace_it()
  {
    use crate::core::app::TrackTableContext;
    use crate::egui_ui::model::{Cached, CollectionView};
    use crate::egui_ui::nav::{Page, Target};
    use crate::egui_ui::pages::{content_of, Content};
    use rspotify::model::PlaylistId;
    let open_playlist = |tracks: usize| {
      let mut app = App::default();
      *app.all_playlists_mut() = vec![crate::core::test_helpers::playlist_info(
        "a", "Mine", "me", false,
      )];
      let rows = (0..tracks)
        .map(|n| crate::egui_ui::demo::track(&format!("Song {n}"), "Artist", n as u32))
        .collect();
      app.set_track_table(rows, TrackTableContext::MyPlaylists);
      app.playlist_track_table_id = Some(PlaylistId::from_id("a").unwrap());
      app.note_display_changes();
      app
    };
    let key = PageKey::Playlist("spotify:playlist:a".into());
    let page = Page::Playlist(Target {
      id: "spotify:playlist:a".into(),
      ..Target::default()
    });
    let dir = tempfile::tempdir().unwrap();
    // Session one: the engine delivers 3 rows, which are saved under the page's key.
    let pages = Arc::new(super::tests::saved_pages(dir.path()));
    let shared = Shared::new(eframe::egui::Context::default());
    let mut publisher = Publisher::new(Arc::clone(&shared), Arc::clone(&pages));
    publisher.publish(&open_playlist(3), Instant::now());
    pages.flush();
    assert!(matches!(content_of(&page, &shared.snapshot()), Content::Live(v) if v.len() == 3));
    // Session two: nothing is loaded, the page reads its snapshot from disk and shows it stale.
    let reopened = saved_pages(dir.path());
    let saved: CollectionView = reopened.load(&key).expect("the snapshot is on disk");
    assert_eq!(saved.tracks.len(), 3);
    let second = Shared::new(eframe::egui::Context::default());
    second.update(|s| s.cached = Arc::new(Cached::push(&s.cached, saved, true)));
    assert!(matches!(content_of(&page, &second.snapshot()), Content::Cached(v) if v.len() == 3));
    // The engine answers with 5 rows: they replace the snapshot and the page is no longer stale.
    let mut publisher = Publisher::new(Arc::clone(&second), Arc::new(reopened));
    publisher.publish(&open_playlist(5), Instant::now());
    assert!(matches!(content_of(&page, &second.snapshot()), Content::Live(v) if v.len() == 5));
  }

  /// The engine's open playlist `a` shows `rows` songs, `more` of them still to come.
  fn playlist_rows(app: &mut App, rows: &[usize], more: bool) {
    use crate::core::app::TrackTableContext;
    *app.all_playlists_mut() = vec![crate::core::test_helpers::playlist_info(
      "a", "Mine", "me", false,
    )];
    let tracks = rows
      .iter()
      .map(|n| crate::egui_ui::demo::track(&format!("Song {n}"), "Artist", *n as u32))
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
  }

  fn shown_rows(shared: &Arc<Shared>) -> Vec<String> {
    let snapshot = shared.snapshot();
    snapshot
      .collections
      .playlist
      .as_ref()
      .map(|view| view.tracks.iter().map(|t| t.name.clone()).collect())
      .unwrap_or_default()
  }

  #[test]
  fn a_reload_after_a_move_keeps_the_held_rows_until_it_is_as_long_then_replaces_them() {
    let dir = tempfile::tempdir().unwrap();
    let (mut publisher, shared) = publisher(dir.path());
    let t0 = Instant::now();
    let mut app = App::default();
    // The page holds 6 rows, already in the order the user dropped them.
    playlist_rows(&mut app, &[5, 0, 1, 2, 3, 4], false);
    publisher.publish(&app, t0);
    let held = shown_rows(&shared);
    assert_eq!(held.len(), 6);
    // The reload's first page: shorter, more to come. The page keeps its rows (and so its scroll).
    playlist_rows(&mut app, &[5, 0], true);
    publisher.publish(&app, t0);
    assert_eq!(shown_rows(&shared), held);
    playlist_rows(&mut app, &[5, 0, 1, 2], true);
    publisher.publish(&app, t0);
    assert_eq!(shown_rows(&shared), held);
    // As long as the held list: replaced, though more may come.
    playlist_rows(&mut app, &[5, 0, 1, 2, 3, 4], true);
    publisher.publish(&app, t0);
    assert_eq!(shown_rows(&shared).len(), 6);
    assert!(
      shared
        .snapshot()
        .collections
        .playlist
        .as_ref()
        .unwrap()
        .has_more
    );
  }

  #[test]
  fn a_reload_that_ends_shorter_after_a_removal_is_published_once_complete() {
    let dir = tempfile::tempdir().unwrap();
    let (mut publisher, shared) = publisher(dir.path());
    let t0 = Instant::now();
    let mut app = App::default();
    playlist_rows(&mut app, &[0, 1, 2, 3, 4, 5], false);
    publisher.publish(&app, t0);
    playlist_rows(&mut app, &[0, 1, 2], true);
    publisher.publish(&app, t0);
    assert_eq!(shown_rows(&shared).len(), 6, "held while paging in");
    playlist_rows(&mut app, &[0, 1, 2, 3, 4], false);
    publisher.publish(&app, t0);
    assert_eq!(shown_rows(&shared).len(), 5, "complete: the removal shows");
  }

  #[test]
  fn a_reload_that_stalls_does_not_freeze_the_page_on_the_old_rows() {
    let dir = tempfile::tempdir().unwrap();
    let (mut publisher, shared) = publisher(dir.path());
    let t0 = Instant::now();
    let mut app = App::default();
    playlist_rows(&mut app, &[0, 1, 2, 3, 4, 5], false);
    publisher.publish(&app, t0);
    playlist_rows(&mut app, &[0, 1], true);
    publisher.publish(&app, t0);
    assert_eq!(shown_rows(&shared).len(), 6);
    // Nothing changes in the engine any more (the prefetch failed): the tick still lets go.
    publisher.publish(&app, t0 + RELOAD_HOLD + std::time::Duration::from_secs(1));
    assert_eq!(shown_rows(&shared).len(), 2);
  }

  #[test]
  fn a_long_reload_is_looked_at_again_only_when_something_can_have_ended_it() {
    let dir = tempfile::tempdir().unwrap();
    let (mut publisher, shared) = publisher(dir.path());
    let t0 = Instant::now();
    let mut app = App::default();
    playlist_rows(&mut app, &[0, 1, 2, 3, 4, 5], false);
    publisher.publish(&app, t0);
    playlist_rows(&mut app, &[0, 1], true);
    publisher.publish(&app, t0);
    let tick = std::time::Duration::from_millis(250);
    assert!(publisher.reload_hold.is_some());
    assert!(!publisher.hold_due(t0 + tick), "no rebuild on a plain tick");
    // The rest arrives while the window edits the list: left alone until the edit is answered.
    let key = "spotify:playlist:a";
    shared.edit_sent(key);
    playlist_rows(&mut app, &[0, 1, 2, 3, 4], false);
    publisher.publish(&app, t0 + tick);
    assert_eq!(shown_rows(&shared).len(), 6);
    shared.edit_answered(key);
    publisher.publish(&app, t0 + tick * 2);
    assert_eq!(shown_rows(&shared).len(), 5);
    assert!(publisher.reload_hold.is_none());
  }

  #[test]
  fn revisions_that_move_without_a_visible_change_do_not_redraw_the_window() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = eframe::egui::Context::default();
    // Whether a redraw was asked for since the last call; the frames it takes are drawn.
    let taken = |ctx: &eframe::egui::Context| {
      let asked = ctx.has_requested_repaint();
      while ctx.has_requested_repaint() {
        ctx
          .run_ui(Default::default(), |_| {})
          .textures_delta
          .clear();
      }
      asked
    };
    let shared = Shared::new(ctx.clone());
    let mut publisher = Publisher::new(Arc::clone(&shared), Arc::new(saved_pages(dir.path())));
    let mut app = App::default();
    playlist_rows(&mut app, &[0, 1, 2], false);
    publisher.publish(&app, Instant::now());
    assert!(taken(&ctx));
    for (name, domain) in [
      ("Queue", DisplayDomain::Queue),
      ("RecentlyPlayed", DisplayDomain::RecentlyPlayed),
      ("Devices", DisplayDomain::Devices),
      ("Status", DisplayDomain::Status),
      ("Settings", DisplayDomain::Settings),
      ("Library", DisplayDomain::Library),
      ("TrackTable", DisplayDomain::TrackTable),
      ("LikedSongs", DisplayDomain::LikedSongs),
    ] {
      app.bump_display(domain);
      publisher.publish(&app, Instant::now());
      assert!(!taken(&ctx), "{name} drew the window for nothing");
    }
    app.set_status_message("Saved", 5);
    app.note_display_changes();
    publisher.publish(&app, Instant::now());
    assert!(taken(&ctx), "a change still shows");
  }

  #[test]
  fn a_list_that_grew_by_an_added_track_is_published_when_its_reload_reaches_it() {
    let dir = tempfile::tempdir().unwrap();
    let (mut publisher, shared) = publisher(dir.path());
    let t0 = Instant::now();
    let mut app = App::default();
    playlist_rows(&mut app, &[0, 1, 2, 3, 4, 5], true);
    publisher.publish(&app, t0);
    // The reload reads the first page again (held), then the rest with the new row at its end.
    playlist_rows(&mut app, &[0, 1, 2], true);
    publisher.publish(&app, t0);
    assert_eq!(shown_rows(&shared).len(), 6);
    playlist_rows(&mut app, &[0, 1, 2, 3, 4, 5, 6], false);
    publisher.publish(&app, t0);
    assert_eq!(shown_rows(&shared).last().unwrap(), "Song 6");
  }

  #[test]
  fn a_reload_that_ends_equal_to_the_held_rows_ends_its_hold() {
    let dir = tempfile::tempdir().unwrap();
    let (mut publisher, shared) = publisher(dir.path());
    let t0 = Instant::now();
    let mut app = App::default();
    let six = [0, 1, 2, 3, 4, 5];
    playlist_rows(&mut app, &six, false);
    publisher.publish(&app, t0);
    playlist_rows(&mut app, &[0, 1], true);
    publisher.publish(&app, t0);
    assert!(publisher.reload_hold.is_some());
    playlist_rows(&mut app, &six, false);
    publisher.publish(&app, t0 + std::time::Duration::from_secs(1));
    assert!(publisher.reload_hold.is_none(), "no stale hold is left");
    // A later reload starts its own 30 s, not the old one's.
    let later = t0 + RELOAD_HOLD * 3;
    playlist_rows(&mut app, &[0, 1], true);
    publisher.publish(&app, later);
    assert_eq!(shown_rows(&shared).len(), 6);
  }

  #[test]
  fn another_playlist_opening_shorter_is_not_held() {
    let dir = tempfile::tempdir().unwrap();
    let (mut publisher, shared) = publisher(dir.path());
    let t0 = Instant::now();
    let mut app = App::default();
    playlist_rows(&mut app, &[0, 1, 2, 3, 4, 5], false);
    publisher.publish(&app, t0);
    playlist_rows(&mut app, &[0, 1], true);
    *app.all_playlists_mut() = vec![crate::core::test_helpers::playlist_info(
      "b", "Other", "me", false,
    )];
    app.playlist_track_table_id = rspotify::model::PlaylistId::from_id("b").ok();
    app.note_display_changes();
    publisher.publish(&app, t0);
    assert_eq!(shown_rows(&shared).len(), 2);
  }

  fn app_with_playlists(images: &[Option<&str>]) -> App {
    let mut app = App::default();
    app.spotify_connected = true;
    let list: Vec<PlaylistInfo> = images
      .iter()
      .enumerate()
      .map(|(n, image)| PlaylistInfo {
        image_url: image.map(str::to_owned),
        ..crate::core::test_helpers::playlist_info(&n.to_string(), "P", "me", false)
      })
      .collect();
    *app.playlists_mut() = Some(crate::core::pagination::Paged {
      items: list.clone(),
      offset: 0,
      limit: 50,
      total: list.len() as u32,
      next: None,
      previous: None,
    });
    *app.all_playlists_mut() = list;
    app
  }

  fn covers(names: &[&str]) -> Lookup {
    Lookup::Covers {
      covers: names
        .iter()
        .map(|n| format!("https://i.scdn.co/image/{n}"))
        .collect(),
      complete: true,
    }
  }

  fn publisher(dir: &std::path::Path) -> (Publisher, Arc<Shared>) {
    let shared = Shared::new(eframe::egui::Context::default());
    let publisher = Publisher::new(Arc::clone(&shared), Arc::new(saved_pages(dir)));
    (publisher, shared)
  }

  #[test]
  fn only_playlists_without_a_picture_or_a_mosaic_are_looked_up_one_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let (mut publisher, _) = publisher(dir.path());
    let app = app_with_playlists(&[Some("https://i.scdn.co/image/own"), None, None]);
    let t0 = Instant::now();
    assert_eq!(
      publisher.backfill_next(&app, t0).as_deref(),
      Some("spotify:playlist:1")
    );
    assert_eq!(publisher.backfill_next(&app, t0), None, "one at a time");
    publisher.backfill_done("spotify:playlist:1", covers(&["a", "b", "c", "d"]), t0);
    let t1 = t0 + crate::egui_ui::cache::BACKFILL_EVERY;
    assert_eq!(
      publisher.backfill_next(&app, t1).as_deref(),
      Some("spotify:playlist:2")
    );
    publisher.backfill_done("spotify:playlist:2", Lookup::Skip, t1);
    let t2 = t1 + crate::egui_ui::cache::BACKFILL_EVERY;
    assert_eq!(
      publisher.backfill_next(&app, t2),
      None,
      "everything is known or tried"
    );
  }

  #[test]
  fn a_background_mosaic_reaches_the_library_and_an_opened_playlist_replaces_it() {
    let dir = tempfile::tempdir().unwrap();
    let (mut publisher, shared) = publisher(dir.path());
    let mut app = app_with_playlists(&[None]);
    let t0 = Instant::now();
    publisher.publish(&app, t0);
    let uri = publisher.backfill_next(&app, t0).unwrap();
    publisher.backfill_done(&uri, covers(&["a", "b", "c", "d"]), t0);
    publisher.publish(&app, t0);
    let shown = |shared: &Arc<Shared>| {
      shared.snapshot().library.playlists[0]
        .card
        .image_url
        .clone()
    };
    let background = crate::egui_ui::cache::mosaic_key(
      &["a", "b", "c", "d"].map(|n| format!("https://i.scdn.co/image/{n}")),
    );
    assert_eq!(shown(&shared), Some(background));
    // The user opens it: its loaded rows give the entry.
    let rows = ["w", "x", "y", "z"]
      .iter()
      .map(|n| crate::core::plugin_api::TrackInfo {
        image_url: Some(format!("https://i.scdn.co/image/{n}")),
        ..crate::egui_ui::demo::track("t", "A", 1)
      })
      .collect();
    app.set_track_table(rows, crate::core::app::TrackTableContext::MyPlaylists);
    app.playlist_track_table_id = rspotify::model::PlaylistId::from_id("0").ok();
    app.note_display_changes();
    publisher.publish(&app, t0);
    let opened = crate::egui_ui::cache::mosaic_key(
      &["w", "x", "y", "z"].map(|n| format!("https://i.scdn.co/image/{n}")),
    );
    assert_eq!(shown(&shared), Some(opened.clone()));
    // A slow background answer for it does not overwrite the newer one.
    publisher.backfill_done(&uri, covers(&["a", "b", "c", "d"]), t0);
    publisher.publish(&app, t0);
    assert_eq!(shown(&shared), Some(opened));
  }

  #[test]
  fn the_made_for_you_playlists_without_a_picture_are_looked_up_after_the_library_and_dressed() {
    let dir = tempfile::tempdir().unwrap();
    let (mut publisher, shared) = publisher(dir.path());
    let mut app = app_with_playlists(&[None]);
    app.end_discover_fetch(Some(crate::core::test_helpers::discover_shelves()));
    app.note_display_changes();
    let mut now = Instant::now();
    publisher.publish(&app, now);
    let mut asked = Vec::new();
    while let Some(uri) = publisher.backfill_next(&app, now) {
      publisher.backfill_done(&uri, covers(&["a", "b", "c", "d"]), now);
      asked.push(uri);
      now += crate::egui_ui::cache::BACKFILL_EVERY;
    }
    assert_eq!(asked[0], "spotify:playlist:0", "the library goes first");
    assert_eq!(asked.len(), 4, "then the three Made For You playlists");
    assert!(asked[1].starts_with("spotify:playlist:37i9dQZ"));
    publisher.publish(&app, now);
    let home = shared.snapshot().home;
    let cards: Vec<_> = home
      .made_for_you
      .iter()
      .flat_map(|shelf| &shelf.cards)
      .collect();
    assert_eq!(cards.len(), 3);
    assert!(cards.iter().all(|card| card
      .image_url
      .as_deref()
      .is_some_and(|u| u.starts_with("mosaic:"))));
  }

  /// The user's sequence: Home shows blank Made For You cards, the playlist is opened (its
  /// mosaic is stored under its `spotify:playlist:` uri), Home is rebuilt and the card has it.
  /// One card carries a picture URL from a host the cover cache refuses, which is as blank as none.
  #[test]
  fn opening_a_made_for_you_playlist_gives_its_home_card_the_mosaic() {
    let dir = tempfile::tempdir().unwrap();
    let (mut publisher, shared) = publisher(dir.path());
    let mut app = app_with_playlists(&[]);
    let mut shelves = crate::core::test_helpers::discover_shelves();
    shelves[0].playlists[0].image_url = Some("https://elsewhere.example/daylist.jpg".into());
    let id = "37i9dQZF1E000000000001";
    let uri = format!("spotify:playlist:{id}");
    assert_eq!(shelves[0].playlists[0].uri, uri);
    app.end_discover_fetch(Some(shelves));
    app.note_display_changes();
    let t0 = Instant::now();
    publisher.publish(&app, t0);
    let card = |shared: &Arc<Shared>| {
      shared.snapshot().home.made_for_you[0].cards[0]
        .image_url
        .clone()
    };
    assert_eq!(card(&shared), None, "nothing to show before it was opened");
    let rows = ["w", "x", "y", "z"]
      .iter()
      .map(|n| crate::core::plugin_api::TrackInfo {
        image_url: Some(format!("https://i.scdn.co/image/{n}")),
        ..crate::egui_ui::demo::track("t", "A", 1)
      })
      .collect();
    app.set_track_table(rows, crate::core::app::TrackTableContext::MyPlaylists);
    app.playlist_track_table_id = rspotify::model::PlaylistId::from_id(id).ok();
    app.note_display_changes();
    publisher.publish(&app, t0);
    let mosaic = crate::egui_ui::cache::mosaic_key(
      &["w", "x", "y", "z"].map(|n| format!("https://i.scdn.co/image/{n}")),
    );
    assert_eq!(card(&shared), Some(mosaic));
  }

  #[test]
  fn only_playing_a_playlist_records_it_for_the_librarys_recent_sort_not_opening_it() {
    let dir = tempfile::tempdir().unwrap();
    let (mut publisher, shared) = publisher(dir.path());
    let mut app = app_with_playlists(&[None, None]);
    let t0 = Instant::now();
    publisher.publish(&app, t0);
    assert!(shared.snapshot().library.played.is_empty());
    let rows = ["w", "x", "y", "z"]
      .iter()
      .map(|n| crate::core::plugin_api::TrackInfo {
        image_url: Some(format!("https://i.scdn.co/image/{n}")),
        ..crate::egui_ui::demo::track("t", "A", 1)
      })
      .collect();
    app.set_track_table(rows, crate::core::app::TrackTableContext::MyPlaylists);
    app.playlist_track_table_id = rspotify::model::PlaylistId::from_id("0").ok();
    app.note_display_changes();
    publisher.publish(&app, t0);
    assert!(
      shared.snapshot().library.played.is_empty(),
      "a playlist that was only opened is not played"
    );
    // Playback starting from it does count; the same context again changes nothing.
    publisher.playing_started(Some("spotify:playlist:0".into()));
    publisher.playing_started(Some("spotify:album:a".into()));
    publisher.publish(&app, t0);
    let played = shared.snapshot().library.played.clone();
    assert_eq!(played.len(), 1);
    assert!(played.contains_key("spotify:playlist:0"));
    // It survives a restart through the page cache.
    publisher.finish(&app);
    drop(publisher);
    let (_, shared2) = self::publisher(dir.path());
    let again = Recents::load(&saved_pages(dir.path()));
    assert!(again.times().contains_key("spotify:playlist:0"));
    drop(shared2);
  }

  #[test]
  fn a_failed_lookup_pauses_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let (mut publisher, _) = publisher(dir.path());
    let app = app_with_playlists(&[None, None]);
    let t0 = Instant::now();
    let uri = publisher.backfill_next(&app, t0).unwrap();
    publisher.backfill_done(&uri, Lookup::Stop, t0);
    let soon = t0 + crate::egui_ui::cache::BACKFILL_EVERY * 60;
    assert_eq!(publisher.backfill_next(&app, soon), None);
    let later = t0 + std::time::Duration::from_secs(600);
    assert_eq!(publisher.backfill_next(&app, later), Some(uri));
  }

  #[test]
  fn a_credits_lookup_that_comes_back_rebuilds_the_playback_view_and_a_failed_one_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let (mut publisher, _shared) = publisher(dir.path());
    publisher.credits_done("spotify:track:t1", None);
    assert!(!publisher.credits_moved);
    publisher.credits_done(
      "spotify:track:t1",
      Some(Credits {
        album_id: Some("alb".into()),
        artists: Vec::new(),
      }),
    );
    assert!(publisher.credits_moved);
    // The playing track's own lookup fills the view's ids when the uri matches.
    assert_eq!(
      publisher
        .credits
        .get("spotify:track:t1")
        .and_then(|c| c.album_id.as_deref()),
      Some("alb")
    );
  }
}

#[cfg(test)]
mod known_track_tests {
  use super::*;
  use crate::egui_ui::demo;

  fn playing(uri: &str, title: &str) -> NowPlaying {
    NowPlaying {
      title: title.into(),
      uri: Some(uri.into()),
      ..NowPlaying::default()
    }
  }

  #[test]
  fn a_track_the_soloist_push_names_is_shown_from_what_the_window_knows() {
    let mut next = demo::track("New Song", "Band", 7);
    next.uri = Some("spotify:track:new".into());
    next.image_url = Some("http://c/new.jpg".into());
    let mut item = playing("spotify:track:old", "Old Song");
    let shown = show_known(&mut item, Some("spotify:track:new"), |_| Some(next.clone()));
    assert!(shown);
    assert_eq!(item.title, "New Song");
    assert_eq!(item.uri.as_deref(), Some("spotify:track:new"));
    assert_eq!(item.image_url.as_deref(), Some("http://c/new.jpg"));
  }

  #[test]
  fn an_unknown_new_track_keeps_what_the_engine_shows_until_its_poll() {
    let mut item = playing("spotify:track:old", "Old Song");
    assert!(!show_known(&mut item, Some("spotify:track:new"), |_| None));
    assert_eq!(item.title, "Old Song");
  }

  #[test]
  fn a_matching_item_with_a_cover_is_left_alone_and_one_without_gets_the_known_cover() {
    let mut known = demo::track("Song", "Band", 1);
    known.image_url = Some("http://c/s.jpg".into());
    let mut with_cover = playing("spotify:track:a", "Song");
    with_cover.image_url = Some("http://c/own.jpg".into());
    assert!(!show_known(&mut with_cover, None, |_| Some(known.clone())));
    assert_eq!(with_cover.image_url.as_deref(), Some("http://c/own.jpg"));
    let mut bare = playing("spotify:track:a", "Song");
    assert!(show_known(&mut bare, None, |_| Some(known.clone())));
    assert_eq!(bare.image_url.as_deref(), Some("http://c/s.jpg"));
    assert_eq!(bare.title, "Song");
  }

  #[test]
  fn a_song_of_the_open_playlist_is_found_by_uri_and_an_unchanged_uri_is_looked_up_once() {
    let mut app = App::default();
    let mut song = demo::track("In The Table", "Band", 3);
    song.uri = Some("spotify:track:intable".into());
    app.track_table.tracks = vec![song];
    app.note_display_changes();
    assert_eq!(
      known_track(&app, "spotify:track:intable").map(|track| track.name),
      Some("In The Table".to_owned())
    );
    let mut lookup = MemoryLookup::default();
    let mut asked = 0;
    for _ in 0..3 {
      lookup.find("spotify:track:unknown", |_| {
        asked += 1;
        None
      });
    }
    assert_eq!(asked, 1, "a miss on an unchanged uri is not scanned again");
    lookup.find("spotify:track:other", |_| {
      asked += 1;
      None
    });
    assert_eq!(asked, 2, "another uri is looked up");
    lookup.forget();
    lookup.find("spotify:track:other", |_| {
      asked += 1;
      None
    });
    assert_eq!(
      asked, 3,
      "a moved queue or table lets the miss be tried again"
    );
  }

  #[test]
  fn a_soloist_track_event_shows_a_song_of_the_open_playlist_at_once_without_a_tick() {
    use crate::infra::soloist::protocol::Event;
    use futures::FutureExt;
    let dir = tempfile::tempdir().unwrap();
    let pages = Arc::new(super::tests::saved_pages(dir.path()));
    let shared = Shared::new(eframe::egui::Context::default());
    let mut publisher = Publisher::new(Arc::clone(&shared), pages);
    let mut app = App::default();
    app.spotify_connected = true;
    let mut context = crate::core::test_helpers::playing_with_art("old", "http://c/old.jpg");
    context.device.id = Some("soloist-device".into());
    app.current_playback_context = Some(context);
    let (link, _rx) = crate::infra::soloist::SoloistLink::test_pair("soloist-device");
    app.install_soloist_link(link.clone());
    app.apply_soloist_event(
      &link,
      &Event::Auth {
        logged_in: true,
        is_active: true,
      },
    );
    let mut next = demo::track("New Song", "Band", 9);
    next.uri = Some("spotify:track:new".into());
    next.image_url = Some("http://c/new.jpg".into());
    app.track_table.tracks = vec![next];
    app.note_display_changes();
    publisher.publish(&app, Instant::now());
    assert_eq!(
      shared.snapshot().playback.item.as_ref().unwrap().title,
      "Cover Song"
    );
    let wake = app.soloist_shown();
    assert!(
      wake.notified().now_or_never().is_none(),
      "nothing woke it yet"
    );
    app.apply_soloist_event(
      &link,
      &Event::Track {
        uri: Some("spotify:track:new".into()),
        is_episode: false,
      },
    );
    assert!(
      wake.notified().now_or_never().is_some(),
      "the track event wakes the loop"
    );
    publisher.publish(&app, Instant::now());
    let item = shared.snapshot().playback.item.clone().unwrap();
    assert_eq!(
      (item.title.as_str(), item.uri.as_deref()),
      ("New Song", Some("spotify:track:new"))
    );
    assert_eq!(item.image_url.as_deref(), Some("http://c/new.jpg"));
  }

  fn at(seconds: f64) -> Instant {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *START.get_or_init(Instant::now) + std::time::Duration::from_secs_f64(seconds)
  }

  fn local_song() -> NowPlaying {
    playing("file:///music/a.mp3", "Local Song")
  }

  #[test]
  fn after_a_local_song_the_old_spotify_song_never_shows_until_the_player_reports_the_next() {
    let mut bridge = Bridge::default();
    let held = "spotify:track:held";
    assert!(matches!(
      bridge.step(&local_song(), Some(held), None, at(0.0)),
      Bridged::Pass
    ));
    // The file is dropped; the player still holds the old song, the session aims at a target.
    let old = playing(held, "Old Spotify Song");
    let target = Some(Some("spotify:track:target".to_owned()));
    match bridge.step(&old, Some(held), target.clone(), at(1.0)) {
      Bridged::Target(uri, local) => {
        assert_eq!(uri, "spotify:track:target");
        assert_eq!(local.title, "Local Song");
      }
      _ => panic!("the target is shown, never the old song"),
    }
    // A shuffle picks by itself: the local song stays up.
    assert!(matches!(
      bridge.step(&old, Some(held), Some(None), at(1.5)),
      Bridged::Keep(local) if local.title == "Local Song"
    ));
    // The player reports the song it was sent to: whatever it says shows.
    let new = playing("spotify:track:target", "Target");
    assert!(matches!(
      bridge.step(&new, Some("spotify:track:target"), target, at(1.6)),
      Bridged::Pass
    ));
    assert!(matches!(
      bridge.step(&old, Some(held), Some(None), at(1.7)),
      Bridged::Pass
    ));
  }

  #[test]
  fn the_held_local_song_has_a_limit_and_never_covers_a_stop_or_a_session_that_ended() {
    let held = "spotify:track:held";
    let old = playing(held, "Old");
    let step = |bridge: &mut Bridge, item: &NowPlaying, reported, arriving, t| {
      bridge.step(item, reported, arriving, at(t))
    };
    let mut bridge = Bridge::default();
    step(&mut bridge, &local_song(), Some(held), None, 0.0);
    assert!(matches!(
      step(&mut bridge, &old, Some(held), Some(None), 1.0),
      Bridged::Keep(_)
    ));
    assert!(!bridge.due(at(2.9)));
    assert!(bridge.due(at(3.0)), "2 s after the first held build");
    assert!(matches!(
      step(&mut bridge, &old, Some(held), Some(None), 3.0),
      Bridged::Pass
    ));
    assert!(!bridge.due(at(9.0)), "ended with the limit");
    // No session any more: the song the player holds shows.
    let mut bridge = Bridge::default();
    step(&mut bridge, &local_song(), Some(held), None, 0.0);
    assert!(matches!(
      step(&mut bridge, &old, Some(held), None, 0.5),
      Bridged::Pass
    ));
    // The player reports nothing (a stop or an error): nothing is covered.
    let mut bridge = Bridge::default();
    step(&mut bridge, &local_song(), Some(held), None, 0.0);
    let nothing = NowPlaying::default();
    assert!(matches!(
      step(&mut bridge, &nothing, None, Some(None), 0.5),
      Bridged::Pass
    ));
    // The target is the song the player holds: it shows at once.
    let mut bridge = Bridge::default();
    step(&mut bridge, &local_song(), Some(held), None, 0.0);
    assert!(matches!(
      step(
        &mut bridge,
        &old,
        Some(held),
        Some(Some(held.to_owned())),
        0.5
      ),
      Bridged::Pass
    ));
  }

  #[test]
  fn a_playing_song_file_gets_its_cover_key_and_an_artistless_one_no_empty_artist() {
    let mut song = playing("file:///music/a%20b.mp3", "Song");
    song.artists = vec![String::new()];
    dress_song_file(&mut song);
    assert_eq!(
      song.image_url.as_deref(),
      Some("localcover:file:///music/a%20b.mp3")
    );
    assert!(song.artists.is_empty());
    let mut tagged = playing("file:///music/b.mp3", "Song");
    tagged.artists = vec!["Band".into()];
    dress_song_file(&mut tagged);
    assert_eq!(tagged.artists, ["Band"]);
    // A Spotify track keeps what the engine gave: no key, and no cover invented.
    let mut spotify = playing("spotify:track:a", "Song");
    dress_song_file(&mut spotify);
    assert_eq!(spotify.image_url, None);
  }
}

#[cfg(test)]
mod local_row_tests {
  use super::*;
  use crate::core::app::{PlaylistItemMeta, TrackTableContext};
  use crate::core::plugin_api::TrackInfo;
  use crate::egui_ui::local_match::Matcher;
  use crate::egui_ui::model::{LocalWhy, Snapshot};

  fn song(name: &str, artist: &str, album: &str, seconds: u64, file: &str) -> TrackInfo {
    TrackInfo {
      uri: Some(format!("file:///music/{file}")),
      artists: vec![artist.to_owned()],
      album: album.to_owned(),
      duration_ms: seconds * 1000,
      is_local: true,
      ..crate::egui_ui::demo::track(name, artist, 1)
    }
  }

  fn files() -> Vec<TrackInfo> {
    vec![
      song("Beta", "Band", "Album", 200, "beta.mp3"),
      // Two different songs that both fit an entry without an artist.
      song("Intro", "One", "A", 60, "one.mp3"),
      song("Intro", "Two", "B", 60, "two.mp3"),
    ]
  }

  const MATCHED: &str = "spotify:local:Band:Album:Beta:200";
  const MISSING: &str = "spotify:local:Band:Album:Nowhere:90";
  const AMBIGUOUS: &str = "spotify:local:::Intro:60";

  /// The open playlist "a": a Spotify row and three local rows.
  fn app_with_local_rows() -> App {
    let mut app = App::default();
    *app.all_playlists_mut() = vec![crate::core::test_helpers::playlist_info(
      "a", "Mine", "me", false,
    )];
    let mut tracks = vec![crate::egui_ui::demo::track("Alpha", "Band", 1)];
    for name in ["Beta", "Nowhere", "Intro"] {
      tracks.push(TrackInfo {
        uri: None,
        id: None,
        is_local: true,
        ..crate::egui_ui::demo::track(name, "Band", 2)
      });
    }
    app.set_track_table(tracks, TrackTableContext::MyPlaylists);
    app.playlist_track_table_id = rspotify::model::PlaylistId::from_id("a").ok();
    app.playlist_track_positions = Some(vec![0, 1, 2, 3]);
    app.note_display_changes();
    app
  }

  fn record_entries(app: &mut App) {
    let meta = |uri: &str| PlaylistItemMeta {
      local_uri: Some(uri.to_owned()),
      ..Default::default()
    };
    app.record_playlist_page_meta(
      "a",
      0,
      4,
      4,
      vec![(1, meta(MATCHED)), (2, meta(MISSING)), (3, meta(AMBIGUOUS))],
    );
  }

  fn publisher(dir: &std::path::Path) -> (Publisher, Arc<Shared>) {
    let shared = Shared::new(eframe::egui::Context::default());
    let pages = Pages::open(
      dir.to_path_buf(),
      1 << 20,
      std::time::Duration::from_millis(1),
    );
    (Publisher::new(Arc::clone(&shared), Arc::new(pages)), shared)
  }

  fn playlist(shared: &Shared) -> Arc<CollectionView> {
    Arc::clone(shared.snapshot().collections.playlist.as_ref().unwrap())
  }

  #[test]
  fn a_matched_an_unmatched_and_an_ambiguous_local_row_each_resolve_their_own_way() {
    let dir = tempfile::tempdir().unwrap();
    let (mut publisher, shared) = publisher(dir.path());
    let mut app = app_with_local_rows();
    record_entries(&mut app);
    publisher.set_matcher(Matcher::build(&files()));
    publisher.publish(&app, Instant::now());
    let view = playlist(&shared);
    assert!(view.local(0).is_none(), "a Spotify row has no local entry");
    let matched = view.local(1).unwrap();
    assert_eq!(matched.uri, MATCHED);
    assert_eq!(matched.file.as_deref(), Some("file:///music/beta.mp3"));
    let missing = view.local(2).unwrap();
    assert_eq!(
      (missing.file.as_deref(), missing.why),
      (None, LocalWhy::NotFound)
    );
    let ambiguous = view.local(3).unwrap();
    assert_eq!(
      ambiguous.file, None,
      "two different files fit: none is chosen"
    );
    // The row's track keeps no uri, so nothing takes it for a Spotify track.
    assert!(view.tracks.iter().skip(1).all(|track| track.uri.is_none()));
  }

  /// A mixed session of "spotify:playlist:p" at its first song, Spotify's list holding `b`.
  fn app_in_a_mixed_session() -> App {
    use crate::core::mixed_plan::Entry;
    let mut app = App::default();
    app.mixed_soloist_for_test();
    app.mixed_set_library(true);
    app.queue = Some(crate::core::app::QueueState {
      currently_playing: None,
      queue: vec![crate::core::plugin_api::PlayableInfo::Track(
        crate::core::test_helpers::queued_track("spotify:track:b", "Bee"),
      )],
    });
    app.mixed_play(crate::core::app::MixedPlay {
      playlist: "spotify:playlist:p".to_owned(),
      order: Some(vec![
        Entry::spotify("spotify:track:a"),
        Entry::local(
          "spotify:local:Band:Album:Beta:200",
          "file:///music/beta.mp3",
        ),
        Entry::spotify("spotify:track:b"),
      ]),
      shown: None,
      shuffle: Some(false),
      target: crate::core::app::MixedTarget::Entry {
        uri: "spotify:track:a".to_owned(),
        position: Some(0),
        file: None,
      },
    });
    app.note_display_changes();
    app
  }

  #[test]
  fn the_published_queue_lists_the_sessions_local_song_between_spotifys_rows() {
    let dir = tempfile::tempdir().unwrap();
    let (mut publisher, shared) = publisher(dir.path());
    let app = app_in_a_mixed_session();
    publisher.publish(&app, Instant::now());
    let queue = Arc::clone(&shared.snapshot().queue);
    assert_eq!(queue.titles(), ["Beta", "Bee"]);
    let local = queue.local_at(0).expect("the first row is the local song");
    assert_eq!(
      (local.entry, local.uri.as_str()),
      (1, "spotify:local:Band:Album:Beta:200")
    );
    // Spotify's row keeps its place in the engine's list.
    assert_eq!(queue.engine_index(1), 0);
    assert!(queue.local_at(1).is_none());
  }

  #[test]
  fn a_playlist_with_no_session_publishes_the_engines_queue_as_it_was() {
    let mut app = app_in_a_mixed_session();
    let with = queue_view(&app, &[]);
    assert_eq!(with.locals.len(), 1);
    app.mixed_play(crate::core::app::MixedPlay {
      playlist: "spotify:playlist:p".to_owned(),
      order: Some(vec![crate::core::mixed_plan::Entry::spotify(
        "spotify:track:a",
      )]),
      shown: None,
      shuffle: Some(false),
      target: crate::core::app::MixedTarget::First,
    });
    assert_eq!(app.mixed_context(), None);
    let without = queue_view(&app, &[]);
    assert!(without.locals.is_empty());
    assert_eq!(without.titles(), ["Bee"]);
    assert_eq!(without.origin, [0]);
    assert_eq!(without.manual, 0);
  }

  #[test]
  fn with_local_files_off_the_open_playlist_has_no_local_rows_as_before_the_feature() {
    let dir = tempfile::tempdir().unwrap();
    let (mut publisher, shared) = publisher(dir.path());
    let mut app = app_with_local_rows();
    record_entries(&mut app);
    publisher.set_matcher(Matcher::off());
    publisher.publish(&app, Instant::now());
    let view = playlist(&shared);
    assert!(view.locals.is_empty(), "no row is resolved");
    assert!(view.local(1).is_none());
    // Switched on, the same rows resolve.
    publisher.set_matcher(Matcher::build(&files()));
    publisher.publish(&app, Instant::now());
    assert!(playlist(&shared).local(1).is_some());
  }

  #[test]
  fn with_play_local_songs_off_the_rows_keep_their_entries_but_name_no_file() {
    let dir = tempfile::tempdir().unwrap();
    let (mut publisher, shared) = publisher(dir.path());
    let mut app = app_with_local_rows();
    record_entries(&mut app);
    publisher.set_matcher(Matcher::build(&files()).with_playing(false));
    publisher.publish(&app, Instant::now());
    let view = playlist(&shared);
    let row = view.local(1).expect("the row keeps its entry");
    assert_eq!(row.file, None);
    assert_eq!(row.why, LocalWhy::PlayingOff);
    assert!(
      view.playlist_uri(1).is_some(),
      "it can still be removed and moved"
    );
  }

  #[test]
  fn a_finished_rescan_resolves_the_open_playlist_again_without_any_engine_change() {
    let dir = tempfile::tempdir().unwrap();
    let (mut publisher, shared) = publisher(dir.path());
    let mut app = app_with_local_rows();
    record_entries(&mut app);
    publisher.set_matcher(Matcher::empty(LocalWhy::Waiting));
    publisher.publish(&app, Instant::now());
    let before = playlist(&shared);
    assert_eq!(before.local(1).unwrap().file, None);
    assert_eq!(before.local(1).unwrap().why, LocalWhy::Waiting);
    // The scan ends: the same rows now find their files.
    publisher.set_matcher(Matcher::build(&files()));
    publisher.publish(&app, Instant::now());
    assert!(playlist(&shared).local(1).unwrap().file.is_some());
    // The folder is read again: the rows keep the files they had and say why they are unsure.
    let again = Matcher::build(&files()).with_why(LocalWhy::Waiting);
    publisher.set_matcher(again);
    publisher.publish(&app, Instant::now());
    // The folder changes: the files are gone.
    publisher.set_matcher(Matcher::empty(LocalWhy::NoFolder));
    publisher.publish(&app, Instant::now());
    let view = playlist(&shared);
    assert_eq!(view.local(1).unwrap().file, None);
    assert_eq!(view.local(1).unwrap().why, LocalWhy::NoFolder);
  }

  #[test]
  fn an_entry_that_arrives_after_its_rows_still_reaches_the_page() {
    let dir = tempfile::tempdir().unwrap();
    let (mut publisher, shared) = publisher(dir.path());
    let mut app = app_with_local_rows();
    publisher.set_matcher(Matcher::build(&files()));
    publisher.publish(&app, Instant::now());
    assert!(playlist(&shared).locals.is_empty(), "no entry known yet");
    record_entries(&mut app);
    publisher.publish(&app, Instant::now());
    assert!(playlist(&shared)
      .local(1)
      .is_some_and(|row| row.file.is_some()));
  }

  #[test]
  fn the_publishers_own_updates_never_reset_the_local_files_list() {
    let dir = tempfile::tempdir().unwrap();
    let (mut publisher, shared) = publisher(dir.path());
    let list = Arc::new(CollectionView {
      kind: Kind::Local,
      key: crate::egui_ui::model::LOCAL_KEY.into(),
      tracks: files(),
      ..CollectionView::default()
    });
    {
      let list = Arc::clone(&list);
      shared.update(move |snapshot: &mut Snapshot| {
        Arc::make_mut(&mut snapshot.collections).local = Some(list);
      });
    }
    let mut app = app_with_local_rows();
    record_entries(&mut app);
    // A playlist opening, a matcher change and an edit of the open page all rebuild collections.
    publisher.publish(&app, Instant::now());
    publisher.set_matcher(Matcher::build(&files()));
    publisher.publish(&app, Instant::now());
    shared.update(|snapshot| {
      crate::egui_ui::edit::forget_playlist(snapshot, "spotify:playlist:zzz");
    });
    app.note_display_changes();
    publisher.publish(&app, Instant::now());
    let kept = shared.snapshot().collections.local.clone();
    assert!(
      kept.as_ref().is_some_and(|held| Arc::ptr_eq(held, &list)),
      "the Local files list is still the one the runtime published"
    );
  }

  #[test]
  fn a_saved_playlist_keeps_the_entry_of_a_local_row_and_never_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let (mut publisher, shared) = publisher(dir.path());
    let mut app = app_with_local_rows();
    record_entries(&mut app);
    publisher.set_matcher(Matcher::build(&files()));
    publisher.publish(&app, Instant::now());
    let view = playlist(&shared);
    let saved = serde_json::to_string(&*view).unwrap();
    assert!(saved.contains(MATCHED));
    assert!(
      !saved.contains("file:///"),
      "no file path is saved: {saved}"
    );
    let back: CollectionView = serde_json::from_str(&saved).unwrap();
    let row = back.local(1).unwrap();
    assert_eq!(row.uri, MATCHED);
    assert_eq!(
      row.file, None,
      "it must be matched again before it points anywhere"
    );
    assert_eq!(row.why, LocalWhy::Waiting);
    assert_eq!(back.playlist_uri(1).as_deref(), Some(MATCHED));
  }

  #[test]
  fn a_playlist_page_saved_by_an_older_build_loads_with_no_local_rows() {
    let dir = tempfile::tempdir().unwrap();
    let (mut publisher, shared) = publisher(dir.path());
    let app = app_with_local_rows();
    publisher.publish(&app, Instant::now());
    let mut json: serde_json::Value = serde_json::to_value(&*playlist(&shared)).unwrap();
    json.as_object_mut().unwrap().remove("locals");
    let old: CollectionView = serde_json::from_value(json).unwrap();
    assert!(old.locals.is_empty());
    assert_eq!(old.len(), 4);
    assert!(old.local(1).is_none() && old.playlist_uri(0).is_some());
  }
}

/// The Library's playlist section while the engine's playlist data is in between a move or a
/// refresh (`App::playlists_settled`): the dropped order stays until the final answer.
#[cfg(test)]
mod library_hold_tests {
  use super::*;
  use crate::core::app::{PlaylistFolderNode, PlaylistFolderNodeType};
  use crate::core::plugin_api::PlaylistInfo;
  use crate::core::test_helpers::playlist_info;
  use crate::egui_ui::edit::optimistic;
  use crate::egui_ui::link::Call;

  fn uri(n: usize) -> String {
    format!("spotify:playlist:p{n:02}")
  }

  fn leaf(n: usize) -> PlaylistFolderNode {
    PlaylistFolderNode {
      name: None,
      node_type: PlaylistFolderNodeType::Playlist,
      uri: uri(n),
      children: Vec::new(),
    }
  }

  /// 60 playlists: p00..p54 at the top level in that order, then a folder with p55 and p56... p59.
  fn tree(root: &[usize]) -> Vec<PlaylistFolderNode> {
    let mut nodes: Vec<_> = root.iter().map(|n| leaf(*n)).collect();
    nodes.push(PlaylistFolderNode {
      name: Some("Trips".into()),
      node_type: PlaylistFolderNodeType::Folder,
      uri: "spotify:folder:f1".into(),
      children: (55..60).map(leaf).collect(),
    });
    nodes
  }

  fn playlists(count: usize) -> Vec<PlaylistInfo> {
    (0..count)
      .map(|n| playlist_info(&format!("p{n:02}"), &format!("List {n}"), "me", false))
      .collect()
  }

  fn rig() -> (Publisher, Arc<Shared>, App, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let shared = Shared::new(eframe::egui::Context::default());
    let pages = Arc::new(Pages::open(
      dir.path().to_path_buf(),
      1 << 20,
      std::time::Duration::from_millis(1),
    ));
    let publisher = Publisher::new(Arc::clone(&shared), pages);
    let mut app = App::default();
    app.spotify_connected = true;
    // A settled library: 60 playlists, the top level in order, one folder.
    *app.playlists_mut() = Some(Default::default());
    *app.all_playlists_mut() = playlists(60);
    *app.playlist_folder_nodes_mut() = Some(tree(&(0..55).collect::<Vec<_>>()));
    publisher.shared.update(|_| {});
    (publisher, shared, app, dir)
  }

  fn top(shared: &Arc<Shared>) -> Vec<String> {
    shared
      .snapshot()
      .library
      .custom
      .iter()
      .map(|node| node.card.uri.clone())
      .collect()
  }

  fn now() -> Instant {
    Instant::now()
  }

  /// What the window does at a drop: the optimistic move on its snapshot, then the engine's call.
  fn drop_card(shared: &Arc<Shared>, app: &mut App, item: usize, before: usize) {
    let call = Call::MoveLibraryItem {
      item: uri(item),
      before: Some(uri(before)),
      into: None,
    };
    shared.update(|snapshot| optimistic(snapshot, &call, |_, _| None));
    app.move_library_item(uri(item), Some(uri(before)), None);
  }

  /// What the engine does with page one of a refresh over the old tree.
  fn page_one(app: &mut App, generation: u64) {
    let seen = app.library_moves_answered();
    app.playlist_refresh_generation = generation;
    app.begin_playlist_refresh(generation, seen);
    *app.all_playlists_mut() = playlists(50);
  }

  fn answer(app: &mut App, item: usize, before: usize) {
    app.note_library_move_answered(Some((uri(item), Some(uri(before)), None)));
  }

  fn full_list(app: &mut App, generation: u64, root: &[usize]) {
    *app.all_playlists_mut() = playlists(60);
    *app.playlist_folder_nodes_mut() = Some(tree(root));
    assert!(!app.finish_playlist_refresh(generation, true));
  }

  fn dropped_order() -> Vec<String> {
    // p10 dropped before p00.
    let mut root: Vec<usize> = vec![10];
    root.extend((0..55).filter(|n| *n != 10));
    let mut order: Vec<String> = root.into_iter().map(uri).collect();
    order.push("spotify:folder:f1".into());
    order
  }

  fn dropped_root() -> Vec<usize> {
    let mut root: Vec<usize> = vec![10];
    root.extend((0..55).filter(|n| *n != 10));
    root
  }

  #[test]
  fn a_dropped_card_stays_put_through_page_one_an_unrelated_publish_and_the_final_answer() {
    let (mut publisher, shared, mut app, _dir) = rig();
    publisher.publish(&app, now());
    assert_eq!(top(&shared).len(), 56, "55 playlists and the folder");

    drop_card(&shared, &mut app, 10, 0);
    assert_eq!(top(&shared), dropped_order());
    // The engine's refetch: the move answered, page one over the OLD tree.
    answer(&mut app, 10, 0);
    page_one(&mut app, 1);
    publisher.publish(&app, now());
    assert_eq!(
      top(&shared),
      dropped_order(),
      "page one does not shrink or reorder"
    );
    // Something unrelated moves the library (a saved album, a like).
    let _ = app.local_playlists_mut();
    publisher.publish(&app, now());
    assert_eq!(
      top(&shared),
      dropped_order(),
      "an unrelated publish keeps it"
    );
    // The final answer: the new tree, one more rename to see the update land.
    full_list(&mut app, 1, &dropped_root());
    app.all_playlists_mut()[20].name = "Renamed".into();
    publisher.publish(&app, now());
    assert_eq!(top(&shared), dropped_order());
    let renamed = shared
      .snapshot()
      .library
      .custom
      .iter()
      .find(|node| node.card.uri == uri(20))
      .map(|node| node.card.name.clone());
    assert_eq!(
      renamed.as_deref(),
      Some("Renamed"),
      "the settled update lands"
    );
  }

  #[test]
  fn two_quick_drops_keep_both_places_when_the_first_refetch_finishes_between_them() {
    let (mut publisher, shared, mut app, _dir) = rig();
    publisher.publish(&app, now());
    drop_card(&shared, &mut app, 10, 0);
    answer(&mut app, 10, 0);
    page_one(&mut app, 1);
    // The second drop while the first refetch runs.
    drop_card(&shared, &mut app, 20, 0);
    let both = {
      let mut root: Vec<usize> = vec![10, 20];
      root.extend((0..55).filter(|n| *n != 10 && *n != 20));
      root
    };
    let both_order = |root: &[usize]| -> Vec<String> {
      let mut order: Vec<String> = root.iter().copied().map(uri).collect();
      order.push("spotify:folder:f1".into());
      order
    };
    publisher.publish(&app, now());
    assert_eq!(top(&shared), both_order(&both));
    // The first refetch finishes with only the first move in it.
    full_list(&mut app, 1, &dropped_root());
    publisher.publish(&app, now());
    assert_eq!(
      top(&shared),
      both_order(&both),
      "the second move is not covered yet"
    );
    assert!(!app.playlists_settled());
    // The second move is answered and its own refetch finishes.
    answer(&mut app, 20, 0);
    page_one(&mut app, 2);
    publisher.publish(&app, now());
    assert_eq!(top(&shared), both_order(&both));
    full_list(&mut app, 2, &both);
    publisher.publish(&app, now());
    assert_eq!(top(&shared), both_order(&both));
    assert!(app.playlists_settled());
  }

  #[test]
  fn a_refused_move_puts_the_card_back_when_its_refetch_fails_or_finishes() {
    let (mut publisher, shared, mut app, _dir) = rig();
    publisher.publish(&app, now());
    let old: Vec<String> = top(&shared);
    drop_card(&shared, &mut app, 10, 0);
    app.note_library_move_answered(None);
    publisher.publish(&app, now());
    assert_ne!(top(&shared), old, "held until the engine's answer is in");
    // The refetch's first page failed: nothing else changes, yet the window settles.
    let seen = app.library_moves_answered();
    app.playlist_refresh_failed(seen);
    publisher.publish(&app, now());
    assert_eq!(top(&shared), old, "the card is back at its real place");
  }

  #[test]
  fn a_pagination_error_keeps_the_previous_list_and_releases_the_hold() {
    let (mut publisher, shared, mut app, _dir) = rig();
    publisher.publish(&app, now());
    let old = top(&shared);
    drop_card(&shared, &mut app, 10, 0);
    answer(&mut app, 10, 0);
    page_one(&mut app, 1);
    publisher.publish(&app, now());
    assert_ne!(top(&shared), old);
    // The pages failed: the engine restores its previous list and says so.
    *app.all_playlists_mut() = playlists(60);
    assert!(!app.finish_playlist_refresh(1, false));
    publisher.publish(&app, now());
    assert_eq!(
      top(&shared),
      old,
      "the engine's own (old) order is the truth"
    );
  }

  #[test]
  fn a_superseded_refresh_does_not_release_the_hold() {
    let (mut publisher, shared, mut app, _dir) = rig();
    publisher.publish(&app, now());
    drop_card(&shared, &mut app, 10, 0);
    answer(&mut app, 10, 0);
    page_one(&mut app, 1);
    page_one(&mut app, 2);
    // The first one ends: a newer refresh owns the state.
    assert!(!app.finish_playlist_refresh(1, true));
    publisher.publish(&app, now());
    assert_eq!(top(&shared), dropped_order());
    full_list(&mut app, 2, &dropped_root());
    publisher.publish(&app, now());
    assert_eq!(top(&shared), dropped_order());
    assert!(app.playlists_settled());
  }

  #[test]
  fn the_first_load_still_shows_page_one_early() {
    let (mut publisher, shared, mut app, _dir) = rig();
    // No settled publish yet: the engine starts with page one.
    *app.all_playlists_mut() = Vec::new();
    *app.playlist_folder_nodes_mut() = None;
    page_one(&mut app, 1);
    publisher.publish(&app, now());
    assert_eq!(
      shared.snapshot().library.custom.len(),
      50,
      "page one, early"
    );
    full_list(&mut app, 1, &(0..55).collect::<Vec<_>>());
    publisher.publish(&app, now());
    assert_eq!(top(&shared).len(), 56);
  }

  #[test]
  fn an_optimistic_edit_made_during_the_hold_stays_and_other_sections_keep_updating() {
    let (mut publisher, shared, mut app, _dir) = rig();
    publisher.publish(&app, now());
    drop_card(&shared, &mut app, 10, 0);
    answer(&mut app, 10, 0);
    page_one(&mut app, 1);
    // The user renames a playlist in the window while the engine works.
    shared.update(|snapshot| {
      let library = Arc::make_mut(&mut snapshot.library);
      library.custom[3].card.name = "Mine".into();
    });
    let _ = app.local_playlists_mut();
    publisher.publish(&app, now());
    assert_eq!(shared.snapshot().library.custom[3].card.name, "Mine");
    assert_eq!(top(&shared), dropped_order());
  }

  #[test]
  fn the_quality_row_names_this_windows_device_and_no_other_spotatui_is_left() {
    use crate::core::i18n::Language;
    for language in [Language::En, Language::ZhHans, Language::ZhHant] {
      let text = language
        .strings()
        .settings
        .behavior_soloist_audio_quality_description;
      let own = own_device_text(text, "spotagui");
      assert!(
        own.contains("spotagui") && !own.contains("spotatui"),
        "{own}"
      );
    }
  }
}

#[cfg(all(test, feature = "soloist"))]
#[path = "queue_tests.rs"]
mod queue_tests;
