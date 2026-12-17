//! The search and command box (the mock's `.omni`) and its dropdown. Typing shows what the
//! library already holds at once (matched here, from the published views, with no network) and,
//! after a short pause, what Spotify finds: the query goes to the engine as `Action::Search` and
//! the answer comes back as the published [`SearchView`], which carries the query it answers so a
//! slow answer for an older query is never shown under a newer one. A leading `>` lists the
//! commands instead.

use super::strip::Go;
use super::Pick;
use crate::core::action::Action;
use crate::core::plugin_api::TrackInfo;
use crate::egui_ui::cache::{Covers, Size};
use crate::egui_ui::keys::Cmd;
use crate::egui_ui::link::{Call, Command};
use crate::egui_ui::menu;
use crate::egui_ui::model::{Card, SearchView, Snapshot};
use crate::egui_ui::nav::{Page, Target};
use crate::egui_ui::settings::Colouring;
use crate::egui_ui::spotify_link::{self, Link, LinkKind};
use crate::egui_ui::style::{self, mix, Palette};
use crate::egui_ui::widgets::{self, Icon};
use eframe::egui::epaint::Shadow;
use eframe::egui::text::{CCursor, CCursorRange};
use eframe::egui::text_edit::TextEditState;
use eframe::egui::{
  self, pos2, vec2, Align, Area, Color32, Context, CornerRadius, Frame, Id, Key, Layout, Margin,
  Modifiers, Order, Rect, Response, RichText, ScrollArea, Sense, Stroke, Ui, UiBuilder,
};
use std::sync::Arc;

const HEIGHT: f32 = 40.0;
/// The mock's `.omni input` pause before Spotify is asked (`q0`, 320 ms).
pub const DELAY: f64 = 0.32;
/// The dropdown is wider than the box by this much (`right:-60px`).
const PANEL_EXTRA: f32 = 60.0;
const PANEL_GAP: f32 = 6.0;
const PANEL_MAX: f32 = 520.0;
const ROW: f32 = 46.0;
const THUMB: f32 = 34.0;
const FOOTER: f32 = 34.0;
const FADE: f32 = 0.12;
/// How many hits of each group the dropdown lists.
const TRACKS: usize = 4;
const OTHERS: usize = 2;
/// Spotify's answer lists fewer tracks than the library does (the mock's `slice(0,remote?3:4)`).
const REMOTE_TRACKS: usize = 3;
/// How long Spotify has to answer before the dropdown says there is nothing more.
pub const ANSWER_WAIT: f64 = 8.0;

/// What the box remembers between frames.
#[derive(Default)]
pub struct State {
  text: String,
  open: bool,
  selected: usize,
  /// The box takes the focus, and selects its text, when it is drawn next.
  want_focus: bool,
  /// When the text last changed (egui's clock).
  typed_at: f64,
  /// The query last sent to the engine.
  sent: Option<String>,
  /// Where the dropdown was drawn last frame.
  panel: Option<Rect>,
  /// The arrow keys moved the selection: bring it into view once.
  scroll: bool,
  /// When the query last sent went out (egui's clock): an answer that has not come after
  /// [`ANSWER_WAIT`] is taken for none.
  sent_at: f64,
  /// The dropdown's lines, held while neither the text nor the data they come from changes.
  built: Option<(BuiltKey, Arc<Built>)>,
  /// The field had the focus when the last frame ended (egui drops it at the start of a frame
  /// that brings an Escape, before this code reads it).
  focused: bool,
}

impl State {
  /// `/` and `Ctrl+K`.
  pub fn focus(&mut self) {
    self.want_focus = true;
  }

  /// The box will take the focus when it is drawn next.
  #[cfg(test)]
  pub fn wants_focus(&self) -> bool {
    self.want_focus
  }

  /// The box is going off screen (the small layout has none): no dropdown, no pending focus.
  pub fn close(&mut self) {
    self.open = false;
    self.want_focus = false;
    self.focused = false;
  }

  /// The dropdown is up (Escape closes it before it goes anywhere else).
  pub fn is_open(&self) -> bool {
    self.open
  }
}

/// How an item is chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
  /// Enter or a click: a track, album, playlist, artist or show plays.
  Enter,
  /// Shift+Enter, Shift+click or a middle click: a track joins the queue.
  Queue,
  /// Alt+Enter: a track plays right after the current one (in front of the own queue).
  PlayNext,
  /// Tab: the page of a track's album, or of the collection itself.
  Open,
  /// Ctrl+Enter: the full results of the query, whatever row is selected.
  All,
}

#[derive(Debug, Clone, PartialEq)]
pub enum What {
  Track(TrackInfo),
  Page(Page),
  Cmd(Cmd),
  /// The pasted Spotify link the box holds.
  Link(Link),
  /// "Show all results for ...": the search page of this query.
  All(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
  None,
  Tracks,
  Albums,
  Artists,
  Playlists,
  Podcasts,
}

impl Group {
  fn label(self) -> &'static str {
    match self {
      Group::None => "",
      Group::Tracks => "Tracks",
      Group::Albums => "Albums",
      Group::Artists => "Artists",
      Group::Playlists => "Playlists",
      Group::Podcasts => "Podcasts",
    }
  }
}

/// One line of the dropdown.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
  pub group: Group,
  pub title: String,
  pub sub: String,
  pub image: Option<String>,
  pub round: bool,
  pub icon: Option<Icon>,
  pub what: What,
}

impl Item {
  fn track(track: &TrackInfo) -> Option<Item> {
    track.uri.as_ref()?;
    Some(Item {
      group: Group::Tracks,
      title: track.name.clone(),
      sub: [track.artists.join(", "), track.album.clone()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · "),
      image: track.image_url.clone(),
      round: false,
      icon: None,
      what: What::Track(track.clone()),
    })
  }

  fn page(group: Group, page: Page, title: &str, sub: String, image: Option<&String>) -> Item {
    Item {
      group,
      title: title.to_owned(),
      sub,
      image: image.cloned(),
      round: group == Group::Artists,
      icon: None,
      what: What::Page(page),
    }
  }

  fn card(card: &Card, group: Group) -> Option<Item> {
    let page = Pick::page(card)?;
    Some(Item::page(
      group,
      page,
      &card.name,
      card.sub.clone(),
      card.image_url.as_ref(),
    ))
  }

  /// What the selected row says on its right.
  fn hint(&self) -> &'static str {
    match self.what {
      What::Track(_) => "Enter play",
      What::Page(_) => "Enter play · Tab open",
      What::Cmd(_) => "Enter run",
      What::Link(_) | What::All(_) => "Enter open",
    }
  }

  /// Two hits that are the same thing (a playlist that is in the library and in Spotify's answer).
  fn same_as(&self, other: &Item) -> bool {
    match (&self.what, &other.what) {
      (What::Track(a), What::Track(b)) => a.uri == b.uri,
      (What::Page(a), What::Page(b)) => a == b,
      _ => false,
    }
  }
}

/// The words of a query: every one must be a substring of a hit, in any case.
fn words(query: &str) -> Vec<String> {
  query.split_whitespace().map(str::to_lowercase).collect()
}

fn matches(texts: &[&str], words: &[String]) -> bool {
  words.is_empty() || {
    let haystack = texts.join(" ").to_lowercase();
    words.iter().all(|word| haystack.contains(word))
  }
}

/// The text to ask Spotify for: nothing for an empty box, a command or a Spotify link.
pub fn query_of(text: &str) -> Option<&str> {
  let query = text.trim();
  (!query.is_empty() && !query.starts_with('>') && spotify_link::parse(query).is_none())
    .then_some(query)
}

/// The one row a pasted link shows: "Open album" and the link's URI.
fn link_item(link: Link) -> Item {
  Item {
    group: Group::None,
    title: format!("Open {}", link.kind.word()),
    sub: link.uri(),
    image: None,
    round: false,
    icon: Some(Icon::Forward),
    what: What::Link(link),
  }
}

/// The last row of a search: the search page of `query`.
fn all_item(query: &str) -> Item {
  Item {
    group: Group::None,
    title: format!("Show all results for “{query}”"),
    sub: "Songs, artists, albums, playlists and podcasts".to_owned(),
    image: None,
    round: false,
    icon: Some(Icon::Search),
    what: What::All(query.to_owned()),
  }
}

/// What the library holds that matches, with no network: the cards of Library, the tracks of the
/// pages and lists the engine has loaded. Tracks, albums, artists, playlists, podcasts, in the mock's order.
pub fn local(view: &Snapshot, query: &str) -> Vec<Item> {
  let words = words(query);
  let cards = |cards: &[Card], group: Group| -> Vec<Item> {
    cards
      .iter()
      .filter(|card| matches(&[&card.name, &card.sub], &words))
      .filter_map(|card| Item::card(card, group))
      .take(OTHERS)
      .collect()
  };
  let mut tracks: Vec<Item> = Vec::new();
  let slots = &view.collections;
  let loaded = [&slots.liked, &slots.playlist, &slots.album, &slots.artist]
    .into_iter()
    .flatten()
    .map(|view| view.tracks.as_slice());
  let cached = view.cached.iter().map(|page| page.view.tracks.as_slice());
  let lists = std::iter::once(view.history.tracks.as_slice())
    .chain(loaded)
    .chain(cached);
  'lists: for list in lists {
    for track in list {
      if matches(
        &[&track.name, &track.artists.join(" "), &track.album],
        &words,
      ) {
        if let Some(item) = Item::track(track) {
          if !tracks.iter().any(|held| held.same_as(&item)) {
            tracks.push(item);
            if tracks.len() == TRACKS {
              break 'lists;
            }
          }
        }
      }
    }
  }
  let library = &view.library;
  let playlists: Vec<Card> = library.playlist_cards().into_iter().cloned().collect();
  let mut items = tracks;
  items.extend(cards(&library.albums, Group::Albums));
  items.extend(cards(&library.artists, Group::Artists));
  items.extend(cards(&playlists, Group::Playlists));
  items.extend(cards(&library.podcasts, Group::Podcasts));
  items
}

/// Spotify's answer, as lines. Only an answer to exactly this `query` counts.
pub fn remote(search: &SearchView, query: &str) -> Option<Vec<Item>> {
  if search.query.as_deref() != Some(query) {
    return None;
  }
  let ids = |id: &Option<String>, uri: &Option<String>| -> Option<String> {
    uri
      .as_deref()
      .and_then(|uri| uri.rsplit(':').next())
      .map(str::to_owned)
      .or_else(|| id.clone())
  };
  let target = |id: String, title: &str, sub: &str, image: &Option<String>| Target {
    id,
    title: title.to_owned(),
    sub: sub.to_owned(),
    image_url: image.clone(),
  };
  let mut items: Vec<Item> = search
    .tracks
    .iter()
    .filter_map(Item::track)
    .take(REMOTE_TRACKS)
    .collect();
  for album in search.albums.iter().take(OTHERS) {
    let Some(id) = ids(&album.id, &album.uri) else {
      continue;
    };
    let year = album
      .release_date
      .as_deref()
      .map(|date| date.chars().take(4).collect::<String>())
      .filter(|year| !year.is_empty());
    let by = album
      .artists
      .iter()
      .map(|artist| artist.name.as_str())
      .collect::<Vec<_>>()
      .join(", ");
    let sub = [Some(by).filter(|by| !by.is_empty()), year]
      .into_iter()
      .flatten()
      .collect::<Vec<_>>()
      .join(" · ");
    let page = Page::Album(target(id, &album.name, &sub, &album.image_url));
    items.push(Item::page(
      Group::Albums,
      page,
      &album.name,
      sub,
      album.image_url.as_ref(),
    ));
  }
  for artist in search.artists.iter().take(OTHERS) {
    let Some(id) = ids(&artist.id, &artist.uri) else {
      continue;
    };
    let page = Page::Artist(target(id, &artist.name, "Artist", &artist.image_url));
    items.push(Item::page(
      Group::Artists,
      page,
      &artist.name,
      "Artist".to_owned(),
      artist.image_url.as_ref(),
    ));
  }
  for playlist in search.playlists.iter().take(OTHERS) {
    let uri = if playlist.uri.is_empty() {
      match &playlist.id {
        Some(id) => format!("spotify:playlist:{id}"),
        None => continue,
      }
    } else {
      playlist.uri.clone()
    };
    let sub = format!("Playlist · {}", playlist.owner);
    let page = Page::Playlist(target(uri, &playlist.name, &sub, &playlist.image_url));
    items.push(Item::page(
      Group::Playlists,
      page,
      &playlist.name,
      sub,
      playlist.image_url.as_ref(),
    ));
  }
  for show in search.shows.iter().take(OTHERS) {
    let Some(id) = ids(&show.id, &show.uri) else {
      continue;
    };
    let page = Page::Podcast(target(id, &show.name, &show.publisher, &show.image_url));
    items.push(Item::page(
      Group::Podcasts,
      page,
      &show.name,
      show.publisher.clone(),
      show.image_url.as_ref(),
    ));
  }
  Some(items)
}

/// The commands of the `>` mode: the mock's list, limited to what exists today. Mini mode and
/// preferences have no target yet and are left out.
pub const COMMANDS: &[(&str, &str, Icon, Cmd)] = &[
  (
    "Play / pause",
    "Pause or resume the track",
    Icon::Play,
    Cmd::PlayPause,
  ),
  (
    "Next track",
    "Skip to the next track",
    Icon::Next,
    Cmd::Next,
  ),
  (
    "Previous track",
    "Back to the start or the track before",
    Icon::Previous,
    Cmd::Previous,
  ),
  (
    "Toggle shuffle",
    "Play in random order",
    Icon::Shuffle,
    Cmd::Shuffle,
  ),
  (
    "Cycle repeat",
    "Off, repeat the list, repeat the track",
    Icon::Repeat,
    Cmd::Repeat,
  ),
  ("Volume up", "A step louder", Icon::Speaker, Cmd::VolumeUp),
  (
    "Volume down",
    "A step quieter",
    Icon::Speaker,
    Cmd::VolumeDown,
  ),
  (
    "Like current track",
    "Add or remove it in Liked Songs",
    Icon::Heart,
    Cmd::Like,
  ),
  (
    "Clear queue",
    "Remove everything in Up next",
    Icon::Close,
    Cmd::ClearQueue,
  ),
  (
    "Go to Home",
    "Made for you and recent",
    Icon::Prompt,
    Cmd::Home,
  ),
  (
    "Go to Library",
    "Playlists, albums, artists and podcasts",
    Icon::Folder,
    Cmd::Library,
  ),
  (
    "Go to Liked Songs",
    "Every song you saved",
    Icon::Heart,
    Cmd::LikedSongs,
  ),
  (
    "Go to Lyrics",
    "Synced lyrics for this track",
    Icon::Lyrics,
    Cmd::Lyrics,
  ),
  (
    "Go to Visualizer",
    "Bars or Glow",
    Icon::Visualizer,
    Cmd::Visualizer,
  ),
  (
    "Switch visualizer style",
    "Bars / Glow",
    Icon::Visualizer,
    Cmd::VizStyle,
  ),
  (
    "Cycle glow style",
    "Smooth / Reactive / Static",
    Icon::Visualizer,
    Cmd::GlowStyle,
  ),
  (
    "Fullscreen view",
    "Fullscreen glow, clock and lyrics",
    Icon::Expand,
    Cmd::Fullscreen,
  ),
  (
    "Go to Party",
    "Host or join a listening party",
    Icon::Users,
    Cmd::Party,
  ),
  (
    "Host a party",
    "Start a listening party",
    Icon::Users,
    Cmd::HostParty,
  ),
  (
    "Join a party",
    "Enter the code from the host",
    Icon::Users,
    Cmd::JoinParty,
  ),
  (
    "Leave the party",
    "Leave or end the listening party",
    Icon::Users,
    Cmd::LeaveParty,
  ),
  ("Go back", "The page before", Icon::Back, Cmd::GoBack),
  (
    "Go forward",
    "The page after",
    Icon::Forward,
    Cmd::GoForward,
  ),
  (
    "Colour: Playlist + Track",
    "Pages take their playlist’s colours, the player keeps the track’s.",
    Icon::Gear,
    Cmd::Colour(Colouring::PlaylistAndTrack),
  ),
  (
    "Colour: Playlist first",
    "The opened playlist colours the whole window, else the playing playlist, else the track.",
    Icon::Gear,
    Cmd::Colour(Colouring::PlaylistFirst),
  ),
  (
    "Colour: Track",
    "The playing track colours the whole window.",
    Icon::Gear,
    Cmd::Colour(Colouring::Track),
  ),
  (
    "Colour: Off",
    "Neutral dark, no cover colours.",
    Icon::Gear,
    Cmd::Colour(Colouring::Off),
  ),
  (
    "Open preferences",
    "Playback, cache, appearance",
    Icon::Gear,
    Cmd::Preferences,
  ),
  (
    "Show keyboard shortcuts",
    "The cheat sheet",
    Icon::Help,
    Cmd::Cheat,
  ),
];

/// The commands whose name has every word of `filter`. Hosting or joining is offered outside a
/// party and leaving only inside one.
pub fn commands(view: &Snapshot, filter: &str) -> Vec<Item> {
  let words = words(filter);
  let idle = view.party.is_idle();
  COMMANDS
    .iter()
    .filter(|(.., cmd)| match cmd {
      Cmd::HostParty | Cmd::JoinParty => idle,
      // While it connects, leaving is the way to cancel.
      Cmd::LeaveParty => !idle,
      _ => true,
    })
    .filter(|(title, ..)| matches(&[title], &words))
    .map(|(title, sub, icon, cmd)| Item {
      group: Group::None,
      title: (*title).to_owned(),
      sub: (*sub).to_owned(),
      image: None,
      round: false,
      icon: Some(*icon),
      what: What::Cmd(*cmd),
    })
    .collect()
}

/// Whether Spotify's answer is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Remote {
  /// Nothing typed that Spotify could be asked.
  Nothing,
  /// The answer to this query has not come.
  Waiting,
  /// Asked, and nothing came back in time.
  Silent,
  Done,
}

#[derive(Debug, PartialEq)]
pub enum Mode {
  Commands,
  /// The box holds a Spotify link: one row, no search.
  Link,
  Search(Remote),
}

/// The dropdown's content: the lines (the first `local` of them from the library, the rest from
/// Spotify) and what the box is showing.
#[derive(Debug, PartialEq)]
pub struct Built {
  pub items: Vec<Item>,
  pub local: usize,
  pub mode: Mode,
  /// The last item is the "Show all results" row (a search with something typed).
  pub has_all: bool,
}

/// What a built dropdown depends on: the text, whether the answer is overdue, and which data the
/// lines were taken from (the snapshot's `Arc`s, by address: a new publish is a new address).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltKey {
  text: String,
  silent: bool,
  data: [usize; 6],
}

impl BuiltKey {
  fn of(view: &Snapshot, text: &str, silent: bool) -> BuiltKey {
    BuiltKey {
      text: text.to_owned(),
      silent,
      data: [
        Arc::as_ptr(&view.library) as usize,
        Arc::as_ptr(&view.history) as usize,
        Arc::as_ptr(&view.collections) as usize,
        Arc::as_ptr(&view.cached) as usize,
        Arc::as_ptr(&view.search) as usize,
        Arc::as_ptr(&view.party) as usize,
      ],
    }
  }
}

/// The lines for `text`, from the last frame when nothing they depend on has changed.
fn built_for(state: &mut State, view: &Snapshot, silent: bool) -> Arc<Built> {
  let key = BuiltKey::of(view, &state.text, silent);
  if let Some((held, built)) = &state.built {
    if *held == key {
      return Arc::clone(built);
    }
  }
  let built = Arc::new(build_with(view, &state.text, silent));
  state.built = Some((key, Arc::clone(&built)));
  built
}

#[cfg(test)]
pub fn build(view: &Snapshot, text: &str) -> Built {
  build_with(view, text, false)
}

/// `silent`: the query was sent long ago and no answer has come.
pub fn build_with(view: &Snapshot, text: &str, silent: bool) -> Built {
  if let Some(filter) = text.trim_start().strip_prefix('>') {
    return Built {
      items: commands(view, filter),
      local: 0,
      mode: Mode::Commands,
      has_all: false,
    };
  }
  if let Some(link) = spotify_link::parse(text) {
    return Built {
      items: vec![link_item(link)],
      local: 0,
      mode: Mode::Link,
      has_all: false,
    };
  }
  let query = query_of(text);
  let mut items = local(view, query.unwrap_or(""));
  let local_len = items.len();
  let (remote_items, state) = match query {
    None => (None, Remote::Nothing),
    Some(query) => match remote(&view.search, query) {
      Some(found) => (Some(found), Remote::Done),
      None if silent => (None, Remote::Silent),
      None => (None, Remote::Waiting),
    },
  };
  for item in remote_items.into_iter().flatten() {
    if !items[..local_len].iter().any(|held| held.same_as(&item)) {
      items.push(item);
    }
  }
  let has_all = query.is_some();
  if let Some(query) = query {
    items.push(all_item(query));
  }
  Built {
    items,
    local: local_len,
    mode: Mode::Search(state),
    has_all,
  }
}

/// What a pasted link opens: a playlist, album, artist or show opens its page; a track its album's
/// page once the engine has named the album (`Go::Track`); an episode plays, because no page of
/// its own (and no lookup of its show) exists in the window.
pub fn link_go(link: &Link) -> Go {
  let page = |make: fn(Target) -> Page, id: String| {
    Go::Open(make(Target {
      id,
      title: String::new(),
      sub: String::new(),
      image_url: None,
    }))
  };
  match link.kind {
    LinkKind::Playlist => page(Page::Playlist, link.uri()),
    LinkKind::Album => page(Page::Album, link.id.clone()),
    LinkKind::Artist => page(Page::Artist, link.id.clone()),
    LinkKind::Show => page(Page::Podcast, link.id.clone()),
    LinkKind::Track => Go::Track(link.uri()),
    LinkKind::Episode => Go::Command(Command::act(Action::PlayUris {
      uris: vec![link.uri()],
      offset: None,
    })),
  }
}

/// What a chosen item asks for.
pub fn activate(item: &Item, how: How) -> Vec<Go> {
  match (&item.what, how) {
    (What::Cmd(cmd), _) => vec![Go::Run(*cmd)],
    (What::Link(_) | What::All(_), How::Queue | How::PlayNext) => Vec::new(),
    (What::Link(link), _) => vec![link_go(link)],
    (What::All(query), _) => vec![Go::Open(Page::Search(query.clone()))],
    // The mock queues a collection's first three tracks; the list is not at hand here, so
    // Shift+Enter on a collection does nothing.
    (What::Page(_), How::Queue | How::PlayNext) => Vec::new(),
    (What::Page(page), How::Open | How::All) => vec![Go::Open(page.clone())],
    (What::Page(page), How::Enter) => match context_uri(page) {
      Some(uri) => vec![Go::Command(Command::act(Action::PlayContext {
        uri,
        offset: None,
      }))],
      None => vec![Go::Open(page.clone())],
    },
    (What::Track(track), How::Queue) => {
      vec![Go::Command(Command::act(Action::QueueTrack(track.clone())))]
    }
    (What::Track(track), How::PlayNext) => {
      vec![Go::Command(Command::Call(Call::QueueNext(vec![
        track.clone()
      ])))]
    }
    (What::Track(track), How::Open | How::All) => match album_page(track) {
      Some(page) => vec![Go::Open(page)],
      None => play(track).into_iter().collect(),
    },
    (What::Track(track), How::Enter) => play(track).into_iter().collect(),
  }
}

/// The Spotify URI a collection plays from. Playlist pages carry the URI, the others the id.
fn context_uri(page: &Page) -> Option<String> {
  match page {
    Page::Playlist(target) => Some(target.id.clone()),
    Page::Album(target) => Some(format!("spotify:album:{}", target.id)),
    Page::Artist(target) => Some(format!("spotify:artist:{}", target.id)),
    Page::Podcast(target) => Some(format!("spotify:show:{}", target.id)),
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

fn album_page(track: &TrackInfo) -> Option<Page> {
  let id = track.album_id.clone()?;
  Some(Page::Album(Target {
    id,
    title: track.album.clone(),
    sub: track.artists.join(", "),
    image_url: track.image_url.clone(),
  }))
}

/// A Spotify track plays as the first of its album, so the album goes on after it (the mock does
/// the same); anything else plays alone.
fn play(track: &TrackInfo) -> Option<Go> {
  let uri = track.uri.clone()?;
  let action = match (&track.album_id, uri.starts_with("spotify:track:")) {
    (Some(album), true) => Action::PlayTrackInContext {
      context: format!("spotify:album:{album}"),
      track: uri,
    },
    _ => Action::PlayUris {
      uris: vec![uri],
      offset: None,
    },
  };
  Some(Go::Command(Command::act(action)))
}

/// What the pause since the last keystroke says about asking Spotify.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Debounce {
  Idle,
  /// Look again in this many seconds.
  Wait(f64),
  Send,
}

/// `query` is what the box holds, `sent` what the engine was last asked, `answered` the query the
/// published results belong to, `quiet` the seconds since the last keystroke.
pub fn debounce(
  query: Option<&str>,
  sent: Option<&str>,
  answered: Option<&str>,
  quiet: f64,
) -> Debounce {
  let Some(query) = query else {
    return Debounce::Idle;
  };
  if sent == Some(query) || answered == Some(query) {
    Debounce::Idle
  } else if quiet >= DELAY {
    Debounce::Send
  } else {
    Debounce::Wait(DELAY - quiet)
  }
}

/// The keys the box takes while it has the focus, before its text field can read them.
#[derive(Debug, Default, PartialEq)]
struct Intent {
  delta: i32,
  choose: Option<How>,
  escape: bool,
}
// Ctrl+Enter is `How::All`: it is read before Shift+Enter and Enter, which a Ctrl press would
// otherwise also match.

fn take_keys(ctx: &Context) -> Intent {
  ctx.input_mut(|input| {
    let mut intent = Intent::default();
    if input.consume_key(Modifiers::NONE, Key::ArrowDown) {
      intent.delta += 1;
    }
    if input.consume_key(Modifiers::NONE, Key::ArrowUp) {
      intent.delta -= 1;
    }
    // Ctrl first, then Shift: a plain pattern also matches a key with a modifier held.
    if input.consume_key(Modifiers::COMMAND, Key::Enter) {
      intent.choose = Some(How::All);
    } else if input.consume_key(Modifiers::ALT, Key::Enter) {
      intent.choose = Some(How::PlayNext);
    } else if input.consume_key(Modifiers::SHIFT, Key::Enter) {
      intent.choose = Some(How::Queue);
    } else if input.consume_key(Modifiers::NONE, Key::Enter) {
      intent.choose = Some(How::Enter);
    }
    if input.consume_key(Modifiers::SHIFT, Key::Tab) {
      // Shift+Tab goes nowhere: the box keeps the focus.
    } else if input.consume_key(Modifiers::NONE, Key::Tab) {
      intent.choose = Some(How::Open);
    }
    intent.escape = input.consume_key(Modifiers::NONE, Key::Escape);
    intent
  })
}

/// The selection after the arrow keys: it stops at both ends.
fn moved(selected: usize, delta: i32, count: usize) -> usize {
  let last = count.saturating_sub(1) as i64;
  (selected as i64 + i64::from(delta)).clamp(0, last) as usize
}

/// Draws the box `width` wide, and the dropdown under it while it is open; what is chosen goes
/// into `out`.
pub fn show(
  ui: &mut Ui,
  palette: &Palette,
  state: &mut State,
  view: &Snapshot,
  covers: &Covers,
  width: f32,
  out: &mut Vec<Go>,
) {
  let ctx = ui.ctx().clone();
  let now = ctx.input(|input| input.time);
  let id = Id::unique("omni-edit");
  let intent = if state.focused || ctx.memory(|memory| memory.has_focus(id)) {
    take_keys(&ctx)
  } else {
    Intent::default()
  };
  if intent.escape {
    state.text.clear();
    ctx.memory_mut(|memory| memory.surrender_focus(id));
  }
  let (edit, anchor) = field(ui, palette, state, id, width);
  if edit.changed() {
    state.selected = 0;
    state.typed_at = now;
  }
  if edit.gained_focus() {
    state.open = true;
    state.selected = 0;
  }
  // A press on the dropdown must not take the focus from the box, as the mock's mousedown
  // handler does not let the input blur.
  let holding = ctx.input(|input| {
    (input.pointer.any_down() || input.pointer.any_released())
      && input
        .pointer
        .interact_pos()
        .is_some_and(|at| state.panel.is_some_and(|panel| panel.contains(at)))
  });
  if holding && state.open {
    edit.request_focus();
  }
  // The memory is asked, not `edit.has_focus()`: in egui 0.37 that is `input.focused &&
  // memory.has_focus(id)`, false whenever the window has no OS keyboard focus (the normal state
  // in a headless compositor), while the memory still holds the box.
  let has_focus = ctx.memory(|memory| memory.has_focus(id)) || edit.gained_focus();
  // A row's menu being open keeps the dropdown: clicking in the menu takes the box's focus.
  let menu_open = state.open && egui::Popup::is_any_open(&ctx);
  state.open = !intent.escape && (has_focus || holding || menu_open);
  state.focused = has_focus || holding;
  if !state.open {
    state.panel = None;
    return;
  }
  let silent = query_of(&state.text).is_some_and(|query| {
    state.sent.as_deref() == Some(query)
      && view.search.query.as_deref() != Some(query)
      && now - state.sent_at >= ANSWER_WAIT
  });
  let built = built_for(state, view, silent);
  state.selected = moved(state.selected, intent.delta, built.items.len());
  state.scroll |= intent.delta != 0;
  let mut chosen = intent.choose.map(|how| (state.selected, how));
  let pointer_moved = ctx.input(|input| input.pointer.delta() != egui::Vec2::ZERO);
  let outcome = dropdown(
    &ctx,
    palette,
    covers,
    state,
    &built,
    anchor,
    pointer_moved,
    view,
  );
  let mut menu_closes = false;
  for chosen in outcome.menus {
    out.extend(chosen.commands.into_iter().map(Go::Command));
    if let Some(page) = chosen.open.as_ref().and_then(Pick::page) {
      out.push(Go::Open(page));
      menu_closes = true;
    }
  }
  state.scroll = false;
  state.panel = Some(outcome.rect);
  if let Some(hovered) = outcome.hovered {
    state.selected = hovered;
  }
  chosen = chosen.or(outcome.clicked);
  if menu_closes {
    state.text.clear();
    state.open = false;
    state.panel = None;
    ctx.memory_mut(|memory| memory.surrender_focus(id));
    egui::Popup::close_all(&ctx);
  }
  if let Some((index, how)) = chosen {
    // Ctrl+Enter opens the search page of what is typed, whichever row is selected; with nothing
    // to search (a command, a link) it is Enter.
    let all = (how == How::All)
      .then(|| query_of(&state.text).map(|query| Go::Open(Page::Search(query.to_owned()))))
      .flatten();
    if let Some(item) = built.items.get(index) {
      match all {
        Some(go) => out.push(go),
        None => out.extend(activate(item, how)),
      }
      if !matches!(how, How::Queue | How::PlayNext) {
        state.text.clear();
        state.open = false;
        state.panel = None;
        ctx.memory_mut(|memory| memory.surrender_focus(id));
      }
    }
  }
  if state.open {
    let query = query_of(&state.text).map(str::to_owned);
    match debounce(
      query.as_deref(),
      state.sent.as_deref(),
      view.search.query.as_deref(),
      now - state.typed_at,
    ) {
      Debounce::Send => {
        state.sent = query.clone();
        state.sent_at = now;
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(ANSWER_WAIT + 0.05));
        out.extend(query.map(|query| Go::Command(Command::act(Action::Search(query)))));
      }
      Debounce::Wait(seconds) => {
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(seconds + 0.005))
      }
      Debounce::Idle => {}
    }
  }
}

/// The pill: the search glyph, the text field and the `/` chip. Returns the field's response and
/// the pill's rectangle.
fn field(
  ui: &mut Ui,
  palette: &Palette,
  state: &mut State,
  id: Id,
  width: f32,
) -> (Response, Rect) {
  let focused = ui.memory(|memory| memory.has_focus(id));
  // `.omni:focus-within{background:#ffffff1a;border-color:var(--hl)}`, over .12 s.
  let t = ui
    .ctx()
    .animate_bool_with_time(id.with("focus"), focused, FADE);
  let frame = Frame::new()
    .fill(mix(palette.raised, palette.raised_hover, t))
    .stroke(Stroke::new(
      1.0,
      mix(palette.hairline, palette.highlight, t),
    ))
    .corner_radius(CornerRadius::same(99))
    .inner_margin(Margin::symmetric(12, 0));
  let chip = widgets::kbd_size(ui, palette, "/");
  let inner = ui
    .allocate_ui_with_layout(
      vec2(width, HEIGHT),
      Layout::left_to_right(Align::Center),
      |ui| {
        frame.show(ui, |ui| {
          ui.set_height(HEIGHT - 2.0);
          ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let (rect, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
            Icon::Search.paint(ui.painter(), rect, palette.text_2);
            let room = ui.available_width() - 10.0 - chip.x;
            let edit = ui.add(
              egui::TextEdit::singleline(&mut state.text)
                .id(id)
                .hint_text(
                  RichText::new("Search or type a command")
                    .font(style::regular(14.0))
                    .color(palette.text_2),
                )
                .font(style::regular(14.0))
                .text_color(palette.text)
                .frame(egui::Frame::NONE)
                .margin(Margin::ZERO)
                .lock_focus(true)
                .desired_width(room.max(20.0)),
            );
            widgets::kbd(ui, palette, "/");
            edit
          })
          .inner
        })
      },
    )
    .inner;
  let edit = inner.inner;
  if std::mem::take(&mut state.want_focus) {
    edit.request_focus();
    let ctx = ui.ctx();
    if let Some(mut text_state) = TextEditState::load(ctx, id) {
      let end = state.text.chars().count();
      text_state
        .cursor
        .set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(end))));
      text_state.store(ctx, id);
    }
  }
  (edit, inner.response.rect)
}

struct Outcome {
  rect: Rect,
  hovered: Option<usize>,
  clicked: Option<(usize, How)>,
  /// What a track row's menu chose this frame.
  menus: Vec<menu::Outcome>,
}

/// The popup under the box: the library's hits, Spotify's, or the commands, and a hint line.
#[allow(clippy::too_many_arguments)]
fn dropdown(
  ctx: &Context,
  palette: &Palette,
  covers: &Covers,
  state: &State,
  built: &Built,
  anchor: Rect,
  pointer_moved: bool,
  view: &Snapshot,
) -> Outcome {
  let screen = ctx.content_rect();
  let width = (anchor.width() + PANEL_EXTRA)
    .min(screen.right() - anchor.left() - 8.0)
    .max(anchor.width().min(screen.width() - 16.0));
  let max_height = (screen.height() * 0.7).min(PANEL_MAX);
  let frame = Frame::new()
    .fill(palette.popup)
    .stroke(Stroke::new(1.0, palette.hairline))
    .corner_radius(12.0)
    .shadow(Shadow {
      offset: [0, 30],
      blur: 70,
      spread: 0,
      color: Color32::from_black_alpha(0xdd),
    });
  let mut outcome = Outcome {
    rect: Rect::NOTHING,
    hovered: None,
    clicked: None,
    menus: Vec::new(),
  };
  let area = Area::new(Id::unique("omni-panel"))
    .order(Order::Foreground)
    .fixed_pos(anchor.left_bottom() + vec2(0.0, PANEL_GAP))
    .constrain(true)
    .show(ctx, |ui| {
      frame.show(ui, |ui| {
        ui.set_width(width - 2.0);
        ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
        // The handle floats inside the rounded corner, in a quiet white.
        let scroll = &mut ui.spacing_mut().scroll;
        scroll.bar_outer_margin = 3.0;
        scroll.foreground_color = false;
        let widgets = &mut ui.visuals_mut().widgets;
        widgets.inactive.bg_fill = Color32::from_white_alpha(34);
        widgets.hovered.bg_fill = Color32::from_white_alpha(70);
        widgets.active.bg_fill = Color32::from_white_alpha(90);
        ScrollArea::vertical()
          .max_height(max_height - FOOTER - 2.0)
          .auto_shrink([false, true])
          .show(ui, |ui| {
            rows(
              ui,
              palette,
              covers,
              state,
              built,
              pointer_moved,
              view,
              &mut outcome,
            );
          });
        footer(ui, palette, &built.mode);
      });
    });
  outcome.rect = area.response.rect;
  outcome
}

fn section<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
  Frame::new()
    .inner_margin(Margin {
      left: 8,
      right: 8,
      top: 8,
      bottom: 4,
    })
    .show(ui, add)
    .inner
}

/// `.sech`: the section's title, and the small pill after it.
fn heading(ui: &mut Ui, palette: &Palette, title: &str, tag: Option<&str>) {
  ui.add_space(6.0);
  ui.horizontal(|ui| {
    ui.spacing_mut().item_spacing.x = 8.0;
    ui.add_space(8.0);
    ui.label(
      RichText::new(title)
        .font(style::semibold(12.6))
        .color(palette.text),
    );
    if let Some(tag) = tag {
      let galley = ui
        .painter()
        .layout_no_wrap(tag.to_owned(), style::medium(10.5), palette.text_2);
      let (rect, _) = ui.allocate_exact_size(galley.size() + vec2(14.0, 2.0), Sense::hover());
      ui.painter()
        .rect_filled(rect, CornerRadius::same(99), palette.raised_hover);
      ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, palette.text_2);
    }
  });
  ui.add_space(6.0);
}

/// `.grp`: a quiet label over a group of lines.
fn group_label(ui: &mut Ui, palette: &Palette, text: &str) {
  ui.add_space(6.0);
  ui.horizontal(|ui| {
    ui.add_space(8.0);
    ui.label(
      RichText::new(text)
        .font(style::regular(11.2))
        .color(palette.text_2),
    );
  });
  ui.add_space(2.0);
}

fn message(ui: &mut Ui, palette: &Palette, text: &str, pad: f32) {
  ui.add_space(pad);
  ui.vertical_centered(|ui| {
    ui.label(
      RichText::new(text)
        .font(style::regular(14.0))
        .color(palette.text_2),
    );
  });
  ui.add_space(pad);
}

/// `.shim`: a placeholder line while Spotify has not answered.
fn shimmer(ui: &mut Ui, palette: &Palette, fraction: f32) {
  ui.add_space(4.0);
  let room = ui.available_width() - 16.0;
  let (rect, _) = ui.allocate_exact_size(vec2(room * fraction + 16.0, THUMB), Sense::hover());
  ui.painter().rect_filled(
    Rect::from_min_max(rect.min + vec2(8.0, 0.0), rect.max - vec2(8.0, 0.0)),
    CornerRadius::same(8),
    palette.raised,
  );
  ui.add_space(4.0);
}

#[allow(clippy::too_many_arguments)]
fn rows(
  ui: &mut Ui,
  palette: &Palette,
  covers: &Covers,
  state: &State,
  built: &Built,
  pointer_moved: bool,
  view: &Snapshot,
  outcome: &mut Outcome,
) {
  let mut list = |ui: &mut Ui, range: std::ops::Range<usize>| {
    let mut group = Group::None;
    for index in range {
      let item = &built.items[index];
      if item.group != group && item.group != Group::None {
        group = item.group;
        group_label(ui, palette, group.label());
      }
      let selected = index == state.selected;
      let response = result_row(ui, palette, covers, item, selected, index);
      if selected && state.scroll {
        ui.scroll_to_rect(response.rect, None);
      }
      if pointer_moved && response.hovered() {
        outcome.hovered = Some(index);
      }
      if let What::Track(track) = &item.what {
        let env = menu::Env {
          palette,
          library: &view.library,
        };
        let liked = track
          .id
          .as_deref()
          .is_some_and(|id| view.liked.contains(id));
        let place = menu::Place::Search;
        outcome.menus.extend(menu::show(&response, false, &env, || {
          (menu::Subject::of_track(track, liked), place)
        }));
      }
      let queue = matches!(item.what, What::Track(_))
        && (response.middle_clicked() || (response.clicked() && ui.input(|i| i.modifiers.shift)));
      if queue {
        outcome.clicked = Some((index, How::Queue));
      } else if response.clicked() {
        outcome.clicked = Some((index, How::Enter));
      }
    }
  };
  match built.mode {
    Mode::Commands => section(ui, |ui| {
      heading(ui, palette, "Commands", None);
      if built.items.is_empty() {
        message(ui, palette, "No command matches.", 18.0);
      }
      list(ui, 0..built.items.len());
    }),
    Mode::Link => section(ui, |ui| {
      heading(ui, palette, "Spotify link", None);
      list(ui, 0..built.items.len());
    }),
    Mode::Search(remote) => {
      // The "Show all results" row is the last of the list, under the Spotify section.
      let end = built.items.len() - usize::from(built.has_all);
      section(ui, |ui| {
        heading(ui, palette, "From your library", Some("cached"));
        if built.local == 0 {
          message(ui, palette, "Nothing in your library matches.", 10.0);
        }
        list(ui, 0..built.local);
      });
      section(ui, |ui| {
        heading(ui, palette, "From Spotify", None);
        match remote {
          Remote::Nothing => message(ui, palette, "Type to search Spotify.", 10.0),
          Remote::Waiting => {
            shimmer(ui, palette, 1.0);
            shimmer(ui, palette, 1.0);
            shimmer(ui, palette, 0.7);
          }
          Remote::Silent => message(ui, palette, "No more results on Spotify.", 10.0),
          Remote::Done if end == built.local => {
            message(ui, palette, "No more results on Spotify.", 10.0)
          }
          Remote::Done => {}
        }
        list(ui, built.local..end);
      });
      if built.has_all {
        section(ui, |ui| list(ui, end..built.items.len()));
      }
    }
  }
}

/// `.res`: a cover (or the command's glyph), the title and the line under it, and on the selected
/// row what Enter does.
fn result_row(
  ui: &mut Ui,
  palette: &Palette,
  covers: &Covers,
  item: &Item,
  selected: bool,
  index: usize,
) -> Response {
  let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
  let response = ui.interact(rect, Id::unique(("omni-row", index)), Sense::click());
  if selected {
    ui.painter()
      .rect_filled(rect, CornerRadius::same(8), palette.raised_hover);
  }
  let thumb = Rect::from_min_size(
    rect.min + vec2(8.0, (ROW - THUMB) / 2.0),
    vec2(THUMB, THUMB),
  );
  match item.icon {
    Some(icon) => {
      ui.painter()
        .rect_filled(thumb, CornerRadius::same(8), palette.raised_hover);
      icon.paint(
        ui.painter(),
        Rect::from_center_size(thumb.center(), vec2(20.0, 20.0)),
        palette.highlight_text,
      );
    }
    None => widgets::paint_cover(
      ui,
      palette,
      covers,
      item.image.as_deref(),
      Size::Thumb,
      thumb,
      if item.round { THUMB / 2.0 } else { 6.0 },
    ),
  }
  let hint = item.hint();
  let hint_galley =
    ui.painter()
      .layout_no_wrap(hint.to_owned(), style::regular(11.2), palette.text_2);
  let text = Rect::from_min_max(
    pos2(thumb.right() + 10.0, rect.top()),
    pos2(
      rect.right() - 8.0 - hint_galley.size().x - 10.0,
      rect.bottom(),
    ),
  );
  let mut inner = ui.new_child(
    UiBuilder::new()
      .max_rect(text)
      .layout(Layout::top_down(Align::Min)),
  );
  inner.spacing_mut().item_spacing.y = 0.0;
  inner.add_space(7.0);
  inner.add(
    egui::Label::new(
      RichText::new(&item.title)
        .font(style::medium(13.3))
        .color(palette.text),
    )
    .truncate(),
  );
  inner.add(
    egui::Label::new(
      RichText::new(&item.sub)
        .font(style::regular(11.9))
        .color(palette.text_2),
    )
    .truncate(),
  );
  if selected {
    ui.painter().galley(
      pos2(
        rect.right() - 8.0 - hint_galley.size().x,
        rect.center().y - hint_galley.size().y / 2.0,
      ),
      hint_galley,
      palette.text_2,
    );
  }
  response
}

/// `.pfoot`: the keys that work in the box.
fn footer(ui: &mut Ui, palette: &Palette, mode: &Mode) {
  let hints: &[(&str, &str)] = match mode {
    Mode::Commands => &[("Enter", "run"), ("Esc", "close")],
    Mode::Link => &[("Enter", "open"), ("Esc", "close")],
    Mode::Search(_) => &[
      ("Enter", "play"),
      ("Shift+Enter", "add to queue"),
      ("Alt+Enter", "play next"),
      ("Tab", "open"),
      ("Ctrl+Enter", "all results"),
      ("Esc", "close"),
    ],
  };
  let width = ui.available_width();
  let frame = Frame::new()
    .fill(Color32::from_black_alpha(70))
    .corner_radius(CornerRadius {
      nw: 0,
      ne: 0,
      sw: 11,
      se: 11,
    })
    .inner_margin(Margin::symmetric(14, 8));
  let shown = frame.show(ui, |ui| {
    ui.set_width(width - 28.0);
    // Four hints need about 400 px, five about 520; a narrower box lays them out in lines of
    // two or three.
    let per_line = match width {
      w if w < 420.0 => 2,
      w if w < 560.0 => 3,
      _ => hints.len(),
    };
    ui.spacing_mut().item_spacing = vec2(4.0, 6.0);
    for line in hints.chunks(per_line) {
      ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (key, what) in line {
          widgets::kbd(ui, palette, key);
          ui.label(
            RichText::new(*what)
              .font(style::regular(11.2))
              .color(palette.text_2),
          );
          ui.add_space(10.0);
        }
      });
    }
  });
  let rect = shown.response.rect;
  ui.painter().hline(
    rect.x_range(),
    rect.top() + 0.5,
    Stroke::new(1.0, palette.hairline),
  );
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::plugin_api::{AlbumInfo, ArtistInfo, ArtistRef, PlaylistInfo, ShowInfo};
  use crate::egui_ui::demo;
  use crate::egui_ui::model::{CardKind, HistoryView, LibraryView, Node};
  use std::sync::Arc;

  fn card(kind: CardKind, uri: &str, name: &str) -> Card {
    Card {
      kind,
      uri: uri.into(),
      name: name.into(),
      sub: "sub".into(),
      image_url: None,
      pinned: false,
    }
  }

  fn library_view() -> Snapshot {
    let mut view = Snapshot::default();
    view.library = Arc::new(LibraryView {
      playlists: vec![
        Node {
          card: card(CardKind::Playlist, "spotify:playlist:p1", "Road Trip Mix"),
          children: Vec::new(),
        },
        Node {
          card: card(CardKind::Playlist, "spotify:playlist:p2", "Focus"),
          children: Vec::new(),
        },
      ],
      albums: vec![card(CardKind::Album, "spotify:album:a1", "Night Drive")],
      artists: vec![card(CardKind::Artist, "spotify:artist:r1", "Kygo")],
      podcasts: vec![card(CardKind::Podcast, "spotify:show:s1", "Road Stories")],
      ..LibraryView::default()
    });
    let mut track = demo::track("Drive By", "Kygo", 1);
    track.uri = Some("spotify:track:t1".into());
    track.album_id = Some("a1".into());
    view.history = Arc::new(HistoryView {
      tracks: vec![track],
    });
    view
  }

  fn titles(items: &[Item]) -> Vec<&str> {
    items.iter().map(|item| item.title.as_str()).collect()
  }

  #[test]
  fn the_local_matcher_takes_every_word_in_any_case_from_the_library_and_the_loaded_lists() {
    let view = library_view();
    assert_eq!(
      titles(&local(&view, "ROAD")),
      vec!["Road Trip Mix", "Road Stories"]
    );
    assert_eq!(titles(&local(&view, "road mix")), vec!["Road Trip Mix"]);
    assert!(local(&view, "road kygo").is_empty());
    // A word may sit in the artist or album of a track, and tracks come first.
    assert_eq!(titles(&local(&view, "kygo")), vec!["Drive By", "Kygo"]);
    assert!(local(&view, "zzz").is_empty());
    // Nothing typed lists the first of each kind.
    assert_eq!(local(&view, "").len(), 6);
  }

  #[test]
  fn local_matches_open_the_page_their_card_does() {
    let view = library_view();
    let items = local(&view, "night");
    let go = activate(&items[0], How::Open);
    let [Go::Open(Page::Album(target))] = go.as_slice() else {
      panic!("{go:?}");
    };
    assert_eq!(target.id, "a1");
    assert_eq!(target.title, "Night Drive");
  }

  fn search_for(query: &str) -> SearchView {
    let mut track = demo::track("Found Track", "Someone", 2);
    track.uri = Some("spotify:track:t9".into());
    track.album_id = Some("alb9".into());
    SearchView {
      query: Some(query.into()),
      tracks: vec![track],
      artists: vec![ArtistInfo {
        id: Some("ar9".into()),
        uri: Some("spotify:artist:ar9".into()),
        name: "Found Artist".into(),
        image_url: None,
      }],
      albums: vec![AlbumInfo {
        id: Some("al9".into()),
        uri: Some("spotify:album:al9".into()),
        name: "Found Album".into(),
        artists: vec![ArtistRef {
          id: None,
          name: "Someone".into(),
        }],
        release_date: Some("2021-05-01".into()),
        ..AlbumInfo::default()
      }],
      playlists: vec![PlaylistInfo {
        uri: "spotify:playlist:pl9".into(),
        name: "Found Playlist".into(),
        owner: "Them".into(),
        ..crate::core::test_helpers::playlist_info("pl9", "Found Playlist", "Them", false)
      }],
      shows: vec![ShowInfo {
        id: Some("sh9".into()),
        uri: Some("spotify:show:sh9".into()),
        name: "Found Show".into(),
        publisher: "Pub".into(),
        ..ShowInfo::default()
      }],
    }
  }

  #[test]
  fn spotify_results_are_shown_only_under_the_query_they_answer() {
    let mut view = library_view();
    view.search = Arc::new(search_for("found"));
    let shown = build(&view, "found");
    assert_eq!(shown.mode, Mode::Search(Remote::Done));
    assert_eq!(
      titles(&shown.items[shown.local..shown.items.len() - 1]),
      vec![
        "Found Track",
        "Found Album",
        "Found Artist",
        "Found Playlist",
        "Found Show"
      ]
    );
    // The last row opens the search page.
    assert!(shown.has_all);
    assert_eq!(
      shown.items.last().map(|item| &item.what),
      Some(&What::All("found".into()))
    );
    // The user typed on: the old answer is not shown under the new query.
    let newer = build(&view, "found it");
    assert_eq!(newer.mode, Mode::Search(Remote::Waiting));
    assert!(titles(&newer.items).iter().all(|t| !t.starts_with("Found")));
    // Spaces around the query do not matter; an empty box asks nothing.
    assert_eq!(build(&view, "  found ").mode, Mode::Search(Remote::Done));
    assert_eq!(build(&view, "").mode, Mode::Search(Remote::Nothing));
  }

  #[test]
  fn a_hit_the_library_has_is_not_listed_again_under_spotify() {
    let mut view = library_view();
    let mut search = search_for("night");
    search.albums = vec![AlbumInfo {
      id: Some("a1".into()),
      uri: Some("spotify:album:a1".into()),
      name: "Night Drive".into(),
      ..AlbumInfo::default()
    }];
    view.search = Arc::new(search);
    let shown = build(&view, "night");
    let drives = shown
      .items
      .iter()
      .filter(|item| item.title == "Night Drive")
      .count();
    assert_eq!(drives, 1);
  }

  #[test]
  fn the_debounce_sends_nothing_before_the_delay_and_one_search_after_it() {
    assert_eq!(debounce(Some("ab"), None, None, 0.0), Debounce::Wait(DELAY));
    let Debounce::Wait(left) = debounce(Some("ab"), None, None, 0.1) else {
      panic!("should wait");
    };
    assert!((left - (DELAY - 0.1)).abs() < 1e-9);
    assert_eq!(debounce(Some("ab"), None, None, DELAY), Debounce::Send);
    // Once sent, or once answered, the same query is not sent again.
    assert_eq!(debounce(Some("ab"), Some("ab"), None, 5.0), Debounce::Idle);
    assert_eq!(debounce(Some("ab"), None, Some("ab"), 5.0), Debounce::Idle);
    // A new query starts the wait over; an empty box or a command asks nothing.
    assert_eq!(
      debounce(Some("abc"), Some("ab"), Some("ab"), 0.01),
      Debounce::Wait(DELAY - 0.01)
    );
    assert_eq!(debounce(None, None, None, 9.0), Debounce::Idle);
    assert_eq!(query_of(">shuffle"), None);
    assert_eq!(query_of("  kygo "), Some("kygo"));
    assert_eq!(query_of("   "), None);
  }

  #[test]
  fn the_arrow_keys_stop_at_both_ends() {
    assert_eq!(moved(0, -1, 5), 0);
    assert_eq!(moved(0, 1, 5), 1);
    assert_eq!(moved(4, 1, 5), 4);
    assert_eq!(moved(3, 5, 5), 4);
    assert_eq!(moved(0, 1, 0), 0);
  }

  #[test]
  fn enter_plays_a_track_in_its_album_and_a_modifier_queues_it() {
    let view = library_view();
    let items = local(&view, "drive by");
    let track = &items[0];
    assert_eq!(
      activate(track, How::Enter),
      vec![Go::Command(Command::act(Action::PlayTrackInContext {
        context: "spotify:album:a1".into(),
        track: "spotify:track:t1".into(),
      }))]
    );
    let What::Track(info) = &track.what else {
      panic!()
    };
    assert_eq!(
      activate(track, How::Queue),
      vec![Go::Command(Command::act(Action::QueueTrack(info.clone())))]
    );
    // Alt+Enter plays it next.
    assert_eq!(
      activate(track, How::PlayNext),
      vec![Go::Command(Command::Call(Call::QueueNext(vec![
        info.clone()
      ])))]
    );
    // Tab opens the album's page.
    assert!(matches!(
      activate(track, How::Open).as_slice(),
      [Go::Open(Page::Album(target))] if target.id == "a1"
    ));
    // A track with no album plays alone.
    let mut bare = info.clone();
    bare.album_id = None;
    let bare = Item::track(&bare).unwrap();
    assert_eq!(
      activate(&bare, How::Enter),
      vec![Go::Command(Command::act(Action::PlayUris {
        uris: vec!["spotify:track:t1".into()],
        offset: None,
      }))]
    );
  }

  #[test]
  fn enter_plays_a_spotify_playlist_album_artist_or_show_and_tab_opens_its_page() {
    let search = search_for("found");
    let found = remote(&search, "found").unwrap();
    let item = |title: &str| found.iter().find(|item| item.title == title).unwrap();
    let played = |title: &str| {
      let Some(Go::Command(Command::Act(action))) = activate(item(title), How::Enter).pop() else {
        panic!("{title} did not play")
      };
      let Action::PlayContext { uri, offset } = *action else {
        panic!("{title}: not a context")
      };
      assert_eq!(offset, None);
      uri
    };
    assert_eq!(played("Found Playlist"), "spotify:playlist:pl9");
    assert_eq!(played("Found Album"), "spotify:album:al9");
    assert_eq!(played("Found Artist"), "spotify:artist:ar9");
    assert_eq!(played("Found Show"), "spotify:show:sh9");
    let page_of = |title: &str| {
      let Some(Go::Open(page)) = activate(item(title), How::Open).pop() else {
        panic!()
      };
      page
    };
    let Page::Playlist(playlist) = page_of("Found Playlist") else {
      panic!()
    };
    assert_eq!(playlist.id, "spotify:playlist:pl9");
    let Page::Album(album) = page_of("Found Album") else {
      panic!()
    };
    assert_eq!(album.id, "al9");
    assert_eq!(album.sub, "Someone · 2021");
    let Page::Artist(artist) = page_of("Found Artist") else {
      panic!()
    };
    assert_eq!(
      (artist.id.as_str(), artist.title.as_str()),
      ("ar9", "Found Artist")
    );
    let Page::Podcast(show) = page_of("Found Show") else {
      panic!()
    };
    assert_eq!(show.id, "sh9");
    // Shift+Enter on a collection does nothing: its tracks are not at hand.
    assert!(activate(item("Found Album"), How::Queue).is_empty());
    assert_eq!(item("Found Album").hint(), "Enter play · Tab open");
  }

  #[test]
  fn the_command_mode_lists_the_commands_and_filters_by_every_word() {
    let view = Snapshot::default();
    let all = build(&view, ">");
    assert_eq!(all.mode, Mode::Commands);
    // Outside a party everything is there but leaving one.
    assert_eq!(all.items.len(), COMMANDS.len() - 1);
    assert_eq!(
      titles(&build(&view, "> colour off").items),
      vec!["Colour: Off"]
    );
    assert_eq!(
      titles(&build(&view, ">COLOUR").items),
      vec![
        "Colour: Playlist + Track",
        "Colour: Playlist first",
        "Colour: Track",
        "Colour: Off"
      ]
    );
    assert!(build(&view, ">zzzz").items.is_empty());
    // The four colouring modes of decision D19 are all there.
    for mode in [
      Colouring::PlaylistAndTrack,
      Colouring::PlaylistFirst,
      Colouring::Track,
      Colouring::Off,
    ] {
      assert!(COMMANDS
        .iter()
        .any(|(_, _, _, cmd)| *cmd == Cmd::Colour(mode)));
    }
  }

  #[test]
  fn the_preferences_command_is_listed_and_runs_the_windows_preferences_command() {
    let view = Snapshot::default();
    let found = build(&view, "> preferences");
    assert_eq!(titles(&found.items), vec!["Open preferences"]);
    assert_eq!(
      activate(&found.items[0], How::Open),
      vec![Go::Run(Cmd::Preferences)]
    );
  }

  #[test]
  fn the_party_commands_follow_whether_a_party_runs() {
    use crate::egui_ui::model::{PartyPhase, PartyView};
    let outside = Snapshot::default();
    for filter in ["> host a party", "> join a party"] {
      assert_eq!(build(&outside, filter).items.len(), 1, "{filter}");
    }
    assert!(build(&outside, "> leave the party").items.is_empty());
    let inside = Snapshot {
      party: Arc::new(PartyView {
        phase: PartyPhase::Joined,
        ..PartyView::default()
      }),
      ..Snapshot::default()
    };
    let leave = build(&inside, "> leave").items.remove(0);
    assert_eq!(leave.title, "Leave the party");
    assert_eq!(activate(&leave, How::Enter), vec![Go::Run(Cmd::LeaveParty)]);
    assert!(build(&inside, "> host a party").items.is_empty());
    assert!(build(&inside, "> join a party").items.is_empty());
    // While connecting, hosting or joining again is not on offer, and leaving cancels.
    let connecting = Snapshot {
      party: Arc::new(PartyView {
        phase: PartyPhase::Connecting,
        ..PartyView::default()
      }),
      ..Snapshot::default()
    };
    assert!(build(&connecting, "> host a party").items.is_empty());
    assert!(build(&connecting, "> join a party").items.is_empty());
    assert_eq!(build(&connecting, "> leave the party").items.len(), 1);
  }

  #[test]
  fn choosing_a_command_asks_the_window_to_run_it() {
    let view = Snapshot::default();
    let off = build(&view, ">colour off").items.remove(0);
    for how in [How::Enter, How::Open, How::Queue] {
      assert_eq!(
        activate(&off, how),
        vec![Go::Run(Cmd::Colour(Colouring::Off))]
      );
    }
  }

  #[test]
  fn every_command_has_a_name_a_line_under_it_and_runs_something_real() {
    for (title, sub, _, cmd) in COMMANDS {
      assert!(!title.is_empty() && !sub.is_empty());
      assert_ne!(*cmd, Cmd::Escape);
    }
    let mut seen: Vec<&str> = COMMANDS.iter().map(|c| c.0).collect();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen.len(), COMMANDS.len());
  }

  // --- the widget, through a real context ---

  fn press(key: Key, modifiers: Modifiers) -> egui::Event {
    egui::Event::Key {
      key,
      physical_key: Some(key),
      pressed: true,
      repeat: false,
      modifiers,
    }
  }

  struct Rig {
    ctx: Context,
    state: State,
    view: Snapshot,
    time: f64,
  }

  impl Rig {
    fn new(view: Snapshot) -> Rig {
      let ctx = Context::default();
      style::install(&ctx);
      Rig {
        ctx,
        state: State::default(),
        view,
        time: 1.0,
      }
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> Vec<Go> {
      let mut out = Vec::new();
      self.time += 0.016;
      let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 600.0))),
        time: Some(self.time),
        events,
        ..Default::default()
      };
      let (state, view) = (&mut self.state, &self.view);
      let mut output = self.ctx.run_ui(input, |ui| {
        show(
          ui,
          &Palette::NEUTRAL,
          state,
          view,
          &Covers::off(),
          460.0,
          &mut out,
        );
      });
      output.textures_delta.clear();
      out
    }

    fn focus(&mut self) {
      self.state.focus();
      self.frame(vec![]);
      self.frame(vec![]);
    }

    fn type_text(&mut self, text: &str) -> Vec<Go> {
      self.frame(vec![egui::Event::Text(text.into())])
    }
  }

  #[test]
  fn typing_shows_the_library_matches_at_once_and_asks_spotify_only_after_the_pause() {
    let mut rig = Rig::new(library_view());
    rig.focus();
    assert!(rig.state.is_open());
    let sent = rig.type_text("road");
    assert!(
      sent.is_empty(),
      "no search on the first keystroke: {sent:?}"
    );
    assert_eq!(rig.state.text, "road");
    assert_eq!(
      titles(&build(&rig.view, &rig.state.text).items),
      vec![
        "Road Trip Mix",
        "Road Stories",
        "Show all results for “road”"
      ]
    );
    // Not yet: the pause has not passed.
    rig.time += DELAY / 2.0;
    assert!(rig.frame(vec![]).is_empty());
    // Past it: exactly one search, never a second one for the same query.
    rig.time += DELAY;
    let sent = rig.frame(vec![]);
    assert_eq!(
      sent,
      vec![Go::Command(Command::act(Action::Search("road".into())))]
    );
    assert!(rig.frame(vec![]).is_empty());
    rig.time += 1.0;
    assert!(rig.frame(vec![]).is_empty());
  }

  #[test]
  fn a_query_nobody_answers_ends_in_the_empty_line_and_is_not_sent_again() {
    let mut rig = Rig::new(library_view());
    rig.focus();
    rig.type_text("zzz");
    rig.time += DELAY + 0.1;
    let sent = rig.frame(vec![]);
    assert_eq!(sent.len(), 1, "{sent:?}");
    // Not yet: the shimmer stays up for the wait.
    rig.time += ANSWER_WAIT - 1.0;
    assert!(rig.frame(vec![]).is_empty());
    assert_eq!(
      rig.state.built.as_ref().unwrap().1.mode,
      Mode::Search(Remote::Waiting)
    );
    rig.time += 2.0;
    assert!(
      rig.frame(vec![]).is_empty(),
      "nothing is sent a second time"
    );
    assert_eq!(
      rig.state.built.as_ref().unwrap().1.mode,
      Mode::Search(Remote::Silent)
    );
    // An answer that arrives late still shows.
    let mut late = search_for("zzz");
    late.query = Some("zzz".into());
    let data = &mut rig.view;
    data.search = Arc::new(late);
    rig.frame(vec![]);
    assert_eq!(
      rig.state.built.as_ref().unwrap().1.mode,
      Mode::Search(Remote::Done)
    );
  }

  #[test]
  fn the_lines_are_built_again_only_when_the_text_or_the_data_changes() {
    let mut state = State::default();
    let view = library_view();
    state.text = "road".into();
    let first = built_for(&mut state, &view, false);
    assert!(Arc::ptr_eq(&first, &built_for(&mut state, &view, false)));
    // The same snapshot cloned shares its data: still the held lines.
    let same = view.clone();
    assert!(Arc::ptr_eq(&first, &built_for(&mut state, &same, false)));
    state.text = "roads".into();
    let second = built_for(&mut state, &view, false);
    assert!(!Arc::ptr_eq(&first, &second));
    let mut changed = view.clone();
    changed.search = Arc::new(search_for("roads"));
    assert!(!Arc::ptr_eq(
      &second,
      &built_for(&mut state, &changed, false)
    ));
    // An overdue answer changes the lines too.
    let held = built_for(&mut state, &changed, false);
    assert!(!Arc::ptr_eq(&held, &built_for(&mut state, &changed, true)));
  }

  #[test]
  fn the_arrow_keys_move_the_selection_and_enter_chooses_it_and_clears_the_box() {
    let mut rig = Rig::new(library_view());
    rig.focus();
    rig.type_text("road");
    assert_eq!(rig.state.selected, 0);
    rig.frame(vec![press(Key::ArrowDown, Modifiers::NONE)]);
    assert_eq!(rig.state.selected, 1);
    rig.frame(vec![press(Key::ArrowDown, Modifiers::NONE)]);
    assert_eq!(rig.state.selected, 2, "the show-all row is the last");
    rig.frame(vec![press(Key::ArrowDown, Modifiers::NONE)]);
    assert_eq!(rig.state.selected, 2, "stops on the last row");
    rig.frame(vec![press(Key::ArrowUp, Modifiers::NONE)]);
    assert_eq!(rig.state.selected, 1);
    rig.frame(vec![press(Key::ArrowUp, Modifiers::NONE)]);
    assert_eq!(rig.state.selected, 0);
    let out = rig.frame(vec![press(Key::Enter, Modifiers::NONE)]);
    let [Go::Command(Command::Act(action))] = out.as_slice() else {
      panic!("{out:?}");
    };
    assert!(
      matches!(&**action, Action::PlayContext { uri, .. } if uri == "spotify:playlist:p1"),
      "{action:?}"
    );
    assert!(rig.state.text.is_empty());
    assert!(!rig.state.is_open());
  }

  const LINK: &str = "https://open.spotify.com/album/4uLU6hMCjMI75M1A2tKUQC?si=x";

  #[test]
  fn a_pasted_link_shows_one_open_row_and_asks_spotify_nothing() {
    let view = library_view();
    let built = build(&view, LINK);
    assert_eq!(built.mode, Mode::Link);
    assert_eq!(titles(&built.items), vec!["Open album"]);
    assert_eq!(built.items[0].sub, "spotify:album:4uLU6hMCjMI75M1A2tKUQC");
    assert_eq!(query_of(LINK), None);
    assert_eq!(query_of("daft punk"), Some("daft punk"));
    let mut rig = Rig::new(library_view());
    rig.focus();
    let sent = rig.type_text(LINK);
    assert!(sent.is_empty());
    rig.time += DELAY * 3.0;
    assert!(rig.frame(vec![]).is_empty(), "no Spotify search for a link");
  }

  #[test]
  fn enter_on_a_link_opens_its_page_or_track_or_plays_its_episode_and_closes_the_box() {
    let id = "4uLU6hMCjMI75M1A2tKUQC";
    let go = |text: &str| {
      let mut rig = Rig::new(library_view());
      rig.focus();
      rig.type_text(text);
      let out = rig.frame(vec![press(Key::Enter, Modifiers::NONE)]);
      assert!(rig.state.text.is_empty() && !rig.state.is_open(), "{text}");
      out
    };
    let out = go(&format!("https://open.spotify.com/album/{id}"));
    assert!(
      matches!(out.as_slice(), [Go::Open(Page::Album(t))] if t.id == id),
      "{out:?}"
    );
    let out = go(&format!("spotify:artist:{id}"));
    assert!(matches!(out.as_slice(), [Go::Open(Page::Artist(t))] if t.id == id));
    let out = go(&format!("spotify:user:me:playlist:{id}"));
    let want = format!("spotify:playlist:{id}");
    assert!(matches!(out.as_slice(), [Go::Open(Page::Playlist(t))] if t.id == want));
    let out = go(&format!("open.spotify.com/show/{id}"));
    assert!(matches!(out.as_slice(), [Go::Open(Page::Podcast(t))] if t.id == id));
    let out = go(&format!("spotify:track:{id}"));
    assert!(matches!(out.as_slice(), [Go::Track(uri)] if *uri == format!("spotify:track:{id}")));
    let out = go(&format!("spotify:episode:{id}"));
    assert!(matches!(out.as_slice(), [Go::Command(Command::Act(action))]
        if matches!(&**action, Action::PlayUris { uris, .. } if uris == &[format!("spotify:episode:{id}")])));
  }

  #[test]
  fn ctrl_enter_opens_the_search_page_whatever_row_is_selected_and_enter_on_the_last_row_does_too()
  {
    let mut rig = Rig::new(library_view());
    rig.focus();
    rig.type_text("  road ");
    let out = rig.frame(vec![press(Key::Enter, Modifiers::COMMAND)]);
    assert_eq!(out, vec![Go::Open(Page::Search("road".into()))]);
    assert!(rig.state.text.is_empty() && !rig.state.is_open());
    // Enter on the "Show all" row (the last) does the same; Enter on a hit still plays it.
    rig.focus();
    rig.type_text("road");
    rig.frame(vec![press(Key::ArrowDown, Modifiers::NONE)]);
    rig.frame(vec![press(Key::ArrowDown, Modifiers::NONE)]);
    let out = rig.frame(vec![press(Key::Enter, Modifiers::NONE)]);
    assert_eq!(out, vec![Go::Open(Page::Search("road".into()))]);
    // In command mode there is nothing to search: Ctrl+Enter runs the selected command.
    rig.focus();
    rig.type_text(">next");
    let out = rig.frame(vec![press(Key::Enter, Modifiers::COMMAND)]);
    assert!(matches!(out.as_slice(), [Go::Run(Cmd::Next)]), "{out:?}");
  }

  #[test]
  fn shift_enter_queues_the_selected_track_and_keeps_the_box_open() {
    let mut rig = Rig::new(library_view());
    rig.focus();
    rig.type_text("drive by");
    let out = rig.frame(vec![press(Key::Enter, Modifiers::SHIFT)]);
    assert!(
      matches!(
        out.as_slice(),
        [Go::Command(Command::Act(action))] if matches!(**action, Action::QueueTrack(_))
      ),
      "{out:?}"
    );
    assert!(rig.state.is_open());
    assert_eq!(rig.state.text, "drive by");
  }

  #[test]
  fn escape_clears_and_closes_the_box() {
    let mut rig = Rig::new(library_view());
    rig.focus();
    rig.type_text("road");
    rig.frame(vec![press(Key::Escape, Modifiers::NONE)]);
    assert!(rig.state.text.is_empty());
    assert!(!rig.state.is_open());
    assert!(!rig.ctx.text_edit_focused());
  }

  #[test]
  fn a_greater_than_sign_lists_commands_and_enter_runs_the_selected_one() {
    let mut rig = Rig::new(library_view());
    rig.focus();
    rig.type_text(">colour off");
    let out = rig.frame(vec![press(Key::Enter, Modifiers::NONE)]);
    assert_eq!(out, vec![Go::Run(Cmd::Colour(Colouring::Off))]);
    // Commands are never sent to Spotify as a search.
    let mut rig = Rig::new(library_view());
    rig.focus();
    rig.type_text(">shuffle");
    rig.time += 2.0;
    assert!(rig.frame(vec![]).is_empty());
  }

  #[test]
  fn tab_with_the_box_focused_does_not_leave_the_box() {
    let mut rig = Rig::new(library_view());
    rig.focus();
    rig.type_text("drive by");
    let out = rig.frame(vec![press(Key::Tab, Modifiers::NONE)]);
    assert!(matches!(out.as_slice(), [Go::Open(Page::Album(_))]));
  }
}
