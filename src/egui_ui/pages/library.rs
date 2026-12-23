//! The Library page (the mock's `renderLibrary`): a section switch (playlists, albums, artists,
//! podcasts, liked songs), a filter and a sort, and the section's cards. Playlist folders open
//! inside the page. The lists the engine pages (albums, artists, podcasts) are read whole in the
//! background once their section is on screen.

use super::card::{self, Grid, Tile};
use super::home::push_pick;
use super::library_order::{self, Dragged, Spot};
use super::name_dialog::{Answer, NameDialog};
use super::{quiet, Pick, SIDE};
use crate::core::action::{Action, ListTarget};
use crate::egui_ui::cache::Covers;
use crate::egui_ui::link::Command;
use crate::egui_ui::model::{Card, CardKind, LibraryView, Node, Snapshot};
use crate::egui_ui::settings::LocalSwitches;
use crate::egui_ui::style::Palette;
use crate::egui_ui::widgets::Icon;
use crate::egui_ui::widgets::{dnd, prefs};
use eframe::egui::{self, Align, Id, Layout, Margin, RichText, ScrollArea, Ui};
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Section {
  #[default]
  Playlists,
  Albums,
  Artists,
  Podcasts,
  Liked,
}

impl Section {
  const ALL: [Section; 5] = [
    Section::Playlists,
    Section::Albums,
    Section::Artists,
    Section::Podcasts,
    Section::Liked,
  ];

  fn label(self) -> &'static str {
    match self {
      Section::Playlists => "Playlists",
      Section::Albums => "Albums",
      Section::Artists => "Artists",
      Section::Podcasts => "Podcasts",
      Section::Liked => "Liked songs",
    }
  }

  /// The engine's list this section pages through, with whether more of it exists.
  fn more(self, library: &LibraryView) -> Option<(ListTarget, bool)> {
    match self {
      Section::Albums => Some((ListTarget::SavedAlbums, library.albums_more)),
      Section::Artists => Some((ListTarget::SavedArtists, library.artists_more)),
      Section::Podcasts => Some((ListTarget::SavedShows, library.podcasts_more)),
      Section::Playlists | Section::Liked => None,
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sort {
  /// The engine's order: pinned first, then the sidebar's.
  #[default]
  Library,
  /// The rootlist's own order, drawn from `LibraryView::custom` (no pinned lifting, no sidebar
  /// sort); only "Folders first" still leads each level with its folders. The one order whose
  /// cards can be dragged into a new place. Playlists only.
  Custom,
  Name,
  /// The playlists played most recently first (only the playlists section has it).
  Recent,
}

/// The sidebar's own sort, used when it does not follow the Library page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SidebarSort {
  /// The playlist played most recently first (`now/rail.rs:own_level`); Liked Songs stays first.
  #[default]
  LastListened,
  Name,
  /// The rootlist's own order, draggable.
  Custom,
}

/// The sidebar's settings (Preferences > Library > Sidebar): follow the Library page, or use
/// its own sort, pins and folders-first. The own values are kept while it follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sidebar {
  pub follow: bool,
  pub sort: SidebarSort,
  pub pinned_first: bool,
  pub folders_first: bool,
}

impl Default for Sidebar {
  fn default() -> Self {
    Sidebar {
      follow: true,
      sort: SidebarSort::LastListened,
      pinned_first: true,
      folders_first: false,
    }
  }
}

/// How one level of the sidebar is ranked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ranking {
  /// [`arrange`] with this sort (the Library page's, or the sidebar's own Custom order).
  Page(Sort),
  LastListened,
  Name,
}

/// What the sidebar draws, from the switch, the Library page's [`Order`] and its own values: the
/// one place that decides, so the list, the drag and the notice cannot disagree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SidebarOrder {
  pub ranking: Ranking,
  /// Pinned playlists lead (read by Last listened and Name; the Library order has its own).
  pub pinned_first: bool,
  pub folders_first: bool,
  /// Following the Library page.
  pub follows: bool,
}

impl SidebarOrder {
  /// The rootlist's own order, the only one whose rows can be dragged.
  pub fn custom(&self) -> bool {
    self.ranking == Ranking::Page(Sort::Custom)
  }
}

impl Sidebar {
  pub fn resolve(&self, page: Order) -> SidebarOrder {
    if self.follow {
      return SidebarOrder {
        ranking: Ranking::Page(page.sort),
        pinned_first: true,
        folders_first: page.folders_first,
        follows: true,
      };
    }
    SidebarOrder {
      ranking: match self.sort {
        SidebarSort::LastListened => Ranking::LastListened,
        SidebarSort::Name => Ranking::Name,
        SidebarSort::Custom => Ranking::Page(Sort::Custom),
      },
      pinned_first: self.pinned_first,
      folders_first: self.folders_first,
      follows: false,
    }
  }
}

/// How the cards of a level are ordered: the sort, and whether folders lead whatever it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Order {
  pub sort: Sort,
  /// Folders first, alphabetical, whatever the sort; off, they sort among the rest.
  pub folders_first: bool,
}

impl Order {
  /// The engine's own order, folders where the rootlist has them.
  #[cfg(test)]
  pub const ENGINE: Order = Order {
    sort: Sort::Library,
    folders_first: false,
  };
}

/// Points of room above the first row of cards for their hover lift.
const LIFT_ROOM: i8 = 4;

/// What the page remembers between frames.
pub struct State {
  pub section: Section,
  filter: String,
  sort: Sort,
  /// "Folders first" (on by default); the window seeds it from the settings and saves a change.
  pub folders_first: bool,
  /// How the sidebar is ordered; the window copies it from the settings.
  pub tab: Sidebar,
  /// The Local files switches; the window copies them from the settings. The Local files tile is
  /// there only with "Use local files" on.
  pub local: LocalSwitches,
  /// The folders opened, outermost first (their URIs).
  folders: Vec<String>,
  /// The folders the history last knew about: what `follow` and `changed` compare with.
  synced: Vec<String>,
  /// The section whose remaining pages were last asked for, and when.
  asked: Option<(Section, f64)>,
  /// The "New playlist" dialog while it is open.
  naming: Option<NameDialog>,
  /// The playlist just asked for: opened as soon as the engine lists it.
  created: Option<Created>,
}

/// A playlist asked for by name: the lists known before it, to tell it from the older ones.
struct Created {
  name: String,
  before: HashSet<String>,
  asked_at: f64,
}

/// How long the new playlist is waited for before the page stops looking for it.
const CREATED_WAIT: f64 = 30.0;

/// The card of the playlist `created` asked for once the library lists it: the first playlist
/// with that name that was not there before.
fn created_card<'a>(library: &'a LibraryView, created: &Created) -> Option<&'a Card> {
  library
    .playlist_cards()
    .into_iter()
    .find(|card| card.name == created.name && !created.before.contains(&card.uri))
}

impl Default for State {
  fn default() -> Self {
    State {
      section: Section::default(),
      filter: String::new(),
      sort: Sort::default(),
      folders_first: true,
      tab: Sidebar::default(),
      local: LocalSwitches::default(),
      folders: Vec::new(),
      synced: Vec::new(),
      asked: None,
      naming: None,
      created: None,
    }
  }
}

impl State {
  /// The Local files tile is in the grid: the feature is on (it is off by default, and then the
  /// Library is what it was before the feature), at the top level of the Playlists section. A
  /// filter keeps it only when it matches the name (`local_tile`).
  pub fn shows_local_tile(&self) -> bool {
    self.local.enabled && shows_local_tile(self.section, &self.folders)
  }

  /// Starts the page in the remembered sort (the window seeds it once, from the settings).
  pub fn seed_sort(&mut self, sort: Sort) {
    self.sort = sort;
  }

  /// The sort and "Folders first" the page shows its cards in. The sidebar follows them while
  /// "Same order as the Library page" is on (see [`Sidebar::resolve`]).
  pub fn order(&self) -> Order {
    Order {
      sort: self.sort,
      folders_first: self.folders_first,
    }
  }

  /// Before the page draws: when the history moved to another step (Back, Forward) the page
  /// shows that step's folders.
  pub fn follow(&mut self, step: &[String]) {
    if self.synced != step {
      self.folders = step.to_vec();
      self.synced = step.to_vec();
    }
  }

  /// After the page drew: the folders to record as a history step when the page entered, left
  /// or cleared one.
  pub fn changed(&mut self) -> Option<Vec<String>> {
    (self.folders != self.synced).then(|| {
      self.synced = self.folders.clone();
      self.folders.clone()
    })
  }

  /// The Library's main page: the playlists section at its top level, no filter.
  pub fn go_to_root(&mut self) {
    self.section = Section::Playlists;
    self.filter.clear();
    self.folders.clear();
    self.naming = None;
  }
}

/// The cards a section shows: the folder level that is open (or, while filtering, every playlist
/// of every folder), filtered by name and line, then ordered by [`arrange`].
pub fn visible<'a>(
  library: &'a LibraryView,
  section: Section,
  folders: &[String],
  filter: &str,
  order: Order,
) -> Vec<&'a Card> {
  let filter = filter.trim().to_lowercase();
  let mut cards: Vec<&Card> = match section {
    Section::Playlists if filter.is_empty() => {
      level(library.tree(order.sort == Sort::Custom), folders)
        .iter()
        .map(|node| &node.card)
        .collect()
    }
    Section::Playlists => LibraryView::playlist_cards_of(library.tree(order.sort == Sort::Custom)),
    Section::Albums => library.albums.iter().collect(),
    Section::Artists => library.artists.iter().collect(),
    Section::Podcasts => library.podcasts.iter().collect(),
    Section::Liked => Vec::new(),
  };
  if !filter.is_empty() {
    cards.retain(|card| {
      card.name.to_lowercase().contains(&filter) || card.sub.to_lowercase().contains(&filter)
    });
  }
  // Albums, artists and podcasts have no play times here.
  let sort = if section == Section::Playlists || !matches!(order.sort, Sort::Recent | Sort::Custom)
  {
    order.sort
  } else {
    Sort::Library
  };
  arrange(cards, Order { sort, ..order }, &library.played)
}

/// The order of one level: folders first and alphabetical (when `folders_first`), then the
/// pinned playlists, then the rest; the chosen sort orders each of the last two groups on its
/// own. Custom order keeps the level as given; with `folders_first` its folders lead, each group
/// in the given order. `played` maps a playlist URI to when it was last played here (seconds).
pub fn arrange<'a>(
  mut cards: Vec<&'a Card>,
  order: Order,
  played: &std::collections::HashMap<String, u64>,
) -> Vec<&'a Card> {
  use std::cmp::Reverse;
  // Stable: with the engine's order every key but the group ties.
  cards.sort_by_cached_key(|card| {
    if order.sort == Sort::Custom {
      // The rootlist's own order; only the folders may lead (stable, so each group keeps it).
      let lead = order.folders_first && card.kind == CardKind::Folder;
      return (u8::from(!lead), Reverse(0u64), String::new());
    }
    let folder = card.kind == CardKind::Folder;
    let name = card.name.to_lowercase();
    if folder && order.folders_first {
      return (0u8, Reverse(0u64), name);
    }
    let group = if card.pinned && !folder { 1 } else { 2 };
    match order.sort {
      Sort::Library | Sort::Custom => (group, Reverse(0), String::new()),
      Sort::Name => (group, Reverse(0), name),
      Sort::Recent => (
        group,
        Reverse(played.get(&card.uri).copied().unwrap_or(0)),
        name,
      ),
    }
  });
  cards
}

/// The nodes of the folder `path` leads to (the root for an empty path or one that no longer
/// exists after a refresh).
fn level<'a>(nodes: &'a [Node], path: &[String]) -> &'a [Node] {
  let Some((first, rest)) = path.split_first() else {
    return nodes;
  };
  match nodes.iter().find(|node| node.card.uri == *first) {
    Some(folder) => level(&folder.children, rest),
    None => nodes,
  }
}

fn folder_name<'a>(nodes: &'a [Node], path: &[String]) -> Option<&'a str> {
  let (first, rest) = path.split_first()?;
  let folder = nodes.iter().find(|node| node.card.uri == *first)?;
  if rest.is_empty() {
    Some(&folder.card.name)
  } else {
    folder_name(&folder.children, rest)
  }
}

/// How often the rest of a list is asked for while it is not whole. The engine reads it to its
/// end after one request and ignores more while it does; asking again only matters after a failed
/// read, or when the list was started over.
const REST_EVERY: f64 = 5.0;

/// The request for the rest of the section on screen, while the engine has not read it whole.
/// *Why not page by page as the grid scrolls:* the filter and the Name sort work on the whole
/// list, and answered wrongly for what was not scrolled to yet.
fn rest_of(
  section: Section,
  library: &LibraryView,
  now: f64,
  asked: &mut Option<(Section, f64)>,
) -> Option<Command> {
  let (target, more) = section.more(library)?;
  let due = asked.is_none_or(|(held, at)| held != section || now - at >= REST_EVERY);
  if !more || !due {
    return None;
  }
  *asked = Some((section, now));
  Some(Command::act(Action::LoadMore(target)))
}

pub fn show(
  ui: &mut Ui,
  view: &Snapshot,
  state: &mut State,
  covers: &Covers,
  palette: &Palette,
  picks: &mut Vec<Pick>,
  commands: &mut Vec<Command>,
) {
  let library = &view.library;
  naming(ui.ctx(), palette, library, state, commands);
  if let Some(created) = &state.created {
    let waited = ui.input(|input| input.time) - created.asked_at;
    if let Some(card) = created_card(library, created) {
      picks.push(Pick::Open(card.clone()));
      state.created = None;
    } else if waited > CREATED_WAIT {
      state.created = None;
    }
  }
  // Read before anything is drawn: a row that overflows widens the ui and its `available_width`.
  let page_width = ui.available_width();
  // The mock's switcher sits 2 points higher than the page gap alone puts it; the grid stays put.
  ui.add_space(-2.0);
  egui::Frame::new()
    .inner_margin(Margin {
      left: SIDE,
      right: SIDE,
      top: 0,
      bottom: 0,
    })
    .show(ui, |ui| bar(ui, palette, state, commands));
  ui.add_space(19.0);
  if state.section == Section::Liked {
    egui::Frame::new()
      .inner_margin(Margin::symmetric(SIDE, 0))
      .show(ui, |ui| liked(ui, palette, covers, library, picks));
    return;
  }
  let now = ui.input(|input| input.time);
  if let Some(rest) = rest_of(state.section, library, now, &mut state.asked) {
    commands.push(rest);
    // A still window asks again too.
    ui.ctx()
      .request_repaint_after(std::time::Duration::from_secs_f64(REST_EVERY));
  }
  let mut cards = visible(
    library,
    state.section,
    &state.folders,
    &state.filter,
    state.order(),
  );
  // The Local files tile is put in last, so nothing but this grid ever sees it.
  let local_card =
    (state.shows_local_tile() && local_matches(&state.filter)).then(|| local_card(view));
  let local_at = local_card
    .as_ref()
    .map(|card| place_local(&mut cards, card, state.order()));
  let in_folder = state.section == Section::Playlists
    && state.filter.trim().is_empty()
    && !state.folders.is_empty();
  if in_folder {
    egui::Frame::new()
      .inner_margin(Margin::symmetric(SIDE, 0))
      .show(ui, |ui| {
        let name = folder_name(&library.playlists, &state.folders).unwrap_or("Folder");
        ui.horizontal(|ui| {
          if ui
            .link(RichText::new("‹ Playlists").font(crate::egui_ui::style::regular(13.0)))
            .clicked()
          {
            state.folders.pop();
          }
          quiet(ui, palette, &format!("·  {name}"));
        });
        ui.add_space(10.0);
      });
  }
  if cards.is_empty() {
    egui::Frame::new()
      .inner_margin(Margin::symmetric(SIDE, 0))
      .show(ui, |ui| {
        quiet(ui, palette, &empty_text(state, library));
      });
    return;
  }
  // Rows are a fixed height, so a library of thousands only builds what is on screen.
  let spacing = ui.spacing().scroll.allocated_width();
  let grid = Grid::new(grid_width(page_width, spacing), Tile::Grid);
  let rows = grid.rows(cards.len());
  let mut opened_folder = None;
  // Custom order: the cards can be dragged into a new place (see `library_order`).
  let can_drag = state.section == Section::Playlists && state.filter.trim().is_empty();
  let reorder = can_drag && state.sort == Sort::Custom && library.has_custom();
  // The rootlist code never sees the Local files tile: its uri and its place are left out.
  let uris: Vec<String> = cards
    .iter()
    .enumerate()
    .filter(|(index, _)| Some(*index) != local_at)
    .map(|(_, card)| card.uri.clone())
    .collect();
  let level_uri = state.folders.last().cloned();
  let dragged = reorder
    .then(|| egui::DragAndDrop::payload::<Dragged>(ui.ctx()))
    .flatten();
  let pointer = ui.input(|input| input.pointer.latest_pos());
  let mut hot: Hot = None;
  // The tiles drawn this frame: the insertion line may belong to one the pointer is not over.
  let mut rects: std::collections::HashMap<usize, egui::Rect> = std::collections::HashMap::new();
  let mut area = ScrollArea::vertical()
    .id_salt(("library-scroll", state.section.label()))
    .auto_shrink([false, false]);
  let scrolled_top = super::take_scroll_top(ui.ctx());
  if scrolled_top {
    area = area.vertical_scroll_offset(0.0);
  }
  let ctx = ui.ctx().clone();
  let tween = Id::unique(("library-scroll-tween", state.section.label()));
  let area = if scrolled_top {
    area
  } else {
    crate::egui_ui::pagescroll::pre(&ctx, tween, area)
  };
  let shown = area.show_rows(ui, grid.row_height(), rows, |ui, range| {
    ui.spacing_mut().item_spacing.y = 0.0;
    egui::Frame::new()
      .inner_margin(Margin {
        left: SIDE,
        right: SIDE,
        // Room for the hover lift of a first-row card (and its shadow), which the scroll area's
        // top edge would cut off.
        top: LIFT_ROOM,
        bottom: 0,
      })
      .show(ui, |ui| {
        for row in range.clone() {
          grid.row(ui, row, cards.len(), |ui, index| {
            let card = cards[index];
            let is_local = Some(index) == local_at;
            let takes = !is_local
              && card.kind == CardKind::Playlist
              && dnd::accepts(&library.editable, &card.uri);
            let out = card::tile(ui, palette, covers, card, grid.width, Tile::Grid, takes);
            if out.dropped {
              if let Some(tracks) = dnd::payload(ui.ctx()) {
                commands.extend(dnd::add_checked(ui.ctx(), &tracks, &card.uri, &card.name));
              }
            }
            if let Some(rect) = out.rect {
              rects.insert(index, rect);
            }
            if out.drag_started && can_drag && !is_local && card.kind != CardKind::Album {
              if reorder && library.unlisted.contains(&card.uri) {
                commands.push(Command::Notice(Box::new(crate::egui_ui::toast::Notice {
                  text: UNLISTED_NOTICE.to_owned(),
                  action: None,
                })));
              } else if reorder {
                egui::DragAndDrop::set_payload(
                  ui.ctx(),
                  Dragged {
                    uri: card.uri.clone(),
                    name: card.name.clone(),
                  },
                );
              } else if state.sort != Sort::Custom {
                // (In Custom order with a stale cache nothing happens: the tree is not there yet.)
                commands.push(Command::Notice(Box::new(crate::egui_ui::toast::Notice {
                  text: "Switch to Custom order to rearrange".to_owned(),
                  action: None,
                })));
              }
            }
            if let (Some(_), Some(at), Some(rect), false) = (&dragged, pointer, out.rect, is_local)
            {
              let folder = card.kind == CardKind::Folder;
              if let Some(spot) = library_order::spot(rect, at, index, folder) {
                hot = Some((without_local(spot, local_at), index, rect));
              }
            }
            if card.kind == CardKind::Folder && out.open {
              opened_folder = Some(card.uri.clone());
            } else {
              push_pick(out, card, picks);
            }
          });
        }
      });
  });
  // PageUp / PageDown / Home / End move the grid; its rows are not snapped (cards, not a table).
  let offset = shown.state.clamped_offset().y;
  let max = (shown.content_size.y - shown.inner_rect.height()).max(0.0);
  crate::egui_ui::pagescroll::after(
    &ctx,
    crate::egui_ui::pagescroll::Spec {
      key: tween,
      page: true,
      grid: None,
    },
    shown.inner_rect,
    offset,
    max,
  );
  if let Some(folder) = opened_folder {
    state.folders.push(folder);
  }
  if let Some(item) = dragged {
    let rules = library_order::Rules::of(library, state.folders_first);
    drag_feedback(
      ui,
      palette,
      &item,
      (hot, &rects),
      (&uris, &rules, local_at),
      level_uri.as_deref(),
      commands,
    );
  }
}

/// The spot under the pointer, the tile it is over and that tile's place.
type Hot = Option<(Spot, usize, egui::Rect)>;

/// The tile the insertion line of gap `gap` is drawn against, and whether on its left edge
/// (else its right one): the tile before the gap, else the one after it, else (neither is on
/// screen) the tile under the pointer.
fn gap_anchor(
  gap: usize,
  rects: &std::collections::HashMap<usize, egui::Rect>,
  hovered: usize,
  hovered_rect: egui::Rect,
) -> (egui::Rect, bool) {
  if let Some(rect) = gap.checked_sub(1).and_then(|before| rects.get(&before)) {
    return (*rect, false);
  }
  if let Some(rect) = rects.get(&gap) {
    return (*rect, true);
  }
  (hovered_rect, gap <= hovered)
}

/// A spot in the drawn cards, as the same spot among the cards without the Local files tile
/// (`at` its place): both gaps beside the tile are one gap, so the rootlist code sees what it
/// would see without the tile.
fn without_local(spot: Spot, at: Option<usize>) -> Spot {
  match (spot, at) {
    (Spot::Gap(n), Some(at)) if n > at => Spot::Gap(n - 1),
    (Spot::Into(n), Some(at)) if n > at => Spot::Into(n - 1),
    _ => spot,
  }
}

/// The inverse of [`without_local`], to draw a planned spot among the drawn cards.
fn with_local(spot: Spot, at: Option<usize>) -> Spot {
  match (spot, at) {
    (Spot::Gap(n), Some(at)) if n > at => Spot::Gap(n + 1),
    (Spot::Into(n), Some(at)) if n >= at => Spot::Into(n + 1),
    _ => spot,
  }
}

/// The toast for a drag of a playlist the rootlist does not list.
pub const UNLISTED_NOTICE: &str =
  "This playlist is not in your Spotify library list, so it cannot be moved";

/// While a card is dragged: the insertion line or the folder highlight at the hot spot, the
/// label at the pointer, and on release the move.
fn drag_feedback(
  ui: &mut Ui,
  palette: &Palette,
  item: &Dragged,
  (hot, rects): (Hot, &std::collections::HashMap<usize, egui::Rect>),
  (uris, rules, local_at): (&[String], &library_order::Rules, Option<usize>),
  level: Option<&str>,
  commands: &mut Vec<Command>,
) {
  let ctx = ui.ctx().clone();
  let target = hot.and_then(|(spot, index, rect)| {
    library_order::plan(uris, &item.uri, spot, level, rules).map(|mut moved| {
      moved.spot = with_local(moved.spot, local_at);
      (index, rect, moved)
    })
  });
  if let Some((index, rect, moved)) = &target {
    let painter = ui.painter();
    match moved.spot {
      Spot::Into(_) => {
        painter.rect_stroke(
          rect.shrink(2.0),
          12.0,
          egui::Stroke::new(2.0, palette.accent),
          egui::StrokeKind::Inside,
        );
      }
      Spot::Gap(n) => {
        // The line sits at the gap's own neighbour (the pointer may be over the other group).
        let (rect, left) = gap_anchor(n, rects, *index, *rect);
        let x = if left {
          rect.left() - 7.0
        } else {
          rect.right() + 7.0
        };
        painter.line_segment(
          [
            egui::pos2(x, rect.top()),
            egui::pos2(x, rect.top() + rect.width()),
          ],
          egui::Stroke::new(3.0, palette.accent),
        );
      }
    }
  }
  if let Some(at) = ctx.input(|input| input.pointer.latest_pos()) {
    egui::Area::new(Id::unique("library-drag-ghost"))
      .order(egui::Order::Tooltip)
      .fixed_pos(at + egui::vec2(14.0, 14.0))
      .interactable(false)
      .show(&ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
          ui.label(RichText::new(&item.name).font(crate::egui_ui::style::semibold(13.0)));
        });
      });
  }
  if ctx.input(|input| input.pointer.any_released()) {
    if let Some((_, _, moved)) = target {
      commands.push(library_order::command(&item.uri, moved.before, moved.into));
    }
    egui::DragAndDrop::clear_payload(&ctx);
  }
  ctx.request_repaint();
}

/// The width the card grid may fill: the page less its side gutters and the scroll bar's room.
fn grid_width(page_width: f32, scroll_bar: f32) -> f32 {
  page_width - 2.0 * f32::from(SIDE) - scroll_bar
}

/// The section switch, the filter and the sort.
fn bar(ui: &mut Ui, palette: &Palette, state: &mut State, commands: &mut Vec<Command>) {
  let mut second_row = false;
  let row_width = ui.available_width();
  ui.horizontal_wrapped(|ui| {
    ui.spacing_mut().item_spacing = egui::vec2(10.0, 8.0);
    let options: Vec<(String, String)> = Section::ALL
      .iter()
      .map(|section| (section.label().to_owned(), section.label().to_owned()))
      .collect();
    if let Some(picked) = prefs::segmented_within(
      ui,
      palette,
      &options,
      state.section.label(),
      true,
      Id::unique("library-section"),
      row_width,
    ) {
      if let Some(section) = Section::ALL.iter().find(|s| s.label() == picked) {
        state.section = *section;
        state.filter.clear();
        state.folders.clear();
        state.naming = None;
      }
    }
    if state.section == Section::Playlists {
      new_playlist(ui, palette, state);
    }
    if state.section != Section::Liked {
      // `.spacer{flex:1}`: filter and sort go to the right edge when they fit on the row.
      let left = ui.available_size_before_wrap().x;
      if left >= FILTER_SORT {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
          sort_select(ui, palette, state, commands);
          filter_field(
            ui,
            palette,
            &mut state.filter,
            "Filter",
            "library-filter",
            None,
          );
        });
      } else {
        second_row = true;
      }
    }
  });
  // A frame cannot wrap inside a wrapping row, so what does not fit beside the switch gets a
  // row of its own below it.
  if second_row {
    ui.add_space(8.0);
    // Wrapping: the filter and the sort share the row only when both fit in it.
    ui.horizontal_wrapped(|ui| {
      ui.spacing_mut().item_spacing = egui::vec2(10.0, 8.0);
      filter_field(
        ui,
        palette,
        &mut state.filter,
        "Filter",
        "library-filter",
        None,
      );
      // The select does not shrink to what is left: it starts a row of its own instead.
      let options = sort_options(state.section, state.folders_first);
      if ui.available_size_before_wrap().x < prefs::select_width(ui, &options) {
        ui.end_row();
      }
      sort_select(ui, palette, state, commands);
    });
  }
}

/// The value of the menu's extra entry: it toggles "Folders first" and is never the sort.
const FOLDERS_FIRST: &str = "folders-first";

/// The sort menu: the sorts the section has, and (for playlists) the "Folders first" switch.
fn sort_options(section: Section, folders_first: bool) -> Vec<(String, String)> {
  let mut options = vec![("library".to_owned(), "Library order".to_owned())];
  if section == Section::Playlists {
    options.push(("custom".to_owned(), "Custom order".to_owned()));
  }
  options.push(("name".to_owned(), "Name".to_owned()));
  if section == Section::Playlists {
    options.push(("recent".to_owned(), "Recently played".to_owned()));
    options.push((
      FOLDERS_FIRST.to_owned(),
      format!(
        "Folders first: {}",
        if folders_first { "on" } else { "off" }
      ),
    ));
  }
  options
}

/// "New playlist": a button that opens the name dialog.
fn new_playlist(ui: &mut Ui, palette: &Palette, state: &mut State) {
  if prefs::pill_button(ui, palette, "New playlist", true, prefs::Pill::Quiet).clicked() {
    state.naming = Some(NameDialog::new(
      "New playlist",
      "Create",
      "Playlist name",
      "",
    ));
  }
}

/// The "New playlist" dialog, when open: a confirmed name makes the playlist and the page then
/// waits for the engine to list it (see [`created_card`]).
fn naming(
  ctx: &egui::Context,
  palette: &Palette,
  library: &LibraryView,
  state: &mut State,
  commands: &mut Vec<Command>,
) {
  let Some(dialog) = state.naming.as_mut() else {
    return;
  };
  match dialog.show(ctx, palette) {
    Answer::Open => {}
    Answer::Cancel => state.naming = None,
    Answer::Confirm(name) => {
      state.naming = None;
      if let Some(command) = super::create_playlist(&name) {
        commands.push(command);
        state.created = Some(Created {
          before: library
            .playlist_cards()
            .into_iter()
            .map(|card| card.uri.clone())
            .collect(),
          name,
          asked_at: ctx.input(|input| input.time),
        });
      }
    }
  }
}

/// The room the filter and the sort need beside the section switch to share its row.
const FILTER_SORT: f32 = 360.0;

/// `.field`: a 34 high pill with a 16 point search icon, a gap of 8 and a 150 wide input.
pub(super) fn filter_field(
  ui: &mut Ui,
  palette: &Palette,
  text: &mut String,
  hint: &str,
  id: &str,
  shortcut: Option<&str>,
) -> egui::Response {
  use crate::egui_ui::style;
  let edit_id = Id::unique(id);
  // `.field:focus-within{border-color:var(--hl)}`
  let focused = ui.memory(|memory| memory.has_focus(edit_id));
  let border = if focused {
    palette.highlight
  } else {
    palette.hairline
  };
  let frame = egui::Frame::new()
    .fill(palette.raised)
    .stroke(egui::Stroke::new(1.0, border))
    .corner_radius(egui::CornerRadius::same(99))
    .inner_margin(egui::Margin::symmetric(12, 0));
  // The pill is the mock's width: 12 + icon 16 + 8 + input 150 (+ 8 + the chip) + 12.
  let width = if shortcut.is_some() { 258.0 } else { 204.0 };
  ui.allocate_ui_with_layout(
    egui::vec2(width, 34.0),
    Layout::left_to_right(Align::Center),
    |ui| {
      frame
        .show(ui, |ui| {
          ui.set_height(32.0);
          ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let (rect, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
            Icon::Search.paint(ui.painter(), rect, palette.text_2);
            let edit = ui.add(
              egui::TextEdit::singleline(text)
                .id(edit_id)
                .hint_text(egui::RichText::new(hint).color(palette.text_2))
                .font(style::regular(13.0))
                .text_color(palette.text)
                .frame(egui::Frame::NONE)
                .margin(egui::Margin::ZERO)
                .desired_width(150.0),
            );
            // `kbd`: 600 11px, padding 3 6, radius 5, fill2 and a hairline border; it stays while typing.
            if let Some(keys) = shortcut {
              crate::egui_ui::widgets::kbd(ui, palette, keys);
            }
            edit
          })
          .inner
        })
        .inner
    },
  )
  .inner
}

fn sort_select(ui: &mut Ui, palette: &Palette, state: &mut State, commands: &mut Vec<Command>) {
  {
    let sorts = sort_options(state.section, state.folders_first);
    let current = match state.sort {
      Sort::Name => "name",
      Sort::Custom if state.section == Section::Playlists => "custom",
      Sort::Recent if state.section == Section::Playlists => "recent",
      _ => "library",
    };
    match prefs::select(
      ui,
      palette,
      &sorts,
      current,
      true,
      Id::unique("library-sort"),
    )
    .as_deref()
    {
      // The window sets the state and saves the setting when it runs the command.
      Some(FOLDERS_FIRST) => commands.push(Command::FoldersFirst(!state.folders_first)),
      Some(choice) => {
        state.sort = match choice {
          "name" => Sort::Name,
          "custom" => Sort::Custom,
          "recent" => Sort::Recent,
          _ => Sort::Library,
        };
        // Only the playlists' sort is remembered: the other sections have two sorts of their own.
        if state.section == Section::Playlists {
          commands.push(Command::LibrarySort(state.sort));
        }
      }
      None => {}
    }
  }
}

/// The liked songs: one wide card; the songs themselves are the collection page's.
fn liked(
  ui: &mut Ui,
  palette: &Palette,
  covers: &Covers,
  library: &LibraryView,
  picks: &mut Vec<Pick>,
) {
  let card = Card {
    kind: CardKind::Playlist,
    uri: LIKED_URI.into(),
    name: "Liked Songs".into(),
    sub: crate::egui_ui::catalogue::liked_line(library.liked_total),
    image_url: None,
    pinned: false,
  };
  let width = ui.available_width().min(420.0);
  let out = card::wide(ui, palette, covers, &card, width, Some(Icon::HeartFilled));
  push_pick(out, &card, picks);
}

/// The Local files tile, shaped like a playlist card with the scan's state under its name. It is
/// no playlist of the user's account: `show` puts it into the arranged list last, and the grid's
/// drag, drop and menus leave it out; `Pick::page` turns it into the Local files page.
fn local_card(view: &Snapshot) -> Card {
  Card {
    kind: CardKind::Playlist,
    uri: LOCAL_URI.into(),
    name: LOCAL_NAME.into(),
    sub: view.local.line(),
    image_url: None,
    pinned: false,
  }
}

const LOCAL_NAME: &str = "Local files";

/// Whether a filter keeps the Local files tile: it looks at the name only.
fn local_matches(filter: &str) -> bool {
  LOCAL_NAME
    .to_lowercase()
    .contains(&filter.trim().to_lowercase())
}

/// Whether the page has room for the Local files tile: the top level of the Playlists section.
pub fn shows_local_tile(section: Section, folders: &[String]) -> bool {
  section == Section::Playlists && folders.is_empty()
}

/// Puts the Local files tile into the arranged `cards` and returns its place. By name it sorts
/// among the playlists; in every other order it has no value of its own and is the first playlist
/// after the folders (when they lead) and the pinned ones (every order but Custom, which keeps
/// the rootlist's places). It is never a folder.
fn place_local<'a>(cards: &mut Vec<&'a Card>, local: &'a Card, order: Order) -> usize {
  let folder_lead = |card: &Card| order.folders_first && card.kind == CardKind::Folder;
  let mut at = cards.iter().take_while(|card| folder_lead(card)).count();
  if order.sort != Sort::Custom {
    at += cards[at..]
      .iter()
      .take_while(|card| card.pinned && card.kind != CardKind::Folder)
      .count();
  }
  if order.sort == Sort::Name {
    let name = local.name.to_lowercase();
    at += cards[at..]
      .iter()
      .take_while(|card| card.name.to_lowercase() < name)
      .count();
  }
  cards.insert(at, local);
  at
}

/// A stand-in URI for the Local files card; `Pick::page` turns it into the Local files page.
pub const LOCAL_URI: &str = "local:files";

/// A stand-in URI for the liked songs card; `Pick::page` turns it into the liked songs page.
pub const LIKED_URI: &str = "spotify:collection:tracks";

fn empty_text(state: &State, library: &LibraryView) -> String {
  let filter = state.filter.trim();
  if state.section.more(library).is_some_and(|(_, more)| more) {
    return format!(
      "Still loading your {}.",
      state.section.label().to_lowercase()
    );
  }
  if !filter.is_empty() {
    return format!(
      "Nothing named “{filter}” in {}.",
      state.section.label().to_lowercase()
    );
  }
  let loaded = match state.section {
    Section::Playlists => !library.playlists.is_empty(),
    Section::Albums => !library.albums.is_empty(),
    Section::Artists => !library.artists.is_empty(),
    Section::Podcasts => !library.podcasts.is_empty(),
    Section::Liked => true,
  };
  if loaded {
    "Nothing in this folder.".to_owned()
  } else {
    format!("No {} yet.", state.section.label().to_lowercase())
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::egui_ui::model::CardKind;

  fn card(kind: CardKind, uri: &str, name: &str, pinned: bool) -> Card {
    Card {
      kind,
      uri: uri.into(),
      name: name.into(),
      sub: format!("sub of {name}"),
      image_url: None,
      pinned,
    }
  }

  fn node(card: Card, children: Vec<Node>) -> Node {
    Node { card, children }
  }

  #[test]
  fn the_local_files_tile_needs_the_switch_which_is_off_by_default() {
    let mut state = State::default();
    assert!(!state.local.enabled);
    assert!(!state.shows_local_tile());
    state.local.enabled = true;
    assert!(state.shows_local_tile());
    state.folders = vec!["f".into()];
    assert!(!state.shows_local_tile(), "not inside a folder");
    state.folders.clear();
    state.section = Section::Albums;
    assert!(!state.shows_local_tile(), "only the playlists section");
  }

  #[test]
  fn a_filter_keeps_the_local_files_tile_by_its_name_only() {
    assert!(local_matches(""));
    assert!(local_matches(" LOCAL "));
    assert!(local_matches("files"));
    assert!(!local_matches("songs"), "the scan line is not matched");
  }

  fn placed(sort: Sort, folders_first: bool, with: Vec<Card>) -> Vec<String> {
    let local = card(CardKind::Playlist, LOCAL_URI, "Local files", false);
    let order = Order {
      sort,
      folders_first,
    };
    let mut cards: Vec<&Card> = with.iter().collect();
    // Name sorts the others as `arrange` does.
    cards = arrange(cards, order, &Default::default());
    place_local(&mut cards, &local, order);
    cards.iter().map(|c| c.name.clone()).collect()
  }

  fn local_mix() -> Vec<Card> {
    vec![
      card(CardKind::Playlist, "p1", "Zeta", false),
      card(CardKind::Folder, "f1", "Mixes", false),
      card(CardKind::Playlist, "p2", "Pinned", true),
      card(CardKind::Playlist, "p3", "Alpha", false),
      card(CardKind::Playlist, "p4", "Mango", false),
    ]
  }

  #[test]
  fn the_local_files_tile_sorts_by_name_among_the_playlists() {
    assert_eq!(
      placed(Sort::Name, true, local_mix()),
      ["Mixes", "Pinned", "Alpha", "Local files", "Mango", "Zeta"]
    );
    // Folders mixed in: "Mixes" sorts after "Local files".
    assert_eq!(
      placed(Sort::Name, false, local_mix()),
      ["Pinned", "Alpha", "Local files", "Mango", "Mixes", "Zeta"]
    );
  }

  #[test]
  fn without_a_value_of_its_own_it_is_the_first_playlist_after_the_pinned_ones() {
    // Library order: pinned lead; folders first puts the folder ahead of them.
    assert_eq!(
      placed(Sort::Library, true, local_mix()),
      ["Mixes", "Pinned", "Local files", "Zeta", "Alpha", "Mango"]
    );
    assert_eq!(
      placed(Sort::Recent, false, local_mix()),
      ["Pinned", "Local files", "Alpha", "Mango", "Mixes", "Zeta"]
    );
  }

  #[test]
  fn in_custom_order_it_follows_the_folders_when_they_lead_and_is_else_first() {
    // Custom keeps the rootlist's places: no pin is lifted.
    assert_eq!(
      placed(Sort::Custom, true, local_mix()),
      ["Mixes", "Local files", "Zeta", "Pinned", "Alpha", "Mango"]
    );
    assert_eq!(
      placed(Sort::Custom, false, local_mix()),
      ["Local files", "Zeta", "Mixes", "Pinned", "Alpha", "Mango"]
    );
  }

  #[test]
  fn spots_beside_the_local_tile_map_to_the_same_spot_without_it() {
    // Drawn: a b [local] c d; without it: a b c d.
    let at = Some(2);
    assert_eq!(without_local(Spot::Gap(2), at), Spot::Gap(2));
    assert_eq!(without_local(Spot::Gap(3), at), Spot::Gap(2));
    assert_eq!(without_local(Spot::Gap(5), at), Spot::Gap(4));
    assert_eq!(without_local(Spot::Into(3), at), Spot::Into(2));
    assert_eq!(with_local(Spot::Gap(2), at), Spot::Gap(2));
    assert_eq!(with_local(Spot::Gap(4), at), Spot::Gap(5));
    assert_eq!(with_local(Spot::Into(2), at), Spot::Into(3));
    assert_eq!(without_local(Spot::Gap(3), None), Spot::Gap(3));
  }

  #[test]
  fn a_drop_before_or_after_the_local_tile_plans_as_if_it_were_not_there() {
    let uris: Vec<String> = ["a", "b", "c", "d"].map(String::from).to_vec();
    let rules = library_order::Rules::default();
    let plain = |gap| library_order::plan(&uris, "d", Spot::Gap(gap), None, &rules);
    // Drawn: a b [local] c d. Dropping d before the tile is gap 2; after it is gap 3.
    for drawn in [2, 3] {
      let seen = without_local(Spot::Gap(drawn), Some(2));
      let moved = library_order::plan(&uris, "d", seen, None, &rules);
      assert_eq!(moved, plain(2));
      assert_eq!(moved.unwrap().before.as_deref(), Some("c"));
    }
  }

  #[test]
  fn the_new_playlist_is_the_one_of_its_name_that_was_not_listed_before() {
    let mut view = library();
    let created = Created {
      name: "alpha".into(),
      before: view
        .playlist_cards()
        .iter()
        .map(|c| c.uri.clone())
        .collect(),
      asked_at: 0.0,
    };
    assert!(
      created_card(&view, &created).is_none(),
      "an older playlist of the same name is not it"
    );
    view.playlists.insert(
      0,
      node(card(CardKind::Playlist, "p:new", "alpha", false), vec![]),
    );
    assert_eq!(created_card(&view, &created).unwrap().uri, "p:new");
  }

  fn library() -> LibraryView {
    LibraryView {
      playlists: vec![
        node(card(CardKind::Playlist, "p:zed", "Zed", true), vec![]),
        node(
          card(CardKind::Folder, "f:1", "Road", false),
          vec![
            node(card(CardKind::Playlist, "p:in", "Inside", false), vec![]),
            node(
              card(CardKind::Folder, "f:2", "Deeper", false),
              vec![node(
                card(CardKind::Playlist, "p:deep", "Deep one", false),
                vec![],
              )],
            ),
          ],
        ),
        node(card(CardKind::Playlist, "p:alpha", "alpha", false), vec![]),
      ],
      albums: vec![card(CardKind::Album, "a:1", "Night", false)],
      albums_more: true,
      ..LibraryView::default()
    }
  }

  fn names(cards: &[&Card]) -> Vec<String> {
    cards.iter().map(|c| c.name.clone()).collect()
  }

  #[test]
  fn the_root_shows_playlists_and_folders_in_library_order() {
    let lib = library();
    let cards = visible(&lib, Section::Playlists, &[], "", Order::ENGINE);
    assert_eq!(names(&cards), ["Zed", "Road", "alpha"]);
  }

  #[test]
  fn an_open_folder_shows_its_own_level() {
    let lib = library();
    let path = vec!["f:1".to_owned()];
    assert_eq!(
      names(&visible(&lib, Section::Playlists, &path, "", Order::ENGINE)),
      ["Inside", "Deeper"]
    );
    let deeper = vec!["f:1".to_owned(), "f:2".to_owned()];
    assert_eq!(
      names(&visible(
        &lib,
        Section::Playlists,
        &deeper,
        "",
        Order::ENGINE
      )),
      ["Deep one"]
    );
    // A folder that is gone after a refresh falls back to the root instead of showing nothing.
    let gone = vec!["f:9".to_owned()];
    assert_eq!(
      visible(&lib, Section::Playlists, &gone, "", Order::ENGINE).len(),
      3
    );
    assert_eq!(folder_name(&lib.playlists, &deeper), Some("Deeper"));
  }

  #[test]
  fn filtering_looks_through_every_folder_and_skips_the_folders_themselves() {
    let lib = library();
    let found = visible(&lib, Section::Playlists, &[], "DEEP", Order::ENGINE);
    assert_eq!(names(&found), ["Deep one"]);
    // The filter also matches the quiet line.
    let by_line = visible(
      &lib,
      Section::Playlists,
      &[],
      "sub of inside",
      Order::ENGINE,
    );
    assert_eq!(names(&by_line), ["Inside"]);
  }

  #[test]
  fn sorting_by_name_ignores_case_and_keeps_pinned_first() {
    let lib = library();
    let order = Order {
      sort: Sort::Name,
      folders_first: false,
    };
    let sorted = visible(&lib, Section::Playlists, &[], "", order);
    assert_eq!(names(&sorted), ["Zed", "alpha", "Road"]);
  }

  /// One level with two folders, two pinned and four other playlists, in the engine's order.
  fn mixed() -> Vec<Card> {
    vec![
      card(CardKind::Playlist, "p:pin-z", "Pin Z", true),
      card(CardKind::Playlist, "p:pin-a", "pin a", true),
      card(CardKind::Folder, "f:b", "Bravo", false),
      card(CardKind::Playlist, "p:m", "Mid", false),
      card(CardKind::Playlist, "p:o", "Old", false),
      card(CardKind::Folder, "f:a", "alpha dir", false),
      card(CardKind::Playlist, "p:n", "New", false),
      card(CardKind::Playlist, "p:z", "Zulu", false),
    ]
  }

  fn arranged(order: Order, played: &[(&str, u64)]) -> Vec<String> {
    let cards = mixed();
    let played = played.iter().map(|(u, t)| ((*u).to_owned(), *t)).collect();
    names(&arrange(cards.iter().collect(), order, &played))
  }

  #[test]
  fn folders_come_first_and_alphabetical_whatever_the_sort_then_pinned_then_the_rest() {
    let played = [("p:n", 30), ("p:m", 20), ("p:o", 10), ("p:pin-z", 99)];
    let on = |sort| Order {
      sort,
      folders_first: true,
    };
    // Engine order inside the two groups.
    assert_eq!(
      arranged(on(Sort::Library), &played),
      [
        "alpha dir",
        "Bravo",
        "Pin Z",
        "pin a",
        "Mid",
        "Old",
        "New",
        "Zulu"
      ]
    );
    // By name inside each group, ignoring case.
    assert_eq!(
      arranged(on(Sort::Name), &played),
      [
        "alpha dir",
        "Bravo",
        "pin a",
        "Pin Z",
        "Mid",
        "New",
        "Old",
        "Zulu"
      ]
    );
    // Most recently played first inside each group; the never played ones follow by name.
    assert_eq!(
      arranged(on(Sort::Recent), &played),
      [
        "alpha dir",
        "Bravo",
        "Pin Z",
        "pin a",
        "New",
        "Mid",
        "Old",
        "Zulu"
      ]
    );
  }

  #[test]
  fn with_folders_first_off_the_folders_sort_among_the_rest_but_pinned_stay_first() {
    let off = |sort| Order {
      sort,
      folders_first: false,
    };
    assert_eq!(
      arranged(off(Sort::Library), &[]),
      [
        "Pin Z",
        "pin a",
        "Bravo",
        "Mid",
        "Old",
        "alpha dir",
        "New",
        "Zulu"
      ]
    );
    assert_eq!(
      arranged(off(Sort::Name), &[]),
      [
        "pin a",
        "Pin Z",
        "alpha dir",
        "Bravo",
        "Mid",
        "New",
        "Old",
        "Zulu"
      ]
    );
    // A folder has no play time: it follows the played playlists.
    let played = [("p:z", 5), ("p:m", 4)];
    assert_eq!(
      arranged(off(Sort::Recent), &played),
      [
        "pin a",
        "Pin Z",
        "Zulu",
        "Mid",
        "alpha dir",
        "Bravo",
        "New",
        "Old"
      ]
    );
  }

  #[test]
  fn a_section_without_play_times_ignores_the_recent_sort() {
    let lib = LibraryView {
      albums: vec![
        card(CardKind::Album, "a:2", "Second", false),
        card(CardKind::Album, "a:1", "First", false),
      ],
      ..LibraryView::default()
    };
    let order = Order {
      sort: Sort::Recent,
      folders_first: true,
    };
    let shown = visible(&lib, Section::Albums, &[], "", order);
    assert_eq!(names(&shown), ["Second", "First"]);
  }

  #[test]
  fn the_sort_menu_offers_recently_played_and_the_folders_switch_for_playlists_only() {
    let playlists = sort_options(Section::Playlists, true);
    let ids: Vec<&str> = playlists.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["library", "custom", "name", "recent", FOLDERS_FIRST]);
    assert_eq!(playlists[4].1, "Folders first: on");
    assert_eq!(
      sort_options(Section::Playlists, false)[4].1,
      "Folders first: off"
    );
    assert_eq!(sort_options(Section::Albums, true).len(), 2);
    assert!(State::default().folders_first, "on by default");
  }

  fn custom_cards() -> [Card; 4] {
    let mk = |kind, name: &str, pinned| Card {
      kind,
      uri: name.into(),
      name: name.into(),
      sub: String::new(),
      image_url: None,
      pinned,
    };
    [
      mk(CardKind::Playlist, "b", false),
      mk(CardKind::Folder, "a", false),
      mk(CardKind::Playlist, "c", true),
      mk(CardKind::Folder, "d", false),
    ]
  }

  #[test]
  fn custom_order_keeps_the_rootlists_order_whatever_is_pinned() {
    let cards = custom_cards();
    let custom = Order {
      sort: Sort::Custom,
      folders_first: false,
    };
    let out = arrange(cards.iter().collect(), custom, &Default::default());
    assert_eq!(names(&out), ["b", "a", "c", "d"]);
  }

  #[test]
  fn custom_order_with_folders_first_leads_with_the_folders_each_group_in_its_own_order() {
    let cards = custom_cards();
    let custom = Order {
      sort: Sort::Custom,
      folders_first: true,
    };
    let out = arrange(cards.iter().collect(), custom, &Default::default());
    assert_eq!(names(&out), ["a", "d", "b", "c"]);
  }

  #[test]
  fn custom_order_draws_from_the_rootlist_tree_not_the_sorted_one() {
    let mut lib = library();
    // The sorted tree lifted a pin to the front; the custom tree has the rootlist's own order.
    lib.custom = vec![lib.playlists[2].clone(), lib.playlists[1].clone()];
    let custom = Order {
      sort: Sort::Custom,
      folders_first: false,
    };
    let shown = visible(&lib, Section::Playlists, &[], "", custom);
    assert_eq!(shown.len(), 2);
    assert_eq!(shown[0].uri, lib.playlists[2].card.uri);
    // Any other sort still reads the sorted tree.
    let other = visible(&lib, Section::Playlists, &[], "", Order::ENGINE);
    assert_eq!(other.len(), 3);
  }

  #[test]
  fn the_rest_of_a_section_is_asked_for_when_it_shows_and_again_until_it_is_whole() {
    let mut lib = library();
    let mut asked = None;
    let first = rest_of(Section::Albums, &lib, 1.0, &mut asked);
    let ask = Some(Command::act(Action::LoadMore(ListTarget::SavedAlbums)));
    assert_eq!(first, ask, "no scrolling needed");
    assert_eq!(rest_of(Section::Albums, &lib, 2.0, &mut asked), None);
    // A failed read or a list started over: the same length asks again after a while.
    assert_eq!(rest_of(Section::Albums, &lib, 6.0, &mut asked), ask);
    // Playlists have everything; artists have no more here.
    assert_eq!(rest_of(Section::Playlists, &lib, 20.0, &mut asked), None);
    assert_eq!(rest_of(Section::Artists, &lib, 20.0, &mut asked), None);
    // Another section does not wait for the first one's pause.
    lib.podcasts_more = true;
    assert!(rest_of(Section::Podcasts, &lib, 6.5, &mut asked).is_some());
    lib.albums_more = false;
    assert_eq!(rest_of(Section::Albums, &lib, 20.0, &mut asked), None);
  }

  #[test]
  fn a_filter_miss_in_a_list_that_is_not_whole_does_not_say_it_is_not_there() {
    let mut lib = library();
    let state = State {
      section: Section::Albums,
      filter: "xyz".into(),
      ..State::default()
    };
    assert_eq!(empty_text(&state, &lib), "Still loading your albums.");
    lib.albums_more = false;
    assert_eq!(empty_text(&state, &lib), "Nothing named “xyz” in albums.");
  }

  #[test]
  fn the_empty_text_says_what_the_filter_missed_or_that_the_section_is_empty() {
    let lib = library();
    let mut state = State::default();
    state.filter = "xyz".into();
    assert_eq!(
      empty_text(&state, &lib),
      "Nothing named “xyz” in playlists."
    );
    state.filter.clear();
    state.section = Section::Podcasts;
    assert_eq!(empty_text(&state, &lib), "No podcasts yet.");
  }

  /// Draws the page in a window `width` wide (two frames, the second sees the first's layout)
  /// and gives the right edge of what it drew.
  fn drawn_right_edge(width: f32, section: Section) -> f32 {
    use crate::egui_ui::cache::Covers;
    let ctx = egui::Context::default();
    crate::egui_ui::style::install(&ctx);
    let albums = (0..20)
      .map(|i| {
        card(
          CardKind::Album,
          &format!("u:{i}"),
          &format!("Item {i}"),
          false,
        )
      })
      .collect();
    let view = Snapshot {
      library: std::sync::Arc::new(LibraryView {
        albums,
        ..library()
      }),
      ..Snapshot::default()
    };
    let mut state = State {
      section,
      ..State::default()
    };
    let mut edge = 0.0;
    for _ in 0..2 {
      let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
          egui::Pos2::ZERO,
          egui::vec2(width, 600.0),
        )),
        ..Default::default()
      };
      let mut output = ctx.run_ui(input, |ui| {
        show(
          ui,
          &view,
          &mut state,
          &Covers::off(),
          &Palette::NEUTRAL,
          &mut Vec::new(),
          &mut Vec::new(),
        );
        edge = ui.min_rect().right();
      });
      output.textures_delta.clear();
    }
    edge
  }

  #[test]
  fn the_section_chips_and_the_card_grid_fit_a_360_and_a_420_wide_window() {
    for width in [360.0, 420.0] {
      for section in [Section::Playlists, Section::Albums] {
        let edge = drawn_right_edge(width, section);
        assert!(
          edge <= width + 0.5,
          "{section:?} at {width}: right edge {edge}"
        );
      }
    }
    // The grid is built from the page width less the gutters and the scroll bar.
    assert_eq!(grid_width(360.0, 10.0), 360.0 - 40.0 - 10.0);
  }
}
