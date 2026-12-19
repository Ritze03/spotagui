//! The content area below the shell's top strip: the page for the open entry of the navigation
//! history. Home and Library are built here, and the collection pages (playlist, album, artist,
//! liked songs, podcast) in `collection` and `table`.

mod artist;
mod card;
pub(crate) mod card_menu;
mod collection;
pub mod fullscreen;
mod home;
mod library;
pub(crate) mod library_order;
mod local_folders;
mod lyrics;
pub(crate) mod name_dialog;
mod omni;
mod party;
pub(crate) mod playlist_manage;
mod search;
pub mod strip;
mod table;
pub use table::{controls as controls_playback, set_controls as set_controls_playback};
pub(crate) mod track_info;
pub(crate) mod visualizer;

#[cfg(test)]
pub use collection::content_of;
pub use collection::Content;
pub use library::{
  arrange, Order, Ranking, Sidebar, SidebarOrder, SidebarSort, Sort, LIKED_URI, LOCAL_URI,
  UNLISTED_NOTICE,
};
pub use lyrics::Env as LyricsEnv;
pub use lyrics::{sync as lyrics_sync, timing as lyrics_timing};
pub use table::Sort as TrackSort;
pub use visualizer::Env as VizEnv;

use super::cache::Covers;
use super::keys::Cmd;
use super::link::{Command, Load};
use super::model::{Card, CardKind, Phase, Snapshot};
use super::nav::{History, Page, Tab, TabClick, Target};
use super::style::{self, Palette};
use super::toast::Notice;
use crate::core::action::Action;
use eframe::egui::{
  self, vec2, Align2, Id, Margin, PointerButton, RichText, ScrollArea, Sense, Ui,
};
use std::time::{Duration, Instant};

/// Home and Library ask the engine to refresh at most this often when the user opens them.
const REFRESH_EVERY: Duration = Duration::from_secs(60);
/// The mock's page fade (`vfade`), in seconds.
const PAGE_FADE: f32 = 0.22;
/// The page's inset from the area's sides.
const SIDE: i8 = 20;

/// What the pages remember between frames.
#[derive(Default)]
pub struct State {
  pub nav: History,
  pub strip: strip::State,
  pub library: library::State,
  lyrics: lyrics::State,
  viz: visualizer::State,
  party: party::State,
  collection: collection::State,
  search: search::State,
  /// A pasted track link waiting for the engine's details of the track to name its album: the
  /// track's URI and when it was asked.
  pending_track: Option<(String, Instant)>,
  /// When Home and Library were last asked of the engine.
  refreshed: [Option<Instant>; 2],
  /// Counts openings, so each page fades in once.
  epoch: u32,
  entered: bool,
  /// Commands the search box chose, for the shell to run.
  asked: Vec<Cmd>,
}

/// What the content area asks of its caller.
#[derive(Default)]
pub struct Outcome {
  pub commands: Vec<Command>,
}

/// A card that was clicked on a page.
pub enum Pick {
  Open(Card),
  Play(Card),
}

impl Pick {
  /// The page a card opens; a folder opens inside the Library page instead.
  pub fn page(card: &Card) -> Option<Page> {
    let target = |id: String| Target {
      id,
      title: card.name.clone(),
      sub: card.sub.clone(),
      image_url: card.image_url.clone(),
    };
    match card.kind {
      CardKind::Playlist if card.uri == library::LIKED_URI => Some(Page::LikedSongs),
      CardKind::Playlist if card.uri == library::LOCAL_URI => Some(Page::LocalFiles),
      CardKind::Playlist => Some(Page::Playlist(target(card.uri.clone()))),
      CardKind::Album => Some(Page::Album(target(card.id().to_owned()))),
      CardKind::Artist => Some(Page::Artist(target(card.id().to_owned()))),
      CardKind::Podcast => Some(Page::Podcast(target(card.id().to_owned()))),
      // A folder of the Spotify rootlist opens inside the Library page; a folder of the music
      // folder (the "Folders" view) is a page of its own.
      CardKind::Folder => local_folders::page_of(card),
    }
  }
}

impl State {
  /// The commands the search box chose since the last call.
  pub fn take_asked(&mut self) -> Vec<Cmd> {
    std::mem::take(&mut self.asked)
  }

  /// Ctrl+F: the filter of the open page takes the focus. Home has none.
  pub fn focus_filter(&self, ctx: &egui::Context) {
    let id = match self.nav.current() {
      Page::Home => return,
      // An artist's page has no filter to focus.
      Page::Artist(_) => return,
      Page::Library => "library-filter",
      _ => collection::FILTER_ID,
    };
    ctx.memory_mut(|memory| memory.request_focus(Id::unique(id)));
  }

  /// The lyrics page is open and scrolling by hand has paused its following: Escape and `f`
  /// resume it before they do anything else.
  pub fn lyrics_paused(&self) -> bool {
    *self.nav.current() == Page::Lyrics && self.lyrics.is_paused()
  }

  /// The lyrics page follows the playing line again.
  pub fn resume_lyrics(&mut self) {
    self.lyrics.resume();
  }

  /// Something on the page takes Escape for itself: a popup of a collection or the search box.
  pub fn escape_taken(&self) -> bool {
    self.collection.has_popup() || self.strip.omni.is_open()
  }

  /// Every collection page's remembered sort, from `settings.yml`; the window feeds it each frame.
  pub fn set_remembered_sorts(&mut self, sorts: std::collections::BTreeMap<String, TrackSort>) {
    self.collection.remembered = sorts;
  }

  /// The name a guest joins with, as the settings remembered it.
  pub fn seed_party_name(&mut self, name: &str) {
    self.party.seed_name(name);
  }

  #[cfg(test)]
  pub fn party_name(&self) -> &str {
    self.party.name()
  }

  /// The party is being left from outside the page.
  pub fn note_party_leave(&mut self, view: &Snapshot) {
    self.party.note_leave(&view.party);
  }

  /// The party page's code field takes the focus the next time it is drawn.
  pub fn focus_party_code(&mut self) {
    self.party.focus_code();
  }

  /// Opens `page` after the current one (a no-op for the open page) and asks the engine for it.
  pub fn open(&mut self, page: Page, view: &Snapshot, at: Instant) -> Vec<Command> {
    if self.nav.push(page) {
      self.arrive(view, at)
    } else {
      Vec::new()
    }
  }

  /// The window's first page, from the last session: the history holds just it. It is on screen
  /// at once, without the fade of an opening, and its saved snapshot is asked for now.
  pub fn start_at(&mut self, page: Page, view: &Snapshot, at: Instant) -> Vec<Command> {
    self.nav = History::starting_at(page);
    let commands = self.arrive(view, at);
    self.epoch = 0;
    commands
  }

  /// The page just changed: fade it in and ask the engine for its data.
  fn arrive(&mut self, view: &Snapshot, at: Instant) -> Vec<Command> {
    self.epoch = self.epoch.wrapping_add(1);
    self.entered = false;
    let page = self.nav.current().clone();
    let mut commands = Vec::new();
    if page == Page::Lyrics {
      self.lyrics.enter();
    }
    if page == Page::Visualizer {
      self.viz.enter();
    }
    let own = match &page {
      Page::Playlist(target) => view
        .library
        .playlist_cards()
        .iter()
        .any(|card| card.uri == target.id),
      _ => false,
    };
    // The saved snapshot of a collection page is read now unless the engine already holds the
    // page; the engine's answer, asked for next, replaces it when it lands.
    if !matches!(collection::content_of(&page, view), Content::Live(_)) {
      commands.extend(collection::restore_command(&page));
    }
    if let Some(action) = page.open_action(own) {
      commands.push(Command::act(action));
    }
    let refresh = match page {
      Page::Home => Some((0, Load::Home)),
      Page::Library => Some((1, Load::Library)),
      _ => None,
    };
    if let Some((slot, load)) = refresh {
      let due = self.refreshed[slot].is_none_or(|last| at.duration_since(last) >= REFRESH_EVERY);
      if due {
        self.refreshed[slot] = Some(at);
        commands.push(Command::Load(load));
      }
    }
    commands
  }

  /// A pasted track link: once the engine's details name the track's album, that album's page
  /// opens; a track Spotify does not know, or no answer in time, says so in a toast.
  fn resolve_track(&mut self, view: &Snapshot, at: Instant) -> Vec<Command> {
    let Some((uri, asked)) = self.pending_track.clone() else {
      return Vec::new();
    };
    let sorry = |text: &str| vec![Command::Notice(Box::new(Notice::plain(text)))];
    match track_link_outcome(view.info.details_of(&uri), at.duration_since(asked)) {
      TrackLink::Wait => Vec::new(),
      TrackLink::Open(page) => {
        self.pending_track = None;
        self.open(page, view, at)
      }
      TrackLink::Gone => {
        self.pending_track = None;
        sorry("Spotify has no such track.")
      }
      TrackLink::TimedOut => {
        self.pending_track = None;
        sorry("Spotify did not answer for that track link.")
      }
    }
  }

  /// The back button and the mouse's back button.
  pub fn back(&mut self, view: &Snapshot, at: Instant) -> Vec<Command> {
    if self.nav.back() {
      self.arrive(view, at)
    } else {
      Vec::new()
    }
  }

  /// A playlist was deleted: its pages leave the history, and when it was the open page the
  /// window stands on the page before it.
  pub fn forget_playlist(&mut self, uri: &str, view: &Snapshot, at: Instant) -> Vec<Command> {
    if self.nav.forget_playlist(uri) {
      self.arrive(view, at)
    } else {
      Vec::new()
    }
  }

  /// "Use local files" went off: the Local files page leaves the history, and when it was open
  /// the window stands on the page before it.
  pub fn forget_local_files(&mut self, view: &Snapshot, at: Instant) -> Vec<Command> {
    if self.nav.forget_local_files() {
      self.arrive(view, at)
    } else {
      Vec::new()
    }
  }

  /// The "Folders" view is off: folder pages leave the history (see `History::forget_local_folders`).
  pub fn forget_local_folders(&mut self, view: &Snapshot, at: Instant) -> Vec<Command> {
    if self.nav.forget_local_folders() {
      self.arrive(view, at)
    } else {
      Vec::new()
    }
  }

  pub fn forward(&mut self, view: &Snapshot, at: Instant) -> Vec<Command> {
    if self.nav.forward() {
      self.arrive(view, at)
    } else {
      Vec::new()
    }
  }
}

/// How long a pasted track link waits for the track's details.
const TRACK_LINK_WAIT: Duration = Duration::from_secs(12);

/// What a pasted track link comes to.
#[derive(Debug, PartialEq)]
enum TrackLink {
  Wait,
  Open(Page),
  Gone,
  TimedOut,
}

/// The album page of a track from its details, `Wait` while they are not in, `Gone` when Spotify
/// does not know the track (or names no album), `TimedOut` after [`TRACK_LINK_WAIT`].
fn track_link_outcome(
  details: Option<&crate::core::track_details::TrackDetails>,
  waited: Duration,
) -> TrackLink {
  use crate::core::track_details::AudioStatus;
  let Some(details) = details else {
    return if waited >= TRACK_LINK_WAIT {
      TrackLink::TimedOut
    } else {
      TrackLink::Wait
    };
  };
  let album = details.album.as_ref().and_then(|album| {
    let id = album.uri.as_deref()?.strip_prefix("spotify:album:")?;
    Some((id.to_owned(), album.name.clone()))
  });
  match (album, details.metadata_status) {
    (Some((id, name)), AudioStatus::Ready) => TrackLink::Open(Page::Album(Target {
      id,
      title: name,
      sub: details
        .artists
        .iter()
        .map(|artist| artist.name.as_str())
        .collect::<Vec<_>>()
        .join(", "),
      image_url: None,
    })),
    (None, AudioStatus::Ready | AudioStatus::Missing) => TrackLink::Gone,
    (_, AudioStatus::Missing) => TrackLink::Gone,
    _ if waited >= TRACK_LINK_WAIT => TrackLink::TimedOut,
    _ => TrackLink::Wait,
  }
}

/// Whether the page on screen shows what the last session saved, or waits for the engine.
fn is_busy(page: &Page, view: &Snapshot) -> bool {
  match page {
    Page::Home => view.stale.home,
    Page::Library => view.stale.library,
    // These pages have no saved copy to refresh and nothing the engine fetches for them.
    Page::Lyrics | Page::Visualizer | Page::Party => false,
    // The Local files list is the runtime's: busy while it scans.
    Page::LocalFiles | Page::LocalFolder(_) => view.local.is_scanning(),
    // A search is busy while the page's lists are on their way.
    Page::Search(query) => {
      let lists = &view.search_page;
      lists.query.as_deref() != Some(query.as_str())
        || lists.tracks.loading
        || lists.artists.loading
        || lists.albums.loading
        || lists.playlists.loading
        || lists.shows.loading
    }
    // A collection page is up to date once the engine's own content is on it.
    _ => !matches!(collection::content_of(page, view), Content::Live(_)),
  }
}

/// The cover that tints the content area for the open page: the page's own picture once the
/// engine's content is there (an artist page opened by name has none until then), else the one
/// the card that opened it carried. Home, Library and the other tabs have none.
pub fn opened_cover(page: &Page, view: &Snapshot) -> Option<String> {
  if let Page::LocalFolder(path) = page {
    // A folder's own `playlist-cover` picture tints its page like any other cover.
    return view.local.tree.cover(path).map(str::to_owned);
  }
  collection::content_of(page, view)
    .view()
    .and_then(|content| content.image_url.clone())
    .or_else(|| page.cover_url().map(str::to_owned))
}

/// The command that makes a playlist named `name`; none for a blank name. The new playlist
/// shows in the Library once the engine has reloaded the lists.
pub fn create_playlist(name: &str) -> Option<Command> {
  let name = name_dialog::clean(name)?;
  Some(Command::act(Action::CreatePlaylist {
    name,
    track_uris: Vec::new(),
  }))
}

/// The strip and, under it, the open page. `between` draws whatever belongs between them
/// (the engine's notices).
#[allow(clippy::too_many_arguments)]
pub fn show(
  ui: &mut Ui,
  view: &Snapshot,
  state: &mut State,
  covers: &Covers,
  palette: &Palette,
  lyrics: &LyricsEnv,
  viz: &VizEnv,
  at: Instant,
  between: &mut dyn FnMut(&mut Ui),
) -> Outcome {
  let mut out = Outcome::default();
  // The mouse's back and forward buttons.
  let (mouse_back, mouse_forward) = ui.input(|input| {
    (
      input.pointer.button_pressed(PointerButton::Extra1),
      input.pointer.button_pressed(PointerButton::Extra2),
    )
  });
  if mouse_back {
    out.commands.extend(state.back(view, at));
  }
  if mouse_forward {
    out.commands.extend(state.forward(view, at));
  }
  let page = state.nav.current().clone();
  let loading = view.status.loading;
  let busy = is_busy(&page, view) || loading;
  let sync_text = strip::sync_text(
    loading,
    busy,
    *view.phase == Phase::Running,
    view.connection.spotify_connected,
  );
  let go = {
    let props = strip::Props {
      view,
      covers,
      history: &state.nav,
      busy,
      sync_text,
    };
    egui::Frame::new()
      .inner_margin(Margin::symmetric(SIDE, 0))
      .show(ui, |ui| strip::show(ui, palette, &mut state.strip, &props))
      .inner
  };
  for go in go {
    match go {
      strip::Go::Back => out.commands.extend(state.back(view, at)),
      strip::Go::Forward => out.commands.extend(state.forward(view, at)),
      strip::Go::Tab(tab) => match tab.click(state.nav.current()) {
        TabClick::Open(page) => {
          // The Library tab always lands on the Library's main page, not in its last folder.
          if page == Page::Library {
            state.library.go_to_root();
          }
          out.commands.extend(state.open(page, view, at));
        }
        TabClick::ScrollTop => {
          if tab == Tab::Library {
            state.library.go_to_root();
          }
          ui.ctx()
            .data_mut(|data| data.insert_temp(scroll_top_id(), true));
          ui.ctx().request_repaint();
        }
        TabClick::Nothing => {}
      },
      strip::Go::Open(page) => out.commands.extend(state.open(page, view, at)),
      strip::Go::Command(command) => out.commands.push(command),
      strip::Go::Run(cmd) => state.asked.push(cmd),
      strip::Go::Track(uri) => {
        state.pending_track = Some((uri.clone(), at));
        out
          .commands
          .push(Command::Call(super::link::Call::TrackDetails { uri }));
        ui.ctx().request_repaint();
      }
    }
  }
  out.commands.extend(state.resolve_track(view, at));
  ui.spacing_mut().item_spacing.y = 0.0;
  between(ui);
  ui.add_space(8.0);
  // Each opening fades its page in once: the first frame holds it at nothing, the next ones
  // move to full.
  let fade_id = Id::unique(("page-fade", state.epoch));
  // The very first page (the last session's, from the cache) is there at once.
  let first = state.epoch == 0;
  let target = if state.entered || first { 1.0 } else { 0.0 };
  if !state.entered && !first {
    ui.ctx().request_repaint();
  }
  state.entered = true;
  let opacity = ui.ctx().animate_value_with_time(fade_id, target, PAGE_FADE);
  ui.set_opacity(opacity);
  let mut picks = Vec::new();
  let current = state.nav.current().clone();
  if current != Page::Visualizer {
    viz.slot.unwatch();
  }
  match &current {
    Page::Home => home::show(ui, view, covers, palette, &mut picks),
    Page::Library => {
      state.library.follow(state.nav.folders());
      library::show(
        ui,
        view,
        &mut state.library,
        covers,
        palette,
        &mut picks,
        &mut out.commands,
      );
      if let Some(folders) = state.library.changed() {
        state.nav.push_folders(folders);
      }
    }
    Page::Lyrics => lyrics::show(
      ui,
      view,
      &mut state.lyrics,
      covers,
      palette,
      lyrics,
      at,
      &mut out.commands,
    ),
    Page::Visualizer => visualizer::show(
      ui,
      view,
      &mut state.viz,
      covers,
      lyrics,
      viz,
      at,
      &mut out.commands,
    ),
    Page::Party => party::show(
      ui,
      view,
      &mut state.party,
      covers,
      palette,
      at,
      &mut out.commands,
    ),
    Page::Search(query) => search::show(
      ui,
      query,
      view,
      &mut state.search,
      covers,
      palette,
      &mut picks,
      &mut out.commands,
    ),
    other => collection::show(
      ui,
      other,
      view,
      (&mut state.collection, state.library.local.folders),
      covers,
      palette,
      &mut picks,
      &mut out.commands,
    ),
  }
  for pick in picks {
    match pick {
      Pick::Open(card) => {
        if let Some(page) = Pick::page(&card) {
          out.commands.extend(state.open(page, view, at));
        }
      }
      Pick::Play(card) => match play_pick(&card, view) {
        Some(commands) => out.commands.extend(commands),
        // The liked songs are not loaded: open their page, which loads them.
        None => {
          if let Some(page) = Pick::page(&card) {
            out.commands.extend(state.open(page, view, at));
          }
        }
      },
    }
  }
  out
}

/// What a card's play button sends. The liked songs have no context, so they play what the Liked
/// page's own Play button plays (`collection::play_all`) and, until that page is loaded, `None`.
pub(crate) fn play_pick(card: &Card, view: &Snapshot) -> Option<Vec<Command>> {
  // The Local files list plays its songs by URI (there is no context); until the scan has found
  // some, the press opens the page, which says what the scan is doing.
  if card.uri == library::LOCAL_URI {
    let content = collection::content_of(&Page::LocalFiles, view);
    let local = content.view().filter(|local| local.len() > 0)?;
    return Some(collection::play_all(local, false));
  }
  if card.uri != library::LIKED_URI {
    return Some(vec![Command::act(Action::PlayContext {
      uri: card.uri.clone(),
      offset: None,
    })]);
  }
  let content = collection::content_of(&Page::LikedSongs, view);
  let liked = content.view().filter(|liked| liked.len() > 0)?;
  Some(collection::play_all(liked, false))
}

/// The page area's scroll area: one offset per page, the area's full width so the scroll bar
/// sits at the edge, and the page inset inside it.
/// Where a tab click on the open page leaves its "scroll to the top" request for the page.
fn scroll_top_id() -> Id {
  Id::unique("scroll-top-request")
}

/// Whether the page should jump to its top now (a click on its own tab); read once.
fn take_scroll_top(ctx: &egui::Context) -> bool {
  ctx.data_mut(|data| data.remove_temp::<bool>(scroll_top_id()).unwrap_or(false))
}

fn scroll<R>(ui: &mut Ui, key: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
  let mut area = ScrollArea::vertical()
    .id_salt(("page-scroll", key))
    .auto_shrink([false, false]);
  let top = take_scroll_top(ui.ctx());
  if top {
    area = area.vertical_scroll_offset(0.0);
  }
  let ctx = ui.ctx().clone();
  let id = Id::unique(("page-scroll-tween", key));
  // A request to jump to the top is not overridden by a glide of the tween.
  let area = if top {
    area
  } else {
    crate::egui_ui::pagescroll::pre(&ctx, id, area)
  };
  let out = area.show(ui, |ui| {
    ui.spacing_mut().item_spacing.y = 0.0;
    egui::Frame::new()
      .inner_margin(Margin {
        left: SIDE,
        right: SIDE,
        top: 6,
        bottom: 28,
      })
      .show(ui, add)
      .inner
  });
  let offset = out.state.clamped_offset().y;
  let max = (out.content_size.y - out.inner_rect.height()).max(0.0);
  let grid = crate::egui_ui::pagescroll::take_table(&ctx)
    .map(|t| crate::egui_ui::pagescroll::page_grid(t, out.inner_rect.top(), offset));
  crate::egui_ui::pagescroll::after(
    &ctx,
    crate::egui_ui::pagescroll::Spec {
      key: id,
      page: true,
      grid,
    },
    out.inner_rect,
    offset,
    max,
  );
  out.inner
}

/// `h2.sh`: a section heading.
fn heading(ui: &mut Ui, palette: &Palette, text: &str, first: bool) {
  ui.add_space(if first { 6.0 } else { 22.0 });
  ui.label(
    RichText::new(text)
      .font(style::semibold(18.2))
      .color(palette.text),
  );
  ui.add_space(14.0);
}

/// `.greet`: the page's serif title, margin 8 and 2, line height 1.
fn greet(ui: &mut Ui, palette: &Palette, text: &str) {
  let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.4), Sense::hover());
  ui.painter().text(
    rect.left_top() - vec2(0.0, 12.0),
    Align2::LEFT_TOP,
    text,
    style::serif(36.4),
    palette.text,
  );
  ui.add_space(2.0);
}

/// A quiet line.
fn quiet(ui: &mut Ui, palette: &Palette, text: &str) {
  ui.label(
    RichText::new(text)
      .font(style::regular(14.0))
      .color(palette.text_2),
  );
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::action::OpenTarget;
  use crate::egui_ui::model::{LibraryView, Node};

  fn card(kind: CardKind, uri: &str) -> Card {
    Card {
      kind,
      uri: uri.into(),
      name: "Name".into(),
      sub: "12 tracks".into(),
      image_url: Some("https://example.org/c.jpg".into()),
      pinned: false,
    }
  }

  fn view_with_playlist(uri: &str) -> Snapshot {
    let mut view = Snapshot::default();
    view.library = std::sync::Arc::new(LibraryView {
      playlists: vec![Node {
        card: card(CardKind::Playlist, uri),
        children: Vec::new(),
      }],
      ..LibraryView::default()
    });
    view
  }

  #[test]
  fn the_liked_card_plays_the_liked_songs_the_way_the_liked_pages_play_button_does() {
    use crate::egui_ui::model::{Collections, Kind};
    let liked = card(CardKind::Playlist, library::LIKED_URI);
    // Not loaded yet: nothing to play, so the caller opens the page.
    assert_eq!(play_pick(&liked, &Snapshot::default()), None);
    let view = crate::egui_ui::model::CollectionView {
      kind: Kind::Liked,
      key: "liked".into(),
      tracks: vec![crate::egui_ui::demo::track("Song", "Artist", 1)],
      total: 1,
      ..Default::default()
    };
    let expected = collection::play_all(&view, false);
    let mut snapshot = Snapshot::default();
    snapshot.collections = std::sync::Arc::new(Collections {
      liked: Some(std::sync::Arc::new(view)),
      ..Collections::default()
    });
    assert_eq!(play_pick(&liked, &snapshot), Some(expected));
    // Any other card plays its context.
    let album = card(CardKind::Album, "spotify:album:abc");
    assert_eq!(
      play_pick(&album, &snapshot),
      Some(vec![Command::act(Action::PlayContext {
        uri: "spotify:album:abc".into(),
        offset: None
      })])
    );
  }

  #[test]
  fn the_local_files_card_opens_its_page_and_plays_the_songs_by_uri_once_they_are_listed() {
    use crate::egui_ui::model::Collections;
    let local = card(CardKind::Playlist, library::LOCAL_URI);
    assert_eq!(Pick::page(&local), Some(Page::LocalFiles));
    // Nothing listed yet: the press opens the page, which says what the scan is doing.
    assert_eq!(play_pick(&local, &Snapshot::default()), None);
    let mut snapshot = Snapshot::default();
    let list = std::sync::Arc::new(crate::egui_ui::demo::local_page());
    snapshot.collections = std::sync::Arc::new(Collections {
      local: Some(std::sync::Arc::clone(&list)),
      ..Collections::default()
    });
    let sent = play_pick(&local, &snapshot).unwrap();
    assert_eq!(sent, collection::play_all(&list, false));
    assert!(matches!(
      sent.as_slice(),
      [Command::Act(action)] if matches!(&**action, Action::PlayUris { uris, .. } if uris.len() == 120)
    ));
  }

  #[test]
  fn opening_the_local_files_page_asks_the_engine_for_nothing_and_is_busy_only_while_scanning() {
    use crate::egui_ui::model::{LocalState, LocalStatus};
    let mut state = State::default();
    let mut view = Snapshot::default();
    let commands = state.open(Page::LocalFiles, &view, Instant::now());
    assert!(
      commands.is_empty(),
      "no engine page, no snapshot file: {commands:?}"
    );
    assert!(is_busy(&Page::LocalFiles, &view), "scanning at start");
    view.local = std::sync::Arc::new(LocalStatus {
      state: LocalState::Ready,
      ..LocalStatus::default()
    });
    assert!(!is_busy(&Page::LocalFiles, &view));
  }

  #[test]
  fn a_card_opens_the_page_of_its_kind_with_what_is_already_known() {
    let page = Pick::page(&card(CardKind::Album, "spotify:album:abc")).unwrap();
    let Page::Album(target) = page else {
      panic!("not an album page")
    };
    assert_eq!(target.id, "abc");
    assert_eq!(target.title, "Name");
    assert_eq!(target.sub, "12 tracks");
    assert_eq!(
      target.image_url.as_deref(),
      Some("https://example.org/c.jpg")
    );
    let Page::Playlist(target) =
      Pick::page(&card(CardKind::Playlist, "spotify:playlist:p")).unwrap()
    else {
      panic!("not a playlist page")
    };
    assert_eq!(
      target.id, "spotify:playlist:p",
      "a playlist is addressed by its URI"
    );
    assert!(Pick::page(&card(CardKind::Folder, "spotify:user:me:folder:f")).is_none());
  }

  #[test]
  fn opening_a_playlist_from_the_library_pushes_it_and_asks_the_engine_for_its_tracks() {
    let view = view_with_playlist("spotify:playlist:p");
    let mut state = State::default();
    let at = Instant::now();
    let page = Pick::page(&card(CardKind::Playlist, "spotify:playlist:p")).unwrap();
    let commands = state.open(page.clone(), &view, at);
    assert_eq!(*state.nav.current(), page);
    // The page's saved snapshot is read first, then the engine is asked for it.
    assert_eq!(
      commands,
      vec![
        Command::Restore(crate::egui_ui::cache::PageKey::Playlist(
          "spotify:playlist:p".into()
        )),
        Command::act(Action::Open(OpenTarget::Playlist {
          id: "spotify:playlist:p".into(),
          from_search: false,
        }))
      ]
    );
    // Back returns to Home and asks the engine for it; opening the open page again does nothing.
    assert!(state.open(page, &view, at).is_empty());
    let commands = state.back(&view, at);
    assert_eq!(*state.nav.current(), Page::Home);
    assert_eq!(commands, vec![Command::Load(Load::Home)]);
  }

  #[test]
  fn a_playlist_that_is_not_in_the_library_opens_the_way_a_search_result_does() {
    let mut state = State::default();
    let page = Pick::page(&card(CardKind::Playlist, "spotify:playlist:other")).unwrap();
    let commands = state.open(page, &Snapshot::default(), Instant::now());
    assert!(matches!(
      commands.as_slice(),
      [Command::Restore(_), Command::Act(action)] if matches!(**action, Action::Open(OpenTarget::Playlist { from_search: true, .. }))
    ));
  }

  #[test]
  fn home_and_library_refresh_at_most_once_a_minute_when_opened() {
    let mut state = State::default();
    let view = Snapshot::default();
    let t0 = Instant::now();
    assert_eq!(
      state.open(Page::Library, &view, t0),
      vec![Command::Load(Load::Library)]
    );
    state.open(Page::Home, &view, t0);
    // Home was not asked yet at launch (the engine loads it itself), so this is its first ask.
    let again = state.open(Page::Library, &view, t0 + Duration::from_secs(5));
    assert!(again.is_empty(), "{again:?}");
    let later = state.open(Page::Home, &view, t0 + Duration::from_secs(61));
    assert_eq!(later, vec![Command::Load(Load::Home)]);
  }

  fn details(
    album: Option<&str>,
    status: crate::core::track_details::AudioStatus,
  ) -> crate::core::track_details::TrackDetails {
    crate::core::track_details::TrackDetails {
      uri: "spotify:track:t".into(),
      album: album.map(|uri| crate::core::track_details::AlbumDetails {
        name: "The Album".into(),
        uri: Some(uri.into()),
        ..Default::default()
      }),
      artists: vec![crate::core::track_details::ArtistCredit {
        name: "Band".into(),
        uri: None,
        role: None,
      }],
      metadata_status: status,
      ..Default::default()
    }
  }

  #[test]
  fn a_track_link_opens_the_album_the_details_name_and_gives_up_on_an_unknown_track() {
    use crate::core::track_details::AudioStatus::{Loading, Missing, Ready};
    let soon = Duration::from_secs(1);
    let late = TRACK_LINK_WAIT;
    assert_eq!(track_link_outcome(None, soon), TrackLink::Wait);
    assert_eq!(track_link_outcome(None, late), TrackLink::TimedOut);
    let loading = details(None, Loading);
    assert_eq!(track_link_outcome(Some(&loading), soon), TrackLink::Wait);
    assert_eq!(
      track_link_outcome(Some(&loading), late),
      TrackLink::TimedOut
    );
    let ready = details(Some("spotify:album:alb1"), Ready);
    let TrackLink::Open(Page::Album(target)) = track_link_outcome(Some(&ready), soon) else {
      panic!("no album page");
    };
    assert_eq!(
      (
        target.id.as_str(),
        target.title.as_str(),
        target.sub.as_str()
      ),
      ("alb1", "The Album", "Band")
    );
    assert_eq!(
      track_link_outcome(Some(&details(None, Missing)), soon),
      TrackLink::Gone
    );
    assert_eq!(
      track_link_outcome(Some(&details(None, Ready)), soon),
      TrackLink::Gone
    );
  }

  #[test]
  fn a_pasted_track_link_asks_for_the_details_and_opens_the_album_when_they_come() {
    use crate::core::track_details::AudioStatus::Ready;
    let mut state = State::default();
    let at = Instant::now();
    let view = Snapshot::default();
    state.pending_track = Some(("spotify:track:t".into(), at));
    assert!(state.resolve_track(&view, at).is_empty());
    let mut answered = Snapshot::default();
    answered.info = std::sync::Arc::new(crate::egui_ui::model::InfoView {
      details: vec![details(Some("spotify:album:alb1"), Ready)],
      ..Default::default()
    });
    let commands = state.resolve_track(&answered, at);
    assert!(matches!(state.nav.current(), Page::Album(t) if t.id == "alb1"));
    assert!(state.pending_track.is_none());
    assert!(commands.iter().any(|c| matches!(c, Command::Restore(_))));
    // An unknown track says so in a toast.
    state.pending_track = Some(("spotify:track:t".into(), at));
    let mut gone = Snapshot::default();
    gone.info = std::sync::Arc::new(crate::egui_ui::model::InfoView {
      details: vec![details(
        None,
        crate::core::track_details::AudioStatus::Missing,
      )],
      ..Default::default()
    });
    assert!(matches!(
      state.resolve_track(&gone, at).as_slice(),
      [Command::Notice(_)]
    ));
  }

  #[test]
  fn the_search_page_is_busy_while_its_lists_load_or_answer_another_query() {
    let mut view = Snapshot::default();
    let page = Page::Search("daft".into());
    assert!(is_busy(&page, &view));
    let mut lists = crate::egui_ui::model::SearchPageView {
      query: Some("daft".into()),
      ..Default::default()
    };
    view.search_page = std::sync::Arc::new(lists.clone());
    assert!(!is_busy(&page, &view));
    lists.albums.loading = true;
    view.search_page = std::sync::Arc::new(lists);
    assert!(is_busy(&page, &view));
  }

  #[test]
  fn the_sync_indicator_is_busy_while_the_page_on_screen_is_stale() {
    let mut view = Snapshot::default();
    assert!(!is_busy(&Page::Home, &view));
    view.stale.home = true;
    assert!(is_busy(&Page::Home, &view));
    assert!(!is_busy(&Page::Library, &view));
    view.stale.library = true;
    assert!(is_busy(&Page::Library, &view));
    assert!(!is_busy(&Page::Lyrics, &view));
    assert!(!is_busy(&Page::Visualizer, &view));
    assert!(!is_busy(&Page::Party, &view));
  }
}

#[cfg(test)]
mod opened_cover_tests {
  use super::*;
  use crate::egui_ui::model::{CollectionView, Collections};
  use crate::egui_ui::nav::Target;
  use std::sync::Arc;

  fn artist_page() -> Page {
    Page::Artist(Target {
      id: "ar1".into(),
      title: "Band".into(),
      sub: String::new(),
      image_url: None,
    })
  }

  #[test]
  fn an_opened_artist_page_tints_from_the_artists_picture_once_the_engine_has_it() {
    let mut view = Snapshot::default();
    assert_eq!(opened_cover(&artist_page(), &view), None);
    view.collections = Arc::new(Collections {
      artist: Some(Arc::new(CollectionView {
        kind: crate::egui_ui::model::Kind::Artist,
        key: "ar1".into(),
        image_url: Some("https://example.org/artist.jpg".into()),
        ..CollectionView::default()
      })),
      ..Collections::default()
    });
    assert_eq!(
      opened_cover(&artist_page(), &view).as_deref(),
      Some("https://example.org/artist.jpg")
    );
    assert_eq!(opened_cover(&Page::Home, &view), None);
  }
}
