//! The plain view structs the window draws from. The engine builds them from `App`
//! (see `publish.rs`); the UI only ever holds cheap `Arc` clones of them, never `App`.
//!
//! A new screen adds its view struct here, an `Arc` field on [`Snapshot`], and a
//! builder in `publish.rs`. All of them derive serde so a later step can cache them on disk.

use crate::core::plugin_api::{
  AlbumInfo, ArtistInfo, DeviceInfo, EpisodeInfo, PlaylistInfo, QueueSnapshot, ShowInfo, TrackInfo,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How far the engine has got. The window paints in every phase.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
  /// Boot has not finished (it may be waiting for the first-run login).
  #[default]
  Connecting,
  /// The engine ticks and publishes.
  Running,
  /// Another instance holds the lock; the text says which.
  Refused(String),
  /// Boot or the engine failed; the text says why.
  Failed(String),
}

/// The item that is playing (or paused), flattened to strings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NowPlaying {
  pub title: String,
  pub artists: Vec<String>,
  pub album: String,
  pub image_url: Option<String>,
  pub duration_ms: u32,
  pub uri: Option<String>,
  pub is_playing: bool,
  pub is_live: bool,
  /// The album's id, when the window's own lookup of the track has come back (the engine's
  /// playback view carries names only). Absent in pages saved by older builds.
  #[serde(default)]
  pub album_id: Option<String>,
  /// The credited artists with their ids, from the same lookup; empty until it came back.
  #[serde(default)]
  pub artist_refs: Vec<crate::core::plugin_api::ArtistRef>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PlaybackView {
  pub item: Option<NowPlaying>,
  pub volume_percent: u8,
  pub device: Option<String>,
  pub liked: bool,
  #[serde(default)]
  pub shuffle: bool,
  #[serde(default)]
  pub repeat: Repeat,
  /// Which engine plays, when this app's own device is where playback runs.
  #[serde(default)]
  pub engine: Option<PlaybackEngine>,
  /// The codec and quality of the stream that plays (`FLAC 44.1`), when the engine has measured
  /// one: only Soloist reports it. Absent in pages saved by older builds.
  #[serde(default)]
  pub quality: Option<String>,
  /// The cover of the playlist or album that plays (what the colouring takes in Playlist first
  /// mode). Absent for a context with no cover of its own (Liked Songs, an artist, a queue slot).
  #[serde(default)]
  pub context_image_url: Option<String>,
  /// What the playing context is and what it is called (`playlist`, `album`), for the line that
  /// says where the colours come from. Absent for a context with no name the engine knows.
  #[serde(default)]
  pub context_label: Option<(String, String)>,
  /// The URI of the context that plays (a playlist, an album, an artist, a show, the liked songs).
  #[serde(default)]
  pub context_uri: Option<String>,
}

/// The codec and quality shown after the artist: the engine's text, or nothing when it has none
/// (or only blank text).
pub fn quality_label(quality: Option<&str>) -> Option<&str> {
  quality.map(str::trim).filter(|text| !text.is_empty())
}

/// The player behind this app's own Connect device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlaybackEngine {
  Soloist,
  Librespot,
}

impl PlaybackEngine {
  pub fn name(self) -> &'static str {
    match self {
      PlaybackEngine::Soloist => "Soloist",
      PlaybackEngine::Librespot => "librespot",
    }
  }
}

/// The repeat mode as the transport shows it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Repeat {
  #[default]
  Off,
  Context,
  Track,
}

impl Repeat {
  /// What one press of the repeat button leads to (the engine's `CycleRepeat` order).
  pub fn next(self) -> Repeat {
    match self {
      Repeat::Off => Repeat::Context,
      Repeat::Context => Repeat::Track,
      Repeat::Track => Repeat::Off,
    }
  }
}

/// One line of the Queue or History list.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackRow {
  pub title: String,
  pub artists: String,
  pub image_url: Option<String>,
  pub uri: Option<String>,
  /// The track itself when the row is one (an episode has none): what `QueueTrack` needs.
  pub track: Option<TrackInfo>,
}

impl TrackRow {
  pub fn of_track(track: &TrackInfo) -> TrackRow {
    TrackRow {
      title: track.name.clone(),
      artists: track.artists.join(", "),
      image_url: track.image_url.clone(),
      uri: track.uri.clone(),
      track: Some(track.clone()),
    }
  }
}

/// Recently played tracks, newest first (the engine's local listen log, hydrated).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HistoryView {
  pub tracks: Vec<TrackInfo>,
}

impl HistoryView {
  pub fn len(&self) -> usize {
    self.tracks.len()
  }

  /// Row `index`, built on demand: a list of hundreds only builds what is on screen.
  pub fn row(&self, index: usize) -> Option<TrackRow> {
    self.tracks.get(index).map(TrackRow::of_track)
  }
}

/// What is saved for the playback page: the view and where the playhead was.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedPlayback<V> {
  pub view: V,
  pub position_ms: u64,
}

/// The queue: what the Spotify queue holds, and what the native cross-source queue holds.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QueueView {
  pub spotify: QueueSnapshot,
  pub native: Vec<TrackInfo>,
  /// How many of the first Spotify entries were queued by hand (provider `queue`).
  #[serde(default)]
  pub manual: usize,
  /// Spotify's queue was fetched successfully (an empty answer is then an answer, not a gap).
  #[serde(default)]
  pub loaded: bool,
  /// Spotify's entries can be started and removed one by one (`App::spotify_queue_is_editable`).
  #[serde(default)]
  pub editable: bool,
  /// For each entry of `spotify.items`, its place in the engine's own queue list (`App::queue`).
  /// The window hides the rows the own queue mirrors, so the shown place is not the engine's.
  /// Empty when nothing was hidden (a view from before this field, or the demo): the shown place.
  #[serde(default)]
  pub origin: Vec<usize>,
  /// The context that starts once the playing track and the own queue are done: uri and name
  /// (`App::pending_context_switch`).
  #[serde(default)]
  pub switch: Option<(String, String)>,
}

impl QueueView {
  /// The engine's index of Spotify entry `at` (its place in `spotify.items`).
  pub fn engine_index(&self, at: usize) -> usize {
    self.origin.get(at).copied().unwrap_or(at)
  }

  /// The place in `spotify.items` of the entry the engine knows at `index`.
  pub fn shown_place(&self, index: usize) -> Option<usize> {
    if self.origin.is_empty() {
      return (index < self.spotify.items.len()).then_some(index);
    }
    self.origin.iter().position(|&o| o == index)
  }

  /// Drops Spotify entry `at` from the list the way the engine does: later entries move up one.
  pub fn remove_spotify(&mut self, at: usize) {
    self.spotify.items.remove(at);
    if at < self.origin.len() {
      self.origin.remove(at);
      for o in &mut self.origin[at..] {
        *o = o.saturating_sub(1);
      }
    }
  }

  /// Drops Spotify entries up to and including `at` (a play now), the rest move up.
  pub fn drain_spotify_through(&mut self, at: usize) {
    let gone = self.engine_index(at) + 1;
    self.spotify.items.drain(..=at);
    if !self.origin.is_empty() {
      self.origin.drain(..=at.min(self.origin.len() - 1));
      for o in &mut self.origin {
        *o = o.saturating_sub(gone);
      }
    }
  }

  /// How many rows there are: the native queue first, then the Spotify queue.
  pub fn len(&self) -> usize {
    self.native.len() + self.spotify.items.len()
  }

  /// Where the context's own upcoming tracks start: the rows before are queued by hand (the
  /// app's own queue, then Spotify's manual entries).
  pub fn context_start(&self) -> usize {
    self.native.len() + self.manual.min(self.spotify.items.len())
  }

  /// The track expected to play next: the app's own queue first, else Spotify's upcoming.
  pub fn expected_next(&self) -> Option<TrackInfo> {
    self.row(0).and_then(|row| row.track)
  }

  /// Row `index`, built on demand (a queue of hundreds only builds what is on screen).
  pub fn row(&self, index: usize) -> Option<TrackRow> {
    if let Some(track) = self.native.get(index) {
      return Some(TrackRow::of_track(track));
    }
    let item = self.spotify.items.get(index - self.native.len())?;
    item.track.as_ref().map(TrackRow::of_track).or_else(|| {
      item.episode.as_ref().map(|episode| TrackRow {
        title: episode.name.clone(),
        artists: episode.show_name.clone(),
        image_url: None,
        uri: episode.uri.clone(),
        track: None,
      })
    })
  }

  /// The titles of the rows.
  #[cfg(test)]
  pub fn titles(&self) -> Vec<String> {
    (0..self.len())
      .filter_map(|index| self.row(index))
      .map(|row| row.title)
      .collect()
  }
}

/// What a card on Home or in the Library stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CardKind {
  Playlist,
  Album,
  Artist,
  Podcast,
  /// A playlist folder of the Spotify rootlist; opens inside the Library page.
  Folder,
}

/// One cover card: a playlist, an album, an artist, a show or a folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Card {
  pub kind: CardKind,
  /// The Spotify URI (the folder's own URI for a folder).
  pub uri: String,
  pub name: String,
  /// The line under the name: the track count, the artist, "Artist", "Podcast".
  pub sub: String,
  pub image_url: Option<String>,
  pub pinned: bool,
}

impl Card {
  /// The last part of the URI: the base62 id the engine's album, artist and show pages take.
  pub fn id(&self) -> &str {
    self.uri.rsplit(':').next().unwrap_or(&self.uri)
  }
}

/// A named row of cards (Spotify's "Your Daily Mixes").
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Shelf {
  pub title: String,
  pub cards: Vec<Card>,
}

/// Home: what the engine can fill. Saved to disk and shown stale at the next start.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HomeView {
  /// The user's playlists (pinned first) and saved albums: where to jump back in.
  pub jump_back: Vec<Card>,
  /// Spotify's Made For You shelves.
  pub made_for_you: Vec<Shelf>,
  /// Albums of the recently played tracks (the engine's local listen log).
  pub recent: Vec<Card>,
}

impl HomeView {
  pub fn is_empty(&self) -> bool {
    self.jump_back.is_empty() && self.made_for_you.is_empty() && self.recent.is_empty()
  }
}

/// A playlist, or a folder holding more of them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Node {
  pub card: Card,
  /// The folder's content; empty for a playlist.
  pub children: Vec<Node>,
}

/// The Library: five sections. Saved to disk and shown stale at the next start.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LibraryView {
  /// Playlists and folders as the Spotify rootlist has them, pinned ones first.
  pub playlists: Vec<Node>,
  /// The same tree in the rootlist's own order: no pinned playlist lifted out of its place, no
  /// sidebar sort. "Custom order" draws from it, so a drag names real neighbours. Empty in a page
  /// cache written before it existed (`tree` then falls back to `playlists`).
  #[serde(default)]
  pub custom: Vec<Node>,
  /// The playlists the rootlist does not list (they sit at the end of the root): the engine
  /// cannot move them or move anything before them.
  #[serde(default)]
  pub unlisted: Vec<String>,
  pub albums: Vec<Card>,
  /// More albums, artists or podcasts exist than are loaded.
  pub albums_more: bool,
  pub artists: Vec<Card>,
  pub artists_more: bool,
  pub podcasts: Vec<Card>,
  pub podcasts_more: bool,
  /// How many liked songs there are (the page itself is the collection page's).
  pub liked_total: u32,
  /// The URIs of the playlists the user may add tracks to (their own and collaborative ones).
  #[serde(default)]
  pub editable: Vec<String>,
  /// The URIs of the playlists the user created (a collaborative one is editable but not owned):
  /// only those may be renamed, described and deleted; the others are removed from the library.
  #[serde(default)]
  pub owned: Vec<String>,
  /// When each playlist was last played from this app (seconds): what the "Recently
  /// played" sort reads. Playlists never touched are absent.
  #[serde(default)]
  pub played: std::collections::HashMap<String, u64>,
}

/// Each playlist once: a root-level entry whose playlist also has a row in a folder is the
/// pinned copy and is dropped; any other repeat of a uri keeps its first place.
fn unique_paths<'a>(paths: Vec<(&'a Card, Vec<&'a str>)>) -> Vec<(&'a Card, Vec<&'a str>)> {
  let in_folder: std::collections::HashSet<&str> = paths
    .iter()
    .filter(|(_, path)| !path.is_empty())
    .map(|(card, _)| card.uri.as_str())
    .collect();
  let mut seen = std::collections::HashSet::new();
  paths
    .into_iter()
    .filter(|(card, path)| !(path.is_empty() && in_folder.contains(card.uri.as_str())))
    .filter(|(card, _)| seen.insert(card.uri.as_str()))
    .collect()
}

impl LibraryView {
  /// The tree a sort draws from: the rootlist's own order for Custom, else the sorted one.
  pub fn tree(&self, custom: bool) -> &[Node] {
    if custom && !self.custom.is_empty() {
      &self.custom
    } else {
      &self.playlists
    }
  }

  /// Whether the Custom tree is there (not the case for a page cache of an older build).
  pub fn has_custom(&self) -> bool {
    !self.custom.is_empty() || self.playlists.is_empty()
  }

  /// Every playlist card with the names of the folders it sits in, outermost first.
  pub fn playlist_paths(&self) -> Vec<(&Card, Vec<&str>)> {
    fn walk<'a>(
      nodes: &'a [Node],
      path: &mut Vec<&'a str>,
      out: &mut Vec<(&'a Card, Vec<&'a str>)>,
    ) {
      for node in nodes {
        if node.card.kind == CardKind::Folder {
          path.push(&node.card.name);
          walk(&node.children, path, out);
          path.pop();
        } else {
          out.push((&node.card, path.clone()));
        }
      }
    }
    let mut out = Vec::new();
    walk(&self.playlists, &mut Vec::new(), &mut out);
    out
  }

  /// [`Self::playlist_paths`] with each playlist once, for a picker. The tree holds a pinned
  /// playlist twice when it sits in a folder: the pinned copy at the top of the root and the
  /// folder's own row. The pinned copy goes; the row at its normal place stays.
  pub fn playlist_paths_unique(&self) -> Vec<(&Card, Vec<&str>)> {
    unique_paths(self.playlist_paths())
  }

  /// Every playlist card, folders flattened (the Home shelf and the open-page lookup).
  pub fn playlist_cards(&self) -> Vec<&Card> {
    Self::playlist_cards_of(&self.playlists)
  }

  /// [`Self::playlist_cards`] of the tree `tree` (see [`Self::tree`]).
  pub fn playlist_cards_of(tree: &[Node]) -> Vec<&Card> {
    fn walk<'a>(nodes: &'a [Node], out: &mut Vec<&'a Card>) {
      for node in nodes {
        if node.card.kind == CardKind::Folder {
          walk(&node.children, out);
        } else {
          out.push(&node.card);
        }
      }
    }
    let mut out = Vec::new();
    walk(tree, &mut out);
    out
  }
}

/// What kind of collection a page shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Kind {
  #[default]
  Playlist,
  Album,
  Artist,
  Liked,
  Podcast,
}

/// One collection page's content: the header facts and the rows, built from the engine's state
/// by `collections.rs` and saved as a page snapshot. `key` is the page's identity (a playlist's
/// URI, the id of an album, an artist or a show, `liked`): the window shows a view only on the
/// page whose key it carries, so one page's header never sits over another page's rows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CollectionView {
  pub kind: Kind,
  pub key: String,
  /// The page's own name; empty when the engine does not know it (the card that opened the page does).
  pub title: String,
  pub image_url: Option<String>,
  /// The owner of a playlist ("you" for the user's own), the artists of an album, the publisher of a show.
  pub owner: String,
  /// The year an album came out.
  pub year: String,
  /// The rows of a playlist, an album, an artist's top tracks or the liked songs.
  pub tracks: Vec<TrackInfo>,
  /// The rows of a show.
  pub episodes: Vec<EpisodeInfo>,
  /// Each track's position in its Spotify playlist, for removing it; only a playlist has them.
  pub positions: Option<Vec<usize>>,
  /// How many rows the list has in all (the engine may have loaded only the first pages).
  pub total: u32,
  pub has_more: bool,
  /// Tracks may be removed from this playlist.
  pub editable: bool,
  /// The album or show is in the library, the artist is followed.
  pub saved: bool,
  /// An artist's albums.
  pub albums: Vec<Card>,
  /// Each album's `album_type` (`album`, `single`, `compilation`), parallel to `albums`; empty
  /// in a snapshot saved before the artist page had shelves.
  #[serde(default)]
  pub album_kinds: Vec<String>,
  /// The artists related to an artist.
  pub related: Vec<Card>,
  /// The ids of the rows that were liked when the view was built: a snapshot read back at the
  /// next start shows its hearts before the engine says which songs are liked.
  #[serde(default)]
  pub liked: Vec<String>,
  /// What the playlist says about itself, as plain text. Only Spotify's own playlists (the Made
  /// For You shelves) arrive with one: the engine's library list has no description field.
  #[serde(default)]
  pub description: String,
  /// The rows are the search page's Songs hits, not a page of the engine: they carry the search
  /// menu and no page of their own (`kind` is `Liked` only so the table plays them as listed).
  #[serde(default)]
  pub from_search: bool,
  /// An artist's biography as plain paragraphs (Spotify's markup already cleaned); empty for none.
  #[serde(default)]
  pub about: String,
  /// An artist's active years as one line ("Active 1994 to 2009"); empty for none.
  #[serde(default)]
  pub active: String,
}

/// One row of a collection as the table draws it.
pub struct Line<'a> {
  pub title: &'a str,
  /// The artists of a track, the release date of an episode.
  pub sub: String,
  /// The album of a track, the description of an episode.
  pub album: &'a str,
  pub duration_ms: u64,
  pub image_url: Option<&'a str>,
  pub uri: Option<&'a str>,
  /// The Spotify id the liked marks are keyed by.
  pub id: Option<&'a str>,
}

impl CollectionView {
  pub fn len(&self) -> usize {
    if self.kind == Kind::Podcast {
      self.episodes.len()
    } else {
      self.tracks.len()
    }
  }

  pub fn line(&self, index: usize) -> Option<Line<'_>> {
    if self.kind == Kind::Podcast {
      let episode = self.episodes.get(index)?;
      return Some(Line {
        title: &episode.name,
        sub: episode.release_date.clone(),
        album: &episode.description,
        duration_ms: episode.duration_ms,
        image_url: episode.image_url.as_deref().or(self.image_url.as_deref()),
        uri: episode.uri.as_deref(),
        id: None,
      });
    }
    let track = self.tracks.get(index)?;
    Some(Line {
      title: &track.name,
      sub: track.artists.join(", "),
      album: &track.album,
      duration_ms: track.duration_ms,
      // Only an album's tracks share the page's picture; on a playlist or an artist page it is
      // the mosaic or the artist's photo, which is not the track's cover.
      image_url: track.image_url.as_deref().or(if self.kind == Kind::Album {
        self.image_url.as_deref()
      } else {
        None
      }),
      uri: track.uri.as_deref(),
      id: track.id.as_deref(),
    })
  }

  /// The Spotify context the whole page plays as (a playlist, an album, an artist, a show).
  pub fn context_uri(&self) -> Option<String> {
    match self.kind {
      Kind::Playlist => Some(self.key.clone()),
      Kind::Album => Some(format!("spotify:album:{}", self.key)),
      Kind::Artist => Some(format!("spotify:artist:{}", self.key)),
      Kind::Podcast => Some(format!("spotify:show:{}", self.key)),
      Kind::Liked => None,
    }
  }
}

/// The engine's current content for each kind of page: one slot per kind, because the engine
/// holds one playlist, one album, one artist and one show at a time.
#[derive(Debug, Clone, Default)]
pub struct Collections {
  pub playlist: Option<Arc<CollectionView>>,
  pub album: Option<Arc<CollectionView>>,
  pub artist: Option<Arc<CollectionView>>,
  pub podcast: Option<Arc<CollectionView>>,
  pub liked: Option<Arc<CollectionView>>,
}

impl Collections {
  pub fn slot(&self, kind: Kind) -> Option<&Arc<CollectionView>> {
    match kind {
      Kind::Playlist => self.playlist.as_ref(),
      Kind::Album => self.album.as_ref(),
      Kind::Artist => self.artist.as_ref(),
      Kind::Podcast => self.podcast.as_ref(),
      Kind::Liked => self.liked.as_ref(),
    }
  }

  pub fn slot_mut(&mut self, kind: Kind) -> &mut Option<Arc<CollectionView>> {
    match kind {
      Kind::Playlist => &mut self.playlist,
      Kind::Album => &mut self.album,
      Kind::Artist => &mut self.artist,
      Kind::Podcast => &mut self.podcast,
      Kind::Liked => &mut self.liked,
    }
  }
}

/// A page snapshot read from disk for a page being opened. `stale` says the engine has yet to
/// confirm it (always, except in the offline development window, where no engine will).
#[derive(Debug, Clone)]
pub struct Cached {
  pub view: Arc<CollectionView>,
  pub stale: bool,
}

/// How many restored page snapshots the window keeps in memory.
pub const CACHED_PAGES: usize = 6;

impl Cached {
  /// `list` with `view` first (and any older copy of the same page gone), at most [`CACHED_PAGES`].
  pub fn push(list: &[Cached], view: CollectionView, stale: bool) -> Vec<Cached> {
    let mut next = vec![Cached {
      view: Arc::new(view),
      stale,
    }];
    let (kind, key) = (next[0].view.kind, next[0].view.key.clone());
    next.extend(
      list
        .iter()
        .filter(|cached| !(cached.view.kind == kind && cached.view.key == key))
        .cloned(),
    );
    next.truncate(CACHED_PAGES);
    next
  }
}

/// The engine's last search: Spotify's hits for the query the omnibox sent. `query` is the text
/// the hits answer, so a window that has typed on since never shows them under the new text.
/// Nothing saved: a search is only worth keeping while it is on screen.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SearchView {
  pub query: Option<String>,
  pub tracks: Vec<TrackInfo>,
  pub artists: Vec<ArtistInfo>,
  pub albums: Vec<AlbumInfo>,
  pub playlists: Vec<PlaylistInfo>,
  pub shows: Vec<ShowInfo>,
}

/// One kind's hits on the search page, as far as they are loaded.
#[derive(Debug, Clone, PartialEq)]
pub struct HitList<T> {
  pub items: Vec<T>,
  /// How many hits Spotify counts in all.
  pub total: u32,
  /// A page is on its way.
  pub loading: bool,
  /// The last page did not arrive.
  pub failed: bool,
  /// More may be asked for.
  pub more: bool,
}

impl<T> Default for HitList<T> {
  fn default() -> Self {
    HitList {
      items: Vec::new(),
      total: 0,
      loading: false,
      failed: false,
      more: false,
    }
  }
}

/// The search page's lists: the engine's deep search (`App::search_page`), one list per kind, for
/// the query the page asked for. Nothing saved, like [`SearchView`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SearchPageView {
  pub query: Option<String>,
  pub tracks: HitList<TrackInfo>,
  pub artists: HitList<ArtistInfo>,
  pub albums: HitList<AlbumInfo>,
  pub playlists: HitList<PlaylistInfo>,
  pub shows: HitList<ShowInfo>,
}

/// The engine's quiet status line and the live API error.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StatusView {
  /// The engine's message, unless it is a loading one (those are `loading`).
  pub message: Option<String>,
  /// The engine says it is loading something ("Loading <playlist>…"): the strip's sync pill
  /// says so instead of a line on the page.
  #[serde(default)]
  pub loading: bool,
  pub is_error: bool,
  pub api_error: String,
  /// The engine offers Soloist after librespot failed several tracks in a row.
  #[serde(default)]
  pub soloist_offer: bool,
  /// The device name to pick in Spotify while Soloist waits to be paired.
  #[serde(default)]
  pub soloist_pairing: Option<String>,
}

/// Where the listening party stands (the engine's `PartyStatus`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PartyPhase {
  #[default]
  Disconnected,
  Connecting,
  Hosting,
  Joined,
}

/// The listening party: the engine's status and session, and what the page needs to say.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PartyView {
  pub phase: PartyPhase,
  /// Empty until the relay answers.
  pub code: String,
  /// A guest's host; empty until the relay says.
  pub host_name: String,
  /// The guests the host sees (or the ones a guest saw join after it), not counting you.
  pub guests: Vec<String>,
  /// Everyone may control playback; the host sets it.
  pub shared_control: bool,
  /// A party needs a Spotify session to start or join.
  pub available: bool,
  /// The engine's failure to start or join, while it is live.
  pub error: Option<String>,
}

impl PartyView {
  pub fn in_party(&self) -> bool {
    matches!(self.phase, PartyPhase::Hosting | PartyPhase::Joined)
  }

  /// No party and none being made: hosting and joining are on offer.
  pub fn is_idle(&self) -> bool {
    self.phase == PartyPhase::Disconnected
  }

  pub fn is_host(&self) -> bool {
    self.phase == PartyPhase::Hosting
  }

  /// The people in the room, you included: a host and its guests, or a guest, its host and the
  /// guests it saw join.
  pub fn members(&self) -> usize {
    self.guests.len() + if self.is_host() { 1 } else { 2 }
  }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ConnectionView {
  pub spotify_connected: bool,
  pub user: Option<String>,
}

/// One settings row as the window shows it, built from the engine's schema by
/// `publish::settings_view`. It never carries a secret: a password row says only whether one is set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingRow {
  /// The schema id, such as `behavior.soloist_audio_quality`; what `SetSetting` addresses.
  pub id: String,
  pub name: String,
  pub description: String,
  pub value: RowValue,
  /// The row's one button (download, get a key) and whether its work runs.
  pub button: Option<RowButton>,
  /// The schema's requirement is met (a session, for the Soloist rows); a control is off when not.
  pub enabled: bool,
  /// Why the row is off, in the engine's words.
  pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RowButton {
  pub label: String,
  pub busy: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RowValue {
  Bool(bool),
  Number(i64),
  Text(String),
  /// One of a fixed list: `value` is the raw option the engine takes back.
  Choice {
    value: String,
    options: Vec<ChoiceOption>,
  },
  /// A password. The window never learns it, only whether one is set.
  Secret {
    set: bool,
  },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChoiceOption {
  /// What `SetSetting` sends back.
  pub value: String,
  pub label: String,
}

/// How far the Soloist child has got.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Pairing {
  /// No supervisor and no link: the engine is librespot, or Soloist is not set up.
  #[default]
  Off,
  /// Started, not logged in and not asking to be paired yet.
  Starting,
  /// Soloist asks to be picked in Spotify.
  Waiting,
  /// Soloist is logged in.
  Paired,
}

/// The engine's texts for the Soloist setup, in its language (the web GUI's offer and pairing
/// dialogs read the same strings).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SoloistTexts {
  pub title: String,
  pub body: String,
  pub steps: Vec<String>,
  pub pair_title: String,
  pub pair_steps: Vec<String>,
  pub waiting: String,
  pub paired: String,
  pub key_env: String,
}

/// The rows of the settings the panels show, and what the Soloist setup needs besides the rows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SettingsView {
  pub rows: Vec<SettingRow>,
  /// The engine has the Soloist rows (a Soloist build exists for this system).
  pub has_soloist: bool,
  /// The file at Soloist Path exists.
  pub installed: bool,
  /// `SPOTATUI_SOLOIST_API_KEY` is set (it wins over the saved key). A flag, never the value.
  pub key_from_env: bool,
  pub pairing: Pairing,
  /// The name to pick in Spotify.
  pub device_name: String,
  pub texts: SoloistTexts,
}

impl SettingsView {
  pub fn row(&self, id: &str) -> Option<&SettingRow> {
    self.rows.iter().find(|row| row.id == id)
  }
}

/// The engine's settings the Preferences page shows besides the Soloist setup: the librespot
/// audio cache, the global song counter and Discord. A row is absent when the engine has no
/// such setting in this build.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PrefsView {
  pub audio_cache: Option<SettingRow>,
  pub normalize_volume: Option<SettingRow>,
  pub song_count: Option<SettingRow>,
  pub discord: Option<SettingRow>,
}

/// What boot says while it waits for the user: its transcript and an open yes/no question.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OnboardingView {
  pub transcript: String,
  pub pending: Option<Question>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Question {
  /// Pairs the answer with this question.
  pub seq: u64,
  pub title: String,
  pub body: String,
  pub question: String,
  /// Labels of the answering buttons (yes, no) when the plain Yes and No do not say it.
  pub labels: Option<(String, String)>,
}

/// Where the engine's lyrics fetch stands (the engine's `LyricsStatus`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LyricsState {
  #[default]
  NotStarted,
  Loading,
  Found,
  NotFound,
}

/// One line of lyrics and when it starts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LyricLine {
  pub at_ms: u64,
  pub text: String,
}

/// One word of a line with its own timing (Spotify's word-synced lyrics). `text` keeps its
/// trailing space; the times are track milliseconds, like a line's `at_ms`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LyricWord {
  pub start_ms: u64,
  /// Absent for the last word of a line when the source gives no end.
  pub end_ms: Option<u64>,
  pub text: String,
}

/// The engine's lyrics, tied to the track they were fetched for so the lines of the previous
/// track never show under the new one.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LyricsView {
  /// The track (title and joined artists, the engine's own latch) the lines belong to; none
  /// for nothing or an episode.
  pub track: Option<(String, String)>,
  pub state: LyricsState,
  /// The lines carry the song's own timestamps; false for plain text, whose stamps the engine
  /// made up.
  pub synced: bool,
  pub lines: Vec<LyricLine>,
  /// The words of each line, parallel to `lines`; a line (or the whole track) without word
  /// timing has an empty list, and then the line sweeps as a whole.
  #[serde(default)]
  pub words: Vec<Vec<LyricWord>>,
}

/// The playback position at the moment the engine read it. It is not part of the
/// display revisions, so the engine sends it on every tick and the UI interpolates.
#[derive(Debug, Clone, Copy)]
pub struct Position {
  pub ms: u64,
  pub read_at: Instant,
}

impl Position {
  pub fn new(ms: u64, read_at: Instant) -> Self {
    Position { ms, read_at }
  }

  /// Where the playhead is at `now`: it advances while playing and never passes the end.
  pub fn at(&self, now: Instant, playing: bool, duration_ms: u32) -> u64 {
    let advanced = if playing {
      now.saturating_duration_since(self.read_at).as_millis() as u64
    } else {
      0
    };
    let end = u64::from(duration_ms);
    let ms = self.ms.saturating_add(advanced);
    if end > 0 {
      ms.min(end)
    } else {
      ms
    }
  }

  /// Whether `next` is not where this one was heading: a seek or a track change,
  /// which no revision announces and the UI must repaint for even when paused.
  pub fn jumped_to(&self, next: &Position, playing: bool) -> bool {
    let expected = self.at(next.read_at, playing, 0);
    next.ms.abs_diff(expected) > JUMP_MS
  }
}

/// A position further than this from the extrapolated one counts as a jump.
const JUMP_MS: u64 = 1500;

/// Which views still show what the last session saved, because the engine has not published a
/// fresh one yet. A page's flag clears when its view is replaced.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stale {
  pub playback: bool,
  pub queue: bool,
  pub history: bool,
  pub home: bool,
  pub library: bool,
}

impl Stale {
  pub fn any(&self) -> bool {
    self.playback || self.queue || self.history || self.home || self.library
  }
}

/// How far a Smart DJ analysis run has got (the engine's `FeaturesProgress`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AnalysisProgress {
  pub requested: usize,
  pub done: usize,
  pub missing: usize,
  pub failed: usize,
  pub running: bool,
}

/// What the engine knows per track beyond the page rows: the details the Info dialog asked for,
/// the sound-analysis progress and the added-on dates of the open playlist.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InfoView {
  /// The details of the tracks the window asked for (a few, newest last).
  pub details: Vec<crate::core::track_details::TrackDetails>,
  pub analysis: AnalysisProgress,
  /// The playlist the dates below belong to (its uri).
  pub added_for: Option<String>,
  /// RFC 3339 added-at by the raw position in that playlist.
  pub added: std::collections::HashMap<usize, String>,
}

impl InfoView {
  pub fn details_of(&self, uri: &str) -> Option<&crate::core::track_details::TrackDetails> {
    self.details.iter().find(|held| held.uri == uri)
  }
}

/// Everything the window draws, cloned cheaply at the start of a frame.
#[derive(Clone)]
pub struct Snapshot {
  pub phase: Arc<Phase>,
  pub playback: Arc<PlaybackView>,
  pub queue: Arc<QueueView>,
  pub history: Arc<HistoryView>,
  pub home: Arc<HomeView>,
  pub library: Arc<LibraryView>,
  /// The engine's current playlist, album, artist, show and liked songs.
  pub collections: Arc<Collections>,
  /// Page snapshots read from disk for pages that were opened (most recent first).
  pub cached: Arc<Vec<Cached>>,
  /// The ids of the tracks that are in the liked songs, among the ones the engine shows.
  pub liked: Arc<HashSet<String>>,
  /// The last search's hits.
  pub search: Arc<SearchView>,
  /// The search page's lists (the deep search).
  pub search_page: Arc<SearchPageView>,
  pub devices: Arc<Vec<DeviceInfo>>,
  pub lyrics: Arc<LyricsView>,
  pub party: Arc<PartyView>,
  pub status: Arc<StatusView>,
  pub settings: Arc<SettingsView>,
  pub prefs: Arc<PrefsView>,
  pub connection: Arc<ConnectionView>,
  pub onboarding: Arc<OnboardingView>,
  pub info: Arc<InfoView>,
  /// Smart DJ: the button and the Queue tab's label.
  pub smart_dj: Arc<super::smartdj::DjView>,
  pub position: Position,
  pub stale: Stale,
  /// When the playing item last changed (see [`item_key`]), stamped by `Shared::update`. The
  /// window compares it with the time of its first frame after the change, to tell a change it
  /// watched from one that happened while it was hidden (`link::Change`).
  pub item_changed: Instant,
}

/// What makes a different playing item for the track-change animations: the track and its cover.
pub fn item_key(playback: &PlaybackView) -> Option<(&str, Option<&str>, Option<&str>)> {
  playback.item.as_ref().map(|item| {
    (
      item.title.as_str(),
      item.uri.as_deref(),
      item.image_url.as_deref(),
    )
  })
}

impl Default for Snapshot {
  fn default() -> Self {
    Snapshot {
      phase: Arc::default(),
      playback: Arc::default(),
      queue: Arc::default(),
      history: Arc::default(),
      home: Arc::default(),
      library: Arc::default(),
      collections: Arc::default(),
      cached: Arc::default(),
      liked: Arc::default(),
      search: Arc::default(),
      search_page: Arc::default(),
      devices: Arc::default(),
      lyrics: Arc::default(),
      party: Arc::default(),
      status: Arc::default(),
      settings: Arc::default(),
      prefs: Arc::default(),
      connection: Arc::default(),
      onboarding: Arc::default(),
      info: Arc::default(),
      smart_dj: Arc::default(),
      position: Position::new(0, Instant::now()),
      stale: Stale::default(),
      item_changed: Instant::now(),
    }
  }
}

impl Snapshot {
  /// Whether the window must keep repainting on its own (the playhead moves).
  pub fn is_playing(&self) -> bool {
    self
      .playback
      .item
      .as_ref()
      .is_some_and(|item| item.is_playing)
  }

  /// The playhead now.
  pub fn position_now(&self, now: Instant) -> u64 {
    match &self.playback.item {
      Some(item) => self.position.at(now, item.is_playing, item.duration_ms),
      None => 0,
    }
  }
}

/// How often a playing window repaints to move the playhead.
pub const PLAYHEAD_REPAINT: Duration = Duration::from_millis(500);

#[cfg(test)]
mod tests {
  use super::*;

  fn playlist_card(uri: &str) -> Card {
    Card {
      kind: CardKind::Playlist,
      uri: uri.into(),
      name: uri.into(),
      sub: String::new(),
      image_url: None,
      pinned: false,
    }
  }

  #[test]
  fn a_pinned_playlist_in_a_folder_is_listed_once_at_its_folder_place() {
    let (a, b, c) = (playlist_card("a"), playlist_card("b"), playlist_card("c"));
    let paths = vec![
      (&b, vec![]),
      (&a, vec![]),
      (&b, vec!["Folder"]),
      (&c, vec!["Folder"]),
    ];
    let unique = unique_paths(paths);
    let order: Vec<(&str, usize)> = unique
      .iter()
      .map(|(card, path)| (card.uri.as_str(), path.len()))
      .collect();
    assert_eq!(order, [("a", 0), ("b", 1), ("c", 1)]);
  }

  #[test]
  fn a_pinned_root_playlist_stays_and_a_plain_repeat_keeps_its_first_place() {
    let (a, b) = (playlist_card("a"), playlist_card("b"));
    let unique = unique_paths(vec![(&a, vec![]), (&b, vec![]), (&a, vec![])]);
    let order: Vec<&str> = unique.iter().map(|(card, _)| card.uri.as_str()).collect();
    assert_eq!(order, ["a", "b"]);
  }

  fn at(ms: u64, base: Instant) -> Position {
    Position::new(ms, base)
  }

  #[test]
  fn a_playing_position_advances_with_the_clock_and_stops_at_the_end() {
    let base = Instant::now();
    let position = at(10_000, base);
    let later = base + Duration::from_secs(5);
    assert_eq!(position.at(later, true, 200_000), 15_000);
    assert_eq!(position.at(later, true, 12_000), 12_000);
  }

  #[test]
  fn a_paused_position_stays_where_it_was_read() {
    let base = Instant::now();
    let position = at(10_000, base);
    assert_eq!(
      position.at(base + Duration::from_secs(30), false, 200_000),
      10_000
    );
  }

  #[test]
  fn a_position_without_a_known_duration_is_not_clamped() {
    let base = Instant::now();
    assert_eq!(
      at(1_000, base).at(base + Duration::from_secs(1), true, 0),
      2_000
    );
  }

  #[test]
  fn a_seek_is_a_jump_and_ordinary_progress_is_not() {
    let base = Instant::now();
    let before = at(10_000, base);
    let next_tick = at(10_250, base + Duration::from_millis(250));
    assert!(!before.jumped_to(&next_tick, true));
    let seeked = at(90_000, base + Duration::from_millis(250));
    assert!(before.jumped_to(&seeked, true));
    // Paused, the playhead should not have moved at all.
    let paused_move = at(13_000, base + Duration::from_millis(250));
    assert!(before.jumped_to(&paused_move, false));
  }

  #[test]
  fn a_cached_playback_page_from_an_older_build_loads_without_the_quality_field() {
    let old = r#"{"view":{"item":null,"volume_percent":40,"device":"Phone","liked":false},"position_ms":5}"#;
    let saved: SavedPlayback<PlaybackView> = serde_json::from_str(old).unwrap();
    assert_eq!(saved.view.quality, None);
    assert_eq!(saved.view.engine, None);
    let with = PlaybackView {
      quality: Some("FLAC 44.1".into()),
      ..PlaybackView::default()
    };
    let round: PlaybackView = serde_json::from_str(&serde_json::to_string(&with).unwrap()).unwrap();
    assert_eq!(round.quality.as_deref(), Some("FLAC 44.1"));
  }

  #[test]
  fn the_quality_label_is_the_engines_text_trimmed_and_absent_when_blank() {
    assert_eq!(quality_label(Some("FLAC 44.1")), Some("FLAC 44.1"));
    assert_eq!(quality_label(Some("  Vorbis 320 ")), Some("Vorbis 320"));
    assert_eq!(quality_label(Some("   ")), None);
    assert_eq!(quality_label(None), None);
  }

  #[test]
  fn a_row_without_a_cover_of_its_own_falls_back_to_the_page_picture_only_on_album_and_show_pages()
  {
    let page = "https://example.org/page.jpg";
    let track = crate::egui_ui::demo::track("Song", "Artist", 1);
    let episode = EpisodeInfo {
      id: None,
      uri: None,
      name: "Episode".into(),
      duration_ms: 0,
      show_name: String::new(),
      description: String::new(),
      release_date: String::new(),
      is_playable: true,
      resume_point: None,
      image_url: None,
    };
    let of = |kind| CollectionView {
      kind,
      image_url: Some(page.into()),
      tracks: vec![track.clone()],
      episodes: vec![episode.clone()],
      ..CollectionView::default()
    };
    let cover = |kind| of(kind).line(0).unwrap().image_url.map(str::to_owned);
    assert_eq!(cover(Kind::Album).as_deref(), Some(page));
    assert_eq!(cover(Kind::Podcast).as_deref(), Some(page));
    for kind in [Kind::Playlist, Kind::Artist, Kind::Liked] {
      assert_eq!(cover(kind), None, "{kind:?}");
    }
    // A cover of its own always wins.
    let mut own = of(Kind::Playlist);
    own.tracks[0].image_url = Some("https://example.org/own.jpg".into());
    assert_eq!(
      own.line(0).unwrap().image_url,
      Some("https://example.org/own.jpg")
    );
  }

  #[test]
  fn the_queue_lists_native_titles_before_spotify_ones() {
    use crate::core::plugin_api::QueueItemSnapshot;
    let track = |name: &str| TrackInfo {
      generated_name: None,
      uri: None,
      name: name.into(),
      artists: Vec::new(),
      album: String::new(),
      duration_ms: 0,
      id: None,
      album_id: None,
      artist_refs: Vec::new(),
      is_playable: true,
      is_local: false,
      track_number: 0,
      explicit: false,
      image_url: None,
      release_date: None,
    };
    let view = QueueView {
      spotify: QueueSnapshot {
        currently_playing: None,
        items: vec![QueueItemSnapshot {
          kind: "track".into(),
          track: Some(track("from spotify")),
          episode: None,
        }],
      },
      native: vec![track("native")],
      ..Default::default()
    };
    assert_eq!(view.titles(), vec!["native", "from spotify"]);
  }
}
