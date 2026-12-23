//! The search page: the full results of a query, in tabs (All, Songs, Artists, Albums, Playlists,
//! Podcasts). Opened from the omnibox ("Show all results", Ctrl+Enter). It reads the engine's deep
//! search lists (`Snapshot.search_page`) and asks for them with `Command::SearchPage`; the
//! omnibox's own short `SearchView` is not used, so typing in the box while the page is open
//! cannot change it. See `superdoc/features/pages/search.md`.

use super::card::{self, Grid, Tile};
use super::collection;
use super::home::push_pick;
use super::table::{self, Sort};
use super::{quiet, scroll, Pick};
use crate::core::app::SearchKind;
use crate::egui_ui::cache::Covers;
use crate::egui_ui::link::Command;
use crate::egui_ui::model::{
  Card, CardKind, CollectionView, HitList, Kind, SearchPageView, Snapshot,
};
use crate::egui_ui::style::{self, Palette};
use crate::egui_ui::widgets::{clip, prefs, select, Icon};
use eframe::egui::{Id, Key, Label, RichText, Ui};
use std::collections::HashSet;

/// The tabs along the top of the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
  /// The mix: a top result, a few songs, a shelf of every other kind.
  #[default]
  All,
  Songs,
  Artists,
  Albums,
  Playlists,
  Podcasts,
}

impl Tab {
  pub const ALL: [Tab; 6] = [
    Tab::All,
    Tab::Songs,
    Tab::Artists,
    Tab::Albums,
    Tab::Playlists,
    Tab::Podcasts,
  ];

  pub fn label(self) -> &'static str {
    match self {
      Tab::All => "All",
      Tab::Songs => "Songs",
      Tab::Artists => "Artists",
      Tab::Albums => "Albums",
      Tab::Playlists => "Playlists",
      Tab::Podcasts => "Podcasts",
    }
  }

  /// The kinds of hit the tab lists: the mix lists every kind.
  pub fn kinds(self) -> &'static [SearchKind] {
    match self {
      Tab::All => &[
        SearchKind::Track,
        SearchKind::Artist,
        SearchKind::Album,
        SearchKind::Playlist,
        SearchKind::Show,
      ],
      Tab::Songs => &[SearchKind::Track],
      Tab::Artists => &[SearchKind::Artist],
      Tab::Albums => &[SearchKind::Album],
      Tab::Playlists => &[SearchKind::Playlist],
      Tab::Podcasts => &[SearchKind::Show],
    }
  }
}

/// How many songs the All tab lists.
const MIX_SONGS: usize = 5;

/// What the page remembers between frames.
#[derive(Default)]
pub struct State {
  /// The query the state belongs to; another query starts it over.
  query: String,
  tab: Tab,
  /// The requests sent for this query: a kind and the length it was asked from, so one frame's
  /// ask is never sent twice while the engine's answer is on its way.
  asked: HashSet<(SearchKind, usize)>,
  sort: Sort,
  selected: Option<usize>,
  /// The Songs table's own state (its "add to playlist" picker).
  songs: collection::State,
}

impl State {
  fn sync(&mut self, query: &str) {
    if self.query != query {
      *self = State {
        query: query.to_owned(),
        ..State::default()
      };
    }
  }
}

/// One kind's list in the view, or an empty one while the view answers another query.
fn list_of<'a, T>(
  view: &'a SearchPageView,
  query: &str,
  pick: impl Fn(&'a SearchPageView) -> &'a HitList<T>,
) -> Option<&'a HitList<T>> {
  (view.query.as_deref() == Some(query)).then(|| pick(view))
}

/// Length, loading and more of `kind`'s list, as they stand for `query`.
fn standing(view: &SearchPageView, query: &str, kind: SearchKind) -> (usize, bool, bool) {
  macro_rules! of {
    ($field:ident) => {
      list_of(view, query, |view| &view.$field).map_or((0, false, false), |list| {
        (list.items.len(), list.loading, list.more)
      })
    };
  }
  match kind {
    SearchKind::Track => of!(tracks),
    SearchKind::Artist => of!(artists),
    SearchKind::Album => of!(albums),
    SearchKind::Playlist => of!(playlists),
    SearchKind::Show => of!(shows),
  }
}

/// The requests the tab needs now: the first page of each of its kinds once, and, for a single
/// kind whose list is wanted further (`more_wanted`: the table scrolled near its end or the
/// button was pressed), the page after what it holds. `asked` remembers what was sent.
pub fn requests(
  view: &SearchPageView,
  query: &str,
  tab: Tab,
  asked: &mut HashSet<(SearchKind, usize)>,
  more_wanted: bool,
) -> Vec<Command> {
  let mut out = Vec::new();
  let mut ask = |kind: SearchKind, offset: usize| {
    if asked.insert((kind, offset)) {
      out.push(Command::SearchPage {
        query: query.to_owned(),
        kind,
        offset,
      });
    }
  };
  for &kind in tab.kinds() {
    let (len, loading, more) = standing(view, query, kind);
    ask(kind, 0);
    if tab != Tab::All && more_wanted && more && !loading && len > 0 {
      ask(kind, len);
    }
  }
  out
}

fn artist_card(artist: &crate::core::plugin_api::ArtistInfo) -> Option<Card> {
  let id = artist.id.clone().or_else(|| {
    artist
      .uri
      .as_deref()
      .and_then(|uri| uri.rsplit(':').next().map(str::to_owned))
  })?;
  Some(Card {
    kind: CardKind::Artist,
    uri: format!("spotify:artist:{id}"),
    name: artist.name.clone(),
    sub: "Artist".to_owned(),
    image_url: artist.image_url.clone(),
    pinned: false,
  })
}

fn album_card(album: &crate::core::plugin_api::AlbumInfo) -> Option<Card> {
  let id = album.id.clone().or_else(|| {
    album
      .uri
      .as_deref()
      .and_then(|uri| uri.rsplit(':').next().map(str::to_owned))
  })?;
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
  let sub = [year, Some(by).filter(|by| !by.is_empty())]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
  Some(Card {
    kind: CardKind::Album,
    uri: format!("spotify:album:{id}"),
    name: album.name.clone(),
    sub,
    image_url: album.image_url.clone(),
    pinned: false,
  })
}

fn playlist_card(playlist: &crate::core::plugin_api::PlaylistInfo) -> Option<Card> {
  let uri = if playlist.uri.is_empty() {
    format!("spotify:playlist:{}", playlist.id.as_deref()?)
  } else {
    playlist.uri.clone()
  };
  Some(Card {
    kind: CardKind::Playlist,
    uri,
    name: playlist.name.clone(),
    sub: if playlist.owner.is_empty() {
      "Playlist".to_owned()
    } else {
      format!("By {}", playlist.owner)
    },
    image_url: playlist.image_url.clone(),
    pinned: false,
  })
}

fn show_card(show: &crate::core::plugin_api::ShowInfo) -> Option<Card> {
  let id = show.id.clone().or_else(|| {
    show
      .uri
      .as_deref()
      .and_then(|uri| uri.rsplit(':').next().map(str::to_owned))
  })?;
  Some(Card {
    kind: CardKind::Podcast,
    uri: format!("spotify:show:{id}"),
    name: show.name.clone(),
    sub: show.publisher.clone(),
    image_url: show.image_url.clone(),
    pinned: false,
  })
}

/// The cards of one collection kind (`None` for songs), in the engine's order.
pub fn cards(view: &SearchPageView, kind: SearchKind) -> Vec<Card> {
  match kind {
    SearchKind::Track => Vec::new(),
    SearchKind::Artist => view.artists.items.iter().filter_map(artist_card).collect(),
    SearchKind::Album => view.albums.items.iter().filter_map(album_card).collect(),
    SearchKind::Playlist => view
      .playlists
      .items
      .iter()
      .filter_map(playlist_card)
      .collect(),
    SearchKind::Show => view.shows.items.iter().filter_map(show_card).collect(),
  }
}

/// The top result of the mix: the collection whose name is the query (the first such, in the
/// order artist, playlist, album, show), else the first artist. Songs have no top result of
/// their own: the song list follows at once. Playlists come before albums because an exact
/// playlist title is the less common accident.
pub fn top_result(view: &SearchPageView, query: &str) -> Option<Card> {
  let query = query.trim().to_lowercase();
  let named = |card: &Card| card.name.trim().to_lowercase() == query;
  let artists = cards(view, SearchKind::Artist);
  let others = [
    SearchKind::Artist,
    SearchKind::Playlist,
    SearchKind::Album,
    SearchKind::Show,
  ];
  for kind in others {
    if let Some(card) = cards(view, kind).into_iter().find(named) {
      return Some(card);
    }
  }
  artists.into_iter().next()
}

/// The Songs hits as a table's rows (`take` of them): a "liked songs"-shaped view, so the table
/// plays them as listed, with the search menu.
pub fn songs_view(view: &SearchPageView, query: &str, take: usize) -> CollectionView {
  CollectionView {
    kind: Kind::Liked,
    key: format!("search:{query}"),
    title: query.to_owned(),
    tracks: view.tracks.items.iter().take(take).cloned().collect(),
    total: view.tracks.total,
    has_more: view.tracks.more,
    from_search: true,
    ..CollectionView::default()
  }
}

#[allow(clippy::too_many_arguments)]
pub fn show(
  ui: &mut Ui,
  query: &str,
  snapshot: &Snapshot,
  state: &mut State,
  covers: &Covers,
  palette: &Palette,
  picks: &mut Vec<Pick>,
  commands: &mut Vec<Command>,
) {
  state.sync(query);
  let view = &*snapshot.search_page;
  let answered = view.query.as_deref() == Some(query);
  let mut more_wanted = false;
  scroll(ui, "search", |ui| {
    ui.add(
      Label::new(
        RichText::new(format!("Results for “{query}”"))
          .font(style::serif(30.0))
          .color(palette.text),
      )
      .truncate(),
    );
    ui.add_space(14.0);
    let options: Vec<(String, String)> = Tab::ALL
      .iter()
      .map(|tab| (tab.label().to_owned(), tab.label().to_owned()))
      .collect();
    let row_width = ui.available_width();
    if let Some(picked) = prefs::segmented_within(
      ui,
      palette,
      &options,
      state.tab.label(),
      true,
      Id::unique("search-tabs"),
      row_width,
    ) {
      if let Some(tab) = Tab::ALL.iter().find(|tab| tab.label() == picked) {
        state.tab = *tab;
        state.selected = None;
        select::with(ui.ctx(), |selection| selection.clear());
      }
    }
    ui.add_space(8.0);
    match state.tab {
      Tab::All => mix(ui, palette, covers, snapshot, query, state, picks, commands),
      Tab::Songs => {
        let near_end = songs_table(
          ui,
          palette,
          covers,
          snapshot,
          query,
          state,
          usize::MAX,
          commands,
          picks,
        );
        more_wanted = near_end;
        status(
          ui,
          palette,
          state,
          &view.tracks,
          SearchKind::Track,
          query,
          answered,
        );
      }
      Tab::Artists => {
        more_wanted = grid(
          ui,
          palette,
          covers,
          state,
          &view.artists,
          cards(view, SearchKind::Artist),
          (SearchKind::Artist, query, answered),
          picks,
        );
      }
      Tab::Albums => {
        more_wanted = grid(
          ui,
          palette,
          covers,
          state,
          &view.albums,
          cards(view, SearchKind::Album),
          (SearchKind::Album, query, answered),
          picks,
        );
      }
      Tab::Playlists => {
        more_wanted = grid(
          ui,
          palette,
          covers,
          state,
          &view.playlists,
          cards(view, SearchKind::Playlist),
          (SearchKind::Playlist, query, answered),
          picks,
        );
      }
      Tab::Podcasts => {
        more_wanted = grid(
          ui,
          palette,
          covers,
          state,
          &view.shows,
          cards(view, SearchKind::Show),
          (SearchKind::Show, query, answered),
          picks,
        );
      }
    }
  });
  commands.extend(requests(
    view,
    query,
    state.tab,
    &mut state.asked,
    more_wanted,
  ));
}

/// "Searching…", "Nothing found", or the failure with its retry, under a list. `answered`: the
/// lists in the view belong to this page's query.
fn status<T>(
  ui: &mut Ui,
  palette: &Palette,
  state: &mut State,
  list: &HitList<T>,
  kind: SearchKind,
  query: &str,
  answered: bool,
) {
  if answered && list.failed {
    if no_answer(ui, palette) {
      let held = list.items.len();
      state
        .asked
        .retain(|(asked, offset)| !(*asked == kind && *offset >= held));
    }
  } else if !list.items.is_empty() {
    if list.loading {
      ui.add_space(10.0);
      quiet(ui, palette, "Searching Spotify…");
    }
  } else if !answered || list.loading {
    ui.add_space(10.0);
    quiet(ui, palette, "Searching Spotify…");
  } else {
    ui.add_space(10.0);
    quiet(ui, palette, &format!("Nothing found for “{query}”."));
  }
}

/// "Spotify did not answer." with its "Try again"; true when that was pressed.
fn no_answer(ui: &mut Ui, palette: &Palette) -> bool {
  ui.add_space(10.0);
  let again = ui
    .horizontal(|ui| {
      quiet(ui, palette, "Spotify did not answer.");
      ui.add_space(8.0);
      super::artist::link(ui, palette, "Try again")
    })
    .inner;
  if again {
    ui.ctx().request_repaint();
  }
  again
}

/// The kinds of the mix whose first page failed: their hits are missing from it, so it cannot say
/// that nothing was found.
fn unanswered(view: &SearchPageView, query: &str) -> Vec<SearchKind> {
  if view.query.as_deref() != Some(query) {
    return Vec::new();
  }
  let missing = |kind: &SearchKind| match kind {
    SearchKind::Track => view.tracks.failed && view.tracks.items.is_empty(),
    SearchKind::Artist => view.artists.failed && view.artists.items.is_empty(),
    SearchKind::Album => view.albums.failed && view.albums.items.is_empty(),
    SearchKind::Playlist => view.playlists.failed && view.playlists.items.is_empty(),
    SearchKind::Show => view.shows.failed && view.shows.items.is_empty(),
  };
  let kinds = Tab::All.kinds().iter().copied();
  kinds.filter(missing).collect()
}

/// The failure line of the mix, when part of it is missing.
fn mix_failure(ui: &mut Ui, palette: &Palette, view: &SearchPageView, state: &mut State) {
  let missing = unanswered(view, &state.query);
  if !missing.is_empty() && no_answer(ui, palette) {
    state.asked.retain(|(kind, _)| !missing.contains(kind));
  }
}

/// The song rows (`take` of them) as a table; true when the last rows are in view and more
/// exist, so the next page is wanted.
#[allow(clippy::too_many_arguments)]
fn songs_table(
  ui: &mut Ui,
  palette: &Palette,
  covers: &Covers,
  snapshot: &Snapshot,
  query: &str,
  state: &mut State,
  take: usize,
  commands: &mut Vec<Command>,
  picks: &mut Vec<Pick>,
) -> bool {
  let view = songs_view(&snapshot.search_page, query, take);
  if view.tracks.is_empty() {
    return false;
  }
  let sort = if take == usize::MAX {
    state.sort
  } else {
    Sort::default()
  };
  let shown = table::order(&view, sort, "", &[]);
  let playing = snapshot
    .playback
    .item
    .as_ref()
    .and_then(|item| Some((item.uri.as_deref()?, item.is_playing)));
  let typing = ui.memory(|memory| memory.focused().is_some());
  let enter = !typing && ui.input(|input| input.key_pressed(Key::Enter));
  let menu_key = !typing
    && ui.input(|input| {
      input.key_pressed(Key::Menu) || (input.modifiers.shift && input.key_pressed(Key::F10))
    });
  let over = ui.rect_contains_pointer(ui.clip_rect());
  let keys = clip::pressed(ui.ctx(), over);
  let props = table::Props {
    view: &view,
    shown: &shown,
    added: &[],
    sort,
    liked: &snapshot.liked,
    liked_in_page: None,
    keep: state.songs.picker_row(),
    playing,
    library: &snapshot.library,
    id: Id::unique(("search-table", take)),
    menu_key,
    select_all: select::select_all_pressed(ui.ctx(), over),
    keys: &keys,
    reorder: false,
  };
  let out = table::show(ui, palette, covers, &props, &mut state.selected);
  commands.extend(out.commands);
  picks.extend(out.open.into_iter().map(Pick::Open));
  if let Some(column) = out.sort {
    state.sort = state.sort.clicked(column);
  }
  if let Some((index, anchor)) = out.add_to {
    state.songs.open_picker(&view, index, anchor);
  }
  let play_at = out.play.or_else(|| {
    enter
      .then(|| {
        state
          .selected
          .and_then(|row| shown.iter().position(|&index| index == row))
      })
      .flatten()
  });
  if let Some(at) = play_at {
    commands.extend(table::play(&view, &shown, at, !sort.is_original(), sort));
  }
  collection::show_picker(ui, palette, snapshot, &view, &mut state.songs, commands);
  view.has_more && out.built_to + 10 >= shown.len()
}

/// A grid of the cards of one kind, with the loading line and, when more exist, the button.
/// True when the button was pressed.
#[allow(clippy::too_many_arguments)]
fn grid<T>(
  ui: &mut Ui,
  palette: &Palette,
  covers: &Covers,
  state: &mut State,
  list: &HitList<T>,
  cards: Vec<Card>,
  (kind, query, answered): (SearchKind, &str, bool),
  picks: &mut Vec<Pick>,
) -> bool {
  let grid = Grid::new(ui.available_width(), Tile::Grid);
  for row in 0..grid.rows(cards.len()) {
    grid.shelf_row(ui, "results", row, cards.len(), |ui, index| {
      let card = &cards[index];
      push_pick(
        card::tile(ui, palette, covers, card, grid.width, Tile::Grid, false),
        card,
        picks,
      );
    });
  }
  status(ui, palette, state, list, kind, query, answered);
  let mut wanted = false;
  if list.more && !list.loading && !cards.is_empty() {
    ui.add_space(4.0);
    wanted = super::artist::link(ui, palette, "Show more");
  }
  wanted
}

/// The All tab: the top result, a few songs, and a row of every other kind with "Show all".
#[allow(clippy::too_many_arguments)]
fn mix(
  ui: &mut Ui,
  palette: &Palette,
  covers: &Covers,
  snapshot: &Snapshot,
  query: &str,
  state: &mut State,
  picks: &mut Vec<Pick>,
  commands: &mut Vec<Command>,
) {
  let view = &*snapshot.search_page;
  let loading = view.tracks.loading
    || view.artists.loading
    || view.albums.loading
    || view.playlists.loading
    || view.shows.loading
    || view.query.as_deref() != Some(query);
  let nothing = view.tracks.items.is_empty()
    && view.artists.items.is_empty()
    && view.albums.items.is_empty()
    && view.playlists.items.is_empty()
    && view.shows.items.is_empty();
  if nothing {
    if loading {
      ui.add_space(10.0);
      quiet(ui, palette, "Searching Spotify…");
    } else if unanswered(view, query).is_empty() {
      ui.add_space(10.0);
      quiet(ui, palette, &format!("Nothing found for “{query}”."));
    } else {
      mix_failure(ui, palette, view, state);
    }
    return;
  }
  if let Some(card) = top_result(view, query) {
    super::heading(ui, palette, "Top result", true);
    let width = ui.available_width().min(520.0);
    push_pick(
      card::wide(ui, palette, covers, &card, width, Some(Icon::Search)),
      &card,
      picks,
    );
  }
  if !view.tracks.items.is_empty() {
    super::heading(ui, palette, "Songs", false);
    songs_table(
      ui, palette, covers, snapshot, query, state, MIX_SONGS, commands, picks,
    );
    if view.tracks.items.len() > MIX_SONGS || view.tracks.more {
      ui.add_space(8.0);
      if super::artist::link(ui, palette, "Show all songs") {
        state.tab = Tab::Songs;
      }
    }
  }
  let shelves = [
    ("Artists", SearchKind::Artist, Tab::Artists),
    ("Albums", SearchKind::Album, Tab::Albums),
    ("Playlists", SearchKind::Playlist, Tab::Playlists),
    ("Podcasts", SearchKind::Show, Tab::Podcasts),
  ];
  for (title, kind, tab) in shelves {
    let cards = cards(view, kind);
    if cards.is_empty() {
      continue;
    }
    let grid = Grid::new(ui.available_width(), Tile::Grid);
    let more = (cards.len() > grid.columns).then_some(false);
    if super::artist::shelf_head(ui, palette, title, more) {
      state.tab = tab;
    }
    let shown = cards.len().min(grid.columns);
    grid.shelf_row(ui, title, 0, shown, |ui, index| {
      let card = &cards[index];
      push_pick(
        card::tile(ui, palette, covers, card, grid.width, Tile::Grid, false),
        card,
        picks,
      );
    });
  }
  mix_failure(ui, palette, view, state);
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::plugin_api::{AlbumInfo, ArtistInfo, ShowInfo};
  use crate::egui_ui::demo;

  fn artist(name: &str, id: &str) -> ArtistInfo {
    ArtistInfo {
      id: Some(id.into()),
      uri: None,
      name: name.into(),
      image_url: None,
    }
  }

  fn view_for(query: &str) -> SearchPageView {
    SearchPageView {
      query: Some(query.into()),
      ..SearchPageView::default()
    }
  }

  #[test]
  fn each_tab_lists_its_kinds_and_the_mix_lists_all_five() {
    assert_eq!(Tab::All.kinds().len(), 5);
    assert_eq!(Tab::Songs.kinds(), &[SearchKind::Track]);
    assert_eq!(Tab::Podcasts.kinds(), &[SearchKind::Show]);
    assert_eq!(Tab::default(), Tab::All);
    assert_eq!(Tab::ALL.len(), 6);
  }

  #[test]
  fn the_mix_says_which_kinds_got_no_answer_and_asks_those_again() {
    let mut view = view_for("daft");
    assert!(
      unanswered(&view, "daft").is_empty(),
      "nothing found is an answer"
    );
    view.albums.failed = true;
    view.artists.failed = true;
    view.artists.items.push(artist("Daft Punk", "a1"));
    let missing = unanswered(&view, "daft");
    assert_eq!(missing, [SearchKind::Album], "the artists that came stay");
    assert!(
      unanswered(&view, "punk").is_empty(),
      "another query's lists"
    );
    let mut asked = HashSet::new();
    requests(&view, "daft", Tab::All, &mut asked, false);
    asked.retain(|(kind, _)| !missing.contains(kind));
    let again = requests(&view, "daft", Tab::All, &mut asked, false);
    assert!(
      matches!(
        again.as_slice(),
        [Command::SearchPage {
          kind: SearchKind::Album,
          offset: 0,
          ..
        }]
      ),
      "{again:?}"
    );
  }

  #[test]
  fn a_tab_asks_the_first_page_of_its_kinds_once() {
    let view = SearchPageView::default();
    let mut asked = HashSet::new();
    let first = requests(&view, "daft", Tab::All, &mut asked, false);
    assert_eq!(first.len(), 5);
    assert!(
      matches!(&first[0], Command::SearchPage { query, kind: SearchKind::Track, offset: 0 } if query == "daft")
    );
    assert!(requests(&view, "daft", Tab::All, &mut asked, false).is_empty());
    // Another tab asks only for what it has not asked.
    assert!(requests(&view, "daft", Tab::Songs, &mut asked, false).is_empty());
    let albums = requests(&view, "daft", Tab::Albums, &mut HashSet::new(), false);
    assert_eq!(albums.len(), 1);
  }

  #[test]
  fn more_is_asked_after_what_the_list_holds_only_when_wanted_and_not_loading() {
    let mut view = view_for("daft");
    view.artists = HitList {
      items: vec![artist("A", "1"), artist("B", "2")],
      total: 90,
      loading: false,
      failed: false,
      more: true,
    };
    let mut asked = HashSet::from([(SearchKind::Artist, 0)]);
    assert!(requests(&view, "daft", Tab::Artists, &mut asked, false).is_empty());
    let more = requests(&view, "daft", Tab::Artists, &mut asked, true);
    assert!(matches!(
      more.as_slice(),
      [Command::SearchPage {
        kind: SearchKind::Artist,
        offset: 2,
        ..
      }]
    ));
    assert!(requests(&view, "daft", Tab::Artists, &mut asked, true).is_empty());
    view.artists.loading = true;
    view.artists.items.push(artist("C", "3"));
    assert!(requests(&view, "daft", Tab::Artists, &mut asked, true).is_empty());
    // The mix never pages.
    view.artists.loading = false;
    assert!(requests(
      &view,
      "daft",
      Tab::All,
      &mut HashSet::from([(SearchKind::Artist, 0)]),
      true
    )
    .iter()
    .all(|c| matches!(c, Command::SearchPage { offset: 0, .. })));
  }

  #[test]
  fn lists_that_answer_another_query_count_as_empty() {
    let mut view = view_for("old");
    view.artists.items = vec![artist("A", "1")];
    view.artists.total = 50;
    view.artists.more = true;
    assert_eq!(
      standing(&view, "new", SearchKind::Artist),
      (0, false, false)
    );
    assert_eq!(standing(&view, "old", SearchKind::Artist), (1, false, true));
  }

  #[test]
  fn the_top_result_is_the_collection_named_like_the_query_else_the_first_artist() {
    let mut view = view_for("Kygo");
    view.artists = HitList {
      items: vec![artist("Kygo Fan", "a1"), artist("Kygo", "a2")],
      ..HitList::default()
    };
    view.albums.items = vec![AlbumInfo {
      id: Some("al".into()),
      name: "Kygo".into(),
      ..AlbumInfo::default()
    }];
    assert_eq!(
      top_result(&view, " kygo ").unwrap().uri,
      "spotify:artist:a2"
    );
    // No exact artist: an album with the name wins over the first artist.
    view.artists.items.remove(1);
    assert_eq!(top_result(&view, "kygo").unwrap().uri, "spotify:album:al");
    view.albums.items.clear();
    assert_eq!(top_result(&view, "kygo").unwrap().uri, "spotify:artist:a1");
    view.artists.items.clear();
    assert!(top_result(&view, "kygo").is_none());
  }

  #[test]
  fn every_kind_becomes_the_card_the_pages_open() {
    let mut view = view_for("x");
    view.albums.items = vec![AlbumInfo {
      uri: Some("spotify:album:al1".into()),
      name: "Album".into(),
      release_date: Some("2021-05-01".into()),
      ..AlbumInfo::default()
    }];
    view.playlists.items = vec![crate::core::test_helpers::playlist_info(
      "p1", "List", "Someone", false,
    )];
    view.shows.items = vec![ShowInfo {
      id: Some("s1".into()),
      name: "Show".into(),
      publisher: "Pub".into(),
      ..ShowInfo::default()
    }];
    let album = &cards(&view, SearchKind::Album)[0];
    assert_eq!(
      (album.uri.as_str(), album.sub.as_str()),
      ("spotify:album:al1", "2021")
    );
    assert!(
      matches!(Pick::page(album), Some(crate::egui_ui::nav::Page::Album(t)) if t.id == "al1")
    );
    let list = &cards(&view, SearchKind::Playlist)[0];
    assert_eq!(list.sub, "By Someone");
    assert!(
      matches!(Pick::page(list), Some(crate::egui_ui::nav::Page::Playlist(t)) if t.id == "spotify:playlist:p1")
    );
    let show = &cards(&view, SearchKind::Show)[0];
    assert!(
      matches!(Pick::page(show), Some(crate::egui_ui::nav::Page::Podcast(t)) if t.id == "s1")
    );
    assert!(cards(&view, SearchKind::Track).is_empty());
  }

  #[test]
  fn the_songs_view_plays_as_listed_and_carries_the_search_menu() {
    let mut view = view_for("x");
    view.tracks = HitList {
      items: (0..8)
        .map(|n| demo::track(&format!("S{n}"), "A", n))
        .collect(),
      total: 80,
      more: true,
      ..HitList::default()
    };
    let songs = songs_view(&view, "x", 5);
    assert_eq!(
      (songs.tracks.len(), songs.total, songs.has_more),
      (5, 80, true)
    );
    assert!(songs.from_search);
    let (_, place) = table::menu_of(&songs, 0, false).unwrap();
    assert!(matches!(place, crate::egui_ui::menu::Place::Search));
  }

  #[test]
  fn a_page_state_starts_over_for_another_query() {
    let mut state = State::default();
    state.sync("a");
    state.tab = Tab::Albums;
    state.asked.insert((SearchKind::Album, 0));
    state.sync("a");
    assert_eq!(state.tab, Tab::Albums);
    state.sync("b");
    assert_eq!((state.tab, state.asked.len()), (Tab::All, 0));
  }
}
