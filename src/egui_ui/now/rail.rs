//! The Playlists tab of the left column: the library tree as a compact list. Liked Songs on top,
//! then the rootlist in the Library page's own order ([`arrange`], so the sort and "Folders first"
//! are the page's) while "Same order as the Library page" is on, else in the sidebar's own order
//! ([`Sidebar::resolve`] decides; [`own_level`] ranks Last listened and Name: the newest play
//! first or A to Z, folders and pinned playlists above when asked, never-played ones after in the
//! library's own order). Folders open and close in place. A click opens the playlist's
//! page, a double click plays it, a folder's click opens or closes it, and the playlist that plays
//! is in the accent colour.
//! In the small layout a click plays the playlist at once (there the page would take the window
//! over from the player), see [`click_of`].
//! Virtualised like the other two lists.

use super::lists;
use crate::egui_ui::cache::{Covers, Size};
use crate::egui_ui::link::Command;
use crate::egui_ui::model::{Card, CardKind, LibraryView, Node, Snapshot};
use crate::egui_ui::pages::library_order::{self, Dragged, Spot};
use crate::egui_ui::pages::{arrange, Order, Ranking, Sidebar, SidebarOrder, LIKED_URI};
#[cfg(test)]
use crate::egui_ui::pages::{SidebarSort, Sort};
use crate::egui_ui::style::{self, mix, Palette};
use crate::egui_ui::widgets::{
  dnd, image_menu, menu_took_click, paint_cover, Icon, ROW_HEIGHT as HEIGHT,
};
use eframe::egui::{self, pos2, vec2, Color32, Id, Rect, Sense, Ui};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

/// The toast for a drag the sidebar's order does not allow, naming the real place and setting;
/// `None` when the order is Custom (the drag works).
fn drag_notice(order: &SidebarOrder) -> Option<&'static str> {
  if order.custom() {
    None
  } else if order.follows {
    Some("Sort the Library page by Custom order to rearrange")
  } else {
    Some("Set the sidebar to Custom order (Preferences > Library > Sidebar) to rearrange")
  }
}

const COVER: f32 = 34.0;
const GAP: f32 = 10.0;
const PAD: f32 = 4.0;
/// How far each folder level moves its rows in.
const INDENT: f32 = 14.0;

/// One line of the tab.
#[derive(Debug, Clone, PartialEq)]
pub enum Row<'a> {
  Liked(u32),
  Folder {
    card: &'a Card,
    depth: usize,
    open: bool,
  },
  Playlist {
    card: &'a Card,
    depth: usize,
  },
}

impl Row<'_> {
  /// The URI a row stands for (the liked songs' stand-in URI for the first row).
  pub fn uri(&self) -> &str {
    match self {
      Row::Liked(_) => LIKED_URI,
      Row::Folder { card, .. } | Row::Playlist { card, .. } => &card.uri,
    }
  }
}

/// The rows of the tab: Liked Songs, then each level in the order `tab` resolves to with the
/// Library page's `order` ([`Sidebar::resolve`]), the folders in `open` unfolded in place under
/// their own row.
pub fn rows<'a>(
  library: &'a LibraryView,
  open: &HashSet<String>,
  order: Order,
  tab: Sidebar,
) -> Vec<Row<'a>> {
  let mut out = vec![Row::Liked(library.liked_total)];
  let resolved = tab.resolve(order);
  // Custom order draws from the rootlist's own tree.
  walk(
    library.tree(resolved.custom()),
    0,
    library,
    open,
    resolved,
    &mut out,
  );
  out
}

fn walk<'a>(
  nodes: &'a [Node],
  depth: usize,
  library: &'a LibraryView,
  open: &HashSet<String>,
  resolved: SidebarOrder,
  out: &mut Vec<Row<'a>>,
) {
  let cards = match resolved.ranking {
    Ranking::Page(sort) => arrange(
      nodes.iter().map(|node| &node.card).collect(),
      Order {
        sort,
        folders_first: resolved.folders_first,
      },
      &library.played,
    ),
    Ranking::LastListened | Ranking::Name => own_level(nodes, resolved, &library.played)
      .into_iter()
      .map(|node| &node.card)
      .collect(),
  };
  for card in cards {
    if card.kind != CardKind::Folder {
      out.push(Row::Playlist { card, depth });
      continue;
    }
    let unfolded = open.contains(&card.uri);
    out.push(Row::Folder {
      card,
      depth,
      open: unfolded,
    });
    if let (true, Some(node)) = (unfolded, nodes.iter().find(|n| n.card.uri == card.uri)) {
      walk(&node.children, depth + 1, library, open, resolved, out);
    }
  }
}

/// One level of the sidebar in its own Last listened or Name order. Folders lead when
/// `folders_first`, pinned playlists next when `pinned_first`; then the most recently listened to
/// first, or by name ignoring case. A folder counts as its newest nested playlist
/// ([`last_played`]), so a playlist played from inside a folder brings the folder up. What was
/// never played keeps the library's order (the sort is stable).
///
/// Why: the sidebar is the quick way back to what was playing. It is an option, not the default,
/// because the user wants the contributor's order available while the sidebar follows the Library
/// page out of the box.
fn own_level<'a>(
  nodes: &'a [Node],
  resolved: SidebarOrder,
  played: &HashMap<String, u64>,
) -> Vec<&'a Node> {
  let mut level: Vec<&Node> = nodes.iter().collect();
  level.sort_by_cached_key(|node| {
    let folder = node.card.kind == CardKind::Folder;
    let lead = resolved.folders_first && folder;
    let pinned = resolved.pinned_first && node.card.pinned && !folder;
    let (recent, name) = match resolved.ranking {
      Ranking::Name => (0, node.card.name.to_lowercase()),
      _ => (last_played(node, played), String::new()),
    };
    (!lead, !pinned, Reverse(recent), name)
  });
  level
}

/// When the node was last played (seconds; 0 for never): a folder's is its newest nested
/// playlist's, at any depth (a folder has no play time of its own).
fn last_played(node: &Node, played: &HashMap<String, u64>) -> u64 {
  node
    .children
    .iter()
    .map(|child| last_played(child, played))
    .fold(played.get(&node.card.uri).copied().unwrap_or(0), u64::max)
}

/// Where a row sits among its siblings (the rows of its own folder level): for the drag that
/// rearranges the library.
#[derive(Debug, Clone, PartialEq)]
pub struct Level {
  /// The folder the row is in (`None`: the top level).
  pub parent: Option<String>,
  /// The uris of the level's rows in the order shown (Liked Songs is not one of them).
  pub siblings: Vec<String>,
  /// The row's place among them.
  pub index: usize,
}

fn depth_of(row: &Row) -> usize {
  match row {
    Row::Liked(_) => 0,
    Row::Folder { depth, .. } | Row::Playlist { depth, .. } => *depth,
  }
}

/// The folder row above `rows[at]` that opened its level, if any.
fn folder_of(rows: &[Row], at: usize) -> Option<usize> {
  let depth = depth_of(&rows[at]);
  (0..at).rev().find(|k| depth_of(&rows[*k]) < depth)
}

/// The id of `rows[at]`: its folder, its uri, and which of the folder's rows with that uri it is.
///
/// Why not the uri alone: a playlist can be listed in several open folders, and egui gives the
/// pointer to only one of two rows with the same id. Why not the row number: a drag belongs to an
/// id, and the list can be read again (rows move) while it is under way.
fn row_id(rows: &[Row], at: usize) -> Id {
  let folder = folder_of(rows, at);
  let depth = depth_of(&rows[at]);
  let uri = rows[at].uri();
  let twins = rows[folder.map_or(0, |folder| folder + 1)..at]
    .iter()
    .filter(|row| depth_of(row) == depth && row.uri() == uri)
    .count();
  place_id(folder.map(|folder| rows[folder].uri()), uri, twins)
}

fn place_id(folder: Option<&str>, uri: &str, twins: usize) -> Id {
  Id::unique(("now-playlist-row", folder, uri, twins))
}

impl Level {
  /// The [`row_id`] of the level's row `at`.
  fn id_of(&self, at: usize) -> Option<Id> {
    let uri = self.siblings.get(at)?;
    let twins = self.siblings[..at].iter().filter(|s| *s == uri).count();
    Some(place_id(self.parent.as_deref(), uri, twins))
  }
}

/// The level of `rows[at]`; `None` for Liked Songs and for a row that is not there.
pub fn level_of(rows: &[Row], at: usize) -> Option<Level> {
  let row = rows.get(at)?;
  if matches!(row, Row::Liked(_)) {
    return None;
  }
  let depth = depth_of(row);
  let parent = folder_of(rows, at);
  let first = parent.map_or(1, |p| p + 1);
  let siblings: Vec<String> = rows[first..]
    .iter()
    .take_while(|r| depth_of(r) >= depth)
    .filter(|r| depth_of(r) == depth)
    .map(|r| r.uri().to_owned())
    .collect();
  let index = rows[first..at]
    .iter()
    .filter(|r| depth_of(r) == depth)
    .count();
  Some(Level {
    parent: parent.map(|p| rows[p].uri().to_owned()),
    siblings,
    index,
  })
}

/// The Liked Songs card the first row opens.
fn liked_card() -> Card {
  Card {
    kind: CardKind::Playlist,
    uri: LIKED_URI.into(),
    name: "Liked Songs".into(),
    sub: String::new(),
    image_url: None,
    pinned: false,
  }
}

/// Whether the row is the context that plays (Liked Songs is the `...:collection` context).
pub fn is_playing(row: &Row, context: Option<&str>) -> bool {
  let Some(context) = context else {
    return false;
  };
  match row {
    Row::Liked(_) => context.ends_with(":collection") || context == LIKED_URI,
    Row::Playlist { card, .. } => card.uri == context,
    Row::Folder { .. } => false,
  }
}

/// Draws the tab. Folder clicks change `open`; a playlist's click pushes its card to `opens`;
/// tracks dropped on a playlist the user can edit become `commands`.
#[allow(clippy::too_many_arguments)]
pub fn show(
  ui: &mut Ui,
  view: &Snapshot,
  covers: &Covers,
  palette: &Palette,
  order: Order,
  tab: Sidebar,
  click_plays: bool,
  open: &mut HashSet<String>,
  opens: &mut Vec<Card>,
  commands: &mut Vec<Command>,
) {
  let rows = rows(&view.library, open, order, tab);
  let resolved = tab.resolve(order);
  let context = view.playback.context_uri.as_deref();
  let mut toggled = None;
  // Custom order (the Library page's, followed, or the sidebar's own): a row can be dragged into
  // a new place (the Library page's drag, see `library_order`); in any other order the drag says
  // how to get there. Other orders show no rootlist order, so a drag there could only name wrong
  // neighbours: it moves nothing.
  let reorder = can_reorder(&view.library, &resolved);
  let ctx = ui.ctx().clone();
  let dragged = reorder
    .then(|| egui::DragAndDrop::payload::<Dragged>(&ctx))
    .flatten();
  let pointer = ctx.input(|input| input.pointer.latest_pos());
  let rules = library_order::Rules::of(&view.library, resolved.folders_first);
  let mut hot: Option<(Option<String>, Option<String>)> = None;
  // The insertion line of the last frame: (the row it hugs, on its top edge or its bottom one).
  let hugged: Option<(Id, bool)> = ctx.data(|data| data.get_temp(line_id()));
  let mut next_line: Option<(Id, bool)> = None;
  lists::list(
    ui,
    "now-playlists",
    rows.len(),
    "No playlists yet.",
    palette,
    |ui, i| {
      let Some(row) = rows.get(i) else { return };
      let playing = is_playing(row, context);
      let takes =
        matches!(row, Row::Playlist { .. }) && dnd::accepts(&view.library.editable, row.uri());
      let mut probe = Probe::default();
      let clicked = line(
        ui,
        palette,
        covers,
        (row, row_id(&rows, i)),
        (playing, takes),
        click_plays,
        &mut probe,
      );
      if let Some((id, top)) = &hugged {
        if *id == row_id(&rows, i) {
          paint_line(ui, palette, probe.rect, *top);
        }
      }
      if let Some(level) = level_of(&rows, i) {
        if probe.drag_started {
          if reorder && view.library.unlisted.iter().any(|uri| uri == row.uri()) {
            commands.push(Command::Notice(Box::new(crate::egui_ui::toast::Notice {
              text: crate::egui_ui::pages::UNLISTED_NOTICE.to_owned(),
              action: None,
            })));
          } else if reorder {
            egui::DragAndDrop::set_payload(
              ui.ctx(),
              Dragged {
                uri: row.uri().to_owned(),
                name: match row {
                  Row::Folder { card, .. } | Row::Playlist { card, .. } => card.name.clone(),
                  Row::Liked(_) => String::new(),
                },
              },
            );
          } else if let Some(text) = drag_notice(&resolved) {
            commands.push(Command::Notice(Box::new(crate::egui_ui::toast::Notice {
              text: text.to_owned(),
              action: None,
            })));
          }
        }
        if let (Some(item), Some(at)) = (&dragged, pointer) {
          let folder = matches!(row, Row::Folder { .. });
          let moved =
            library_order::spot_in_column(probe.rect, at, level.index, folder).and_then(|spot| {
              library_order::plan(
                &level.siblings,
                &item.uri,
                spot,
                level.parent.as_deref(),
                &rules,
              )
              .map(|moved| (spot, level.index, moved))
            });
          if let Some((_, index, moved)) = moved {
            // The line follows the clamped gap (see `library_order::plan`), drawn against the
            // hovered row when the gap's own neighbours are not on screen.
            match moved.spot {
              Spot::Into(_) => paint_spot(ui, palette, probe.rect, moved.spot, index),
              Spot::Gap(n) => {
                next_line = match n.checked_sub(1).and_then(|before| level.id_of(before)) {
                  Some(id) => Some((id, false)),
                  None => level.id_of(0).map(|id| (id, true)),
                };
              }
            }
            hot = Some((moved.before, moved.into));
          }
        }
      }
      match clicked {
        Click::Open(card) => opens.push(card),
        Click::Toggle(uri) => toggled = Some(uri),
        Click::Added(sent) => commands.extend(sent),
        Click::Play(card) => {
          // The same command the page's Play button sends; Liked Songs plays once loaded.
          commands.extend(crate::egui_ui::pages::play_pick(&card, view).unwrap_or_default());
        }
        Click::None => {}
      }
    },
  );
  if let Some(uri) = toggled {
    if !open.remove(&uri) {
      open.insert(uri);
    }
  }
  ctx.data_mut(|data| {
    match next_line {
      Some(line) if dragged.is_some() => {
        data.insert_temp(line_id(), line);
      }
      _ => data.remove::<(Id, bool)>(line_id()),
    };
  });
  drag_feedback(&ctx, dragged.as_deref(), hot, commands);
}

fn line_id() -> Id {
  Id::unique("rail-reorder-line")
}

/// The insertion line on the top or the bottom edge of a row.
fn paint_line(ui: &Ui, palette: &Palette, rect: Rect, top: bool) {
  let y = if top { rect.top() } else { rect.bottom() };
  ui.painter().line_segment(
    [pos2(rect.left() + 4.0, y), pos2(rect.right() - 4.0, y)],
    egui::Stroke::new(3.0, palette.accent),
  );
}

/// Where the dragged row would land: a line between two rows, or a ring round a folder.
fn paint_spot(ui: &Ui, palette: &Palette, rect: Rect, spot: Spot, index: usize) {
  match spot {
    Spot::Into(_) => {
      ui.painter().rect_stroke(
        rect.shrink(1.0),
        10.0,
        egui::Stroke::new(2.0, palette.accent),
        egui::StrokeKind::Inside,
      );
    }
    Spot::Gap(n) => {
      let y = if n == index {
        rect.top()
      } else {
        rect.bottom()
      };
      ui.painter().line_segment(
        [pos2(rect.left() + 4.0, y), pos2(rect.right() - 4.0, y)],
        egui::Stroke::new(3.0, palette.accent),
      );
    }
  }
}

/// Whether the sidebar's rows can be dragged into a new place: only while the order in force is
/// Custom (followed or its own), and only once the rootlist's own tree is known.
fn can_reorder(library: &LibraryView, order: &SidebarOrder) -> bool {
  order.custom() && library.has_custom()
}

/// The key of the last frame's drop target: the drag may end on a frame in which the Library
/// page (drawn before or after this list) already cleared the payload, so the move is read from
/// here, not from the payload.
fn last_hot_id() -> Id {
  Id::unique("rail-reorder-hot")
}

/// The label at the pointer while a row is dragged, and on release the move.
fn drag_feedback(
  ctx: &egui::Context,
  dragged: Option<&Dragged>,
  hot: Option<(Option<String>, Option<String>)>,
  commands: &mut Vec<Command>,
) {
  let last: Option<(String, Option<String>, Option<String>)> =
    ctx.data(|data| data.get_temp(last_hot_id()));
  if ctx.input(|input| input.pointer.any_released()) {
    if let Some((uri, before, into)) = last {
      commands.push(library_order::command(&uri, before, into));
    }
    ctx.data_mut(|data| data.remove::<(String, Option<String>, Option<String>)>(last_hot_id()));
    // Only a drag of this list's own rows ends here: the payload of a track drag is the page's
    // to read on the frame of the release (a drop on the open playlist moves its rows).
    if egui::DragAndDrop::has_payload_of_type::<Dragged>(ctx) {
      egui::DragAndDrop::clear_payload(ctx);
    }
    return;
  }
  let Some(item) = dragged else {
    ctx.data_mut(|data| data.remove::<(String, Option<String>, Option<String>)>(last_hot_id()));
    return;
  };
  ctx.data_mut(|data| {
    match hot {
      Some((before, into)) => {
        data.insert_temp(last_hot_id(), (item.uri.clone(), before, into));
      }
      None => data.remove::<(String, Option<String>, Option<String>)>(last_hot_id()),
    };
  });
  if let Some(at) = ctx.input(|input| input.pointer.latest_pos()) {
    egui::Area::new(Id::unique("rail-drag-ghost"))
      .order(egui::Order::Tooltip)
      .fixed_pos(at + vec2(14.0, 14.0))
      .interactable(false)
      .show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
          ui.label(egui::RichText::new(&item.name).font(style::semibold(13.0)));
        });
      });
  }
  ctx.request_repaint();
}

/// What a row tells the list about this frame.
struct Probe {
  rect: Rect,
  drag_started: bool,
}

impl Default for Probe {
  fn default() -> Self {
    Probe {
      rect: Rect::NOTHING,
      drag_started: false,
    }
  }
}

enum Click {
  None,
  /// Tracks were dropped on the row: what adds them.
  Added(Vec<Command>),
  Open(Card),
  /// A double click on a playlist: start it from its beginning.
  Play(Card),
  Toggle(String),
}

fn line(
  ui: &mut Ui,
  palette: &Palette,
  covers: &Covers,
  (row, id): (&Row, Id),
  (playing, takes): (bool, bool),
  click_plays: bool,
  probe: &mut Probe,
) -> Click {
  let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), Sense::hover());
  let sense = if matches!(row, Row::Liked(_)) {
    Sense::click()
  } else {
    Sense::click_and_drag()
  };
  let response = ui.interact(rect, id, sense);
  probe.rect = rect;
  probe.drag_started = response.drag_started();
  let t = ui
    .ctx()
    .animate_bool_with_time(id.with("hover"), response.hovered(), 0.12);
  if t > 0.0 {
    let fill = mix(Color32::TRANSPARENT, palette.raised, t);
    ui.painter().rect_filled(rect, 10.0, fill);
  }
  let (depth, card) = match row {
    Row::Liked(_) => (0, liked_card()),
    Row::Folder { card, depth, .. } | Row::Playlist { card, depth } => (*depth, (*card).clone()),
  };
  let left = rect.left() + PAD + INDENT * depth as f32;
  let tile = Rect::from_min_size(
    pos2(left, rect.center().y - COVER / 2.0),
    vec2(COVER, COVER),
  );
  match row {
    Row::Liked(_) | Row::Folder { .. } => {
      ui.painter().rect_filled(tile, 7.0, palette.raised);
      let icon = if matches!(row, Row::Liked(_)) {
        Icon::HeartFilled
      } else {
        Icon::Folder
      };
      let glyph = Rect::from_center_size(tile.center(), vec2(18.0, 18.0));
      icon.paint(ui.painter(), glyph, palette.text_2);
    }
    Row::Playlist { .. } => {
      paint_cover(
        ui,
        palette,
        covers,
        card.image_url.as_deref(),
        Size::Thumb,
        tile,
        7.0,
      );
      if card.uri.starts_with("spotify:") {
        // The row's own menu: rename, describe, delete, "Open image".
        crate::egui_ui::pages::card_menu::context_menu(&response, palette, &card);
      } else {
        image_menu(ui, palette, tile, card.image_url.as_deref(), &card.name);
      }
    }
  }
  let sub = match row {
    Row::Liked(total) => format!("{total} songs"),
    _ => card.sub.clone(),
  };
  let text_left = tile.right() + GAP;
  let chevron = if matches!(row, Row::Folder { .. }) {
    22.0
  } else {
    0.0
  };
  let width = (rect.right() - PAD - chevron - text_left).max(0.0);
  let name_colour = if playing {
    palette.highlight_text
  } else {
    palette.text
  };
  let mut text = ui.new_child(
    egui::UiBuilder::new()
      .max_rect(Rect::from_min_size(
        pos2(text_left, rect.top()),
        vec2(width, HEIGHT),
      ))
      .layout(egui::Layout::top_down(egui::Align::Min)),
  );
  text.set_clip_rect(rect.intersect(ui.clip_rect()));
  text.spacing_mut().item_spacing.y = 1.0;
  text.add_space(6.0);
  text.add(
    egui::Label::new(
      egui::RichText::new(crate::egui_ui::glyphs::readable(&card.name))
        .font(style::medium(13.3))
        .color(name_colour),
    )
    .truncate()
    .selectable(false),
  );
  if !sub.is_empty() {
    text.add(
      egui::Label::new(
        egui::RichText::new(sub)
          .font(style::regular(11.9))
          .color(palette.text_2),
      )
      .truncate()
      .selectable(false),
    );
  }
  if let Row::Folder { open, .. } = row {
    let icon = if *open { Icon::Down } else { Icon::Forward };
    let glyph = Rect::from_center_size(
      pos2(rect.right() - PAD - 10.0, rect.center().y),
      vec2(14.0, 14.0),
    );
    icon.paint(ui.painter(), glyph, palette.text_2);
  }
  // Tracks dragged over: an editable playlist lights up and takes the drop; a collapsed folder
  // under the drag opens after a moment.
  if let Row::Folder {
    card, open: false, ..
  } = row
  {
    if dnd::dwell(ui.ctx(), &response) {
      return Click::Toggle(card.uri.clone());
    }
  }
  if let dnd::Over::Drop(tracks) = dnd::over(ui, &response, rect, 10.0, palette, takes) {
    let title = match row {
      Row::Folder { card, .. } | Row::Playlist { card, .. } => card.name.as_str(),
      Row::Liked(_) => "Liked Songs",
    };
    return Click::Added(dnd::add_checked(ui.ctx(), &tracks, row.uri(), title));
  }
  if !response.clicked() || menu_took_click(ui.ctx()) {
    return Click::None;
  }
  match click_of(
    matches!(row, Row::Folder { .. }),
    response.double_clicked(),
    click_plays,
  ) {
    Act::Nothing => Click::None,
    Act::Toggle => Click::Toggle(card.uri.clone()),
    Act::Play => Click::Play(card),
    Act::Open => Click::Open(card),
  }
}

/// What a click on a row does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Act {
  Nothing,
  Toggle,
  Play,
  Open,
}

/// The click's meaning. A folder folds or unfolds (the first click of a double click already
/// did: the second is not a toggle back). A playlist opens its page and a double click plays it;
/// with `click_plays` (the small layout) one click plays it and the second click of a double
/// click does nothing more.
///
/// Why: in the small layout this list is on the player screen, and opening a page from there
/// pulled the window over to the content screen; a click that just starts the playlist keeps the
/// player where the user is.
fn click_of(folder: bool, double: bool, click_plays: bool) -> Act {
  match (folder, click_plays, double) {
    (true, _, true) => Act::Nothing,
    (true, _, false) => Act::Toggle,
    (false, true, true) => Act::Nothing,
    (false, true, false) => Act::Play,
    (false, false, true) => Act::Play,
    (false, false, false) => Act::Open,
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::egui_ui::pages::SidebarSort;
  use crate::egui_ui::pages::Sort;

  /// Runs one frame with the primary button released and `set` called inside it; what the
  /// list's drag feedback leaves of the drag payload is read by `read` in the same frame.
  fn release_frame<R>(
    set: impl FnOnce(&egui::Context),
    read: impl FnOnce(&egui::Context) -> R,
  ) -> R {
    let ctx = egui::Context::default();
    let at = egui::pos2(10.0, 10.0);
    let button = |pressed| egui::Event::PointerButton {
      pos: at,
      button: egui::PointerButton::Primary,
      pressed,
      modifiers: egui::Modifiers::NONE,
    };
    for events in [vec![egui::Event::PointerMoved(at)], vec![button(true)]] {
      let input = egui::RawInput {
        events,
        ..Default::default()
      };
      ctx.run_ui(input, |_| {}).textures_delta.clear();
    }
    let input = egui::RawInput {
      events: vec![button(false)],
      ..Default::default()
    };
    let mut out = None;
    let (mut set, mut read) = (Some(set), Some(read));
    let mut output = ctx.run_ui(input, |_| {
      set.take().expect("one frame")(&ctx);
      drag_feedback(&ctx, None, None, &mut Vec::new());
      out = Some(read.take().expect("one frame")(&ctx));
    });
    output.textures_delta.clear();
    out.expect("the frame ran")
  }

  #[test]
  fn a_release_does_not_take_the_payload_of_a_track_drag_from_the_page() {
    // Regression: the list cleared any payload on release, so a row dropped on the open own
    // playlist (a move) found nothing to drop whenever the Playlists tab was showing.
    let kept = release_frame(
      |ctx| {
        egui::DragAndDrop::set_payload(
          ctx,
          crate::egui_ui::widgets::dnd::Tracks::one("u", "t", None),
        )
      },
      |ctx| crate::egui_ui::widgets::dnd::payload(ctx).is_some(),
    );
    assert!(kept);
  }

  #[test]
  fn a_release_ends_the_drag_of_the_lists_own_rows() {
    let kept = release_frame(
      |ctx| {
        egui::DragAndDrop::set_payload(
          ctx,
          Dragged {
            uri: "spotify:playlist:a".into(),
            name: "A".into(),
          },
        )
      },
      |ctx| egui::DragAndDrop::has_payload_of_type::<Dragged>(ctx),
    );
    assert!(!kept);
  }

  #[test]
  fn a_row_knows_its_level_its_siblings_and_its_place_among_them() {
    let library = nested();
    let open: HashSet<String> = library
      .playlists
      .iter()
      .filter(|n| n.card.kind == CardKind::Folder)
      .map(|n| n.card.uri.clone())
      .collect();
    let rows = rows(&library, &open, Order::ENGINE);
    // Liked Songs is not a sibling of anything.
    assert_eq!(level_of(&rows, 0), None);
    assert_eq!(level_of(&rows, 99), None);
    for (at, row) in rows.iter().enumerate().skip(1) {
      let level = level_of(&rows, at).unwrap();
      assert_eq!(level.siblings[level.index], row.uri());
      // Every sibling is a row of the same depth.
      for uri in &level.siblings {
        let depth = |uri: &str| {
          rows
            .iter()
            .find_map(|r| match r {
              Row::Folder { card, depth, .. } | Row::Playlist { card, depth }
                if card.uri == uri =>
              {
                Some(*depth)
              }
              _ => None,
            })
            .unwrap()
        };
        assert_eq!(depth(uri), depth(row.uri()));
      }
      // The top level has no parent, a nested row has its folder.
      let nested_row = !matches!(row, Row::Liked(_))
        && rows.iter().any(|r| match r {
          Row::Folder { card, .. } => level.parent.as_deref() == Some(card.uri.as_str()),
          _ => false,
        });
      assert_eq!(level.parent.is_some(), nested_row);
    }
    // The top level lists the root's rows only, in the order shown.
    let top = level_of(&rows, 1).unwrap();
    assert_eq!(top.parent, None);
    assert_eq!(top.siblings.len(), library.playlists.len());
  }

  #[test]
  fn a_playlist_listed_twice_has_a_row_of_its_own_in_each_place_whatever_else_moves() {
    let card = |uri: &str, kind| Card {
      kind,
      uri: uri.into(),
      name: uri.into(),
      sub: String::new(),
      image_url: None,
      pinned: false,
    };
    let (a, b) = (card("fa", CardKind::Folder), card("fb", CardKind::Folder));
    let (twin, new) = (
      card("twin", CardKind::Playlist),
      card("new", CardKind::Playlist),
    );
    let folder = |card| Row::Folder {
      card,
      depth: 0,
      open: true,
    };
    let playlist = |card, depth| Row::Playlist { card, depth };
    let rows = [
      Row::Liked(1),
      folder(&a),
      playlist(&twin, 1),
      folder(&b),
      playlist(&twin, 1),
      playlist(&twin, 0),
      playlist(&twin, 0),
    ];
    let ids: Vec<Id> = (0..rows.len()).map(|at| row_id(&rows, at)).collect();
    assert_eq!(ids.iter().collect::<HashSet<_>>().len(), rows.len());
    let level = level_of(&rows, 6).unwrap();
    assert_eq!((level.index, level.id_of(3)), (3, Some(ids[6])));
    // The list is read again with a new playlist on top: a drag keeps the row it holds.
    let read_again = [
      Row::Liked(1),
      playlist(&new, 0),
      folder(&a),
      playlist(&new, 1),
      playlist(&twin, 1),
      folder(&b),
      playlist(&twin, 1),
    ];
    assert_eq!(row_id(&read_again, 4), ids[2]);
    assert_eq!(row_id(&read_again, 6), ids[4]);
  }

  #[test]
  fn a_click_opens_in_the_normal_layout_and_plays_in_the_small_one() {
    assert_eq!(click_of(false, false, false), Act::Open);
    assert_eq!(click_of(false, true, false), Act::Play);
    assert_eq!(click_of(false, false, true), Act::Play);
    assert_eq!(click_of(false, true, true), Act::Nothing, "no second start");
    assert_eq!(click_of(true, false, false), Act::Toggle);
    assert_eq!(
      click_of(true, false, true),
      Act::Toggle,
      "folders still fold"
    );
    assert_eq!(click_of(true, true, true), Act::Nothing);
  }

  fn card(kind: CardKind, uri: &str, name: &str, pinned: bool) -> Card {
    Card {
      kind,
      uri: uri.into(),
      name: name.into(),
      sub: String::new(),
      image_url: None,
      pinned,
    }
  }

  fn node(kind: CardKind, uri: &str, name: &str, children: Vec<Node>) -> Node {
    Node {
      card: card(kind, uri, name, false),
      children,
    }
  }

  fn nested() -> LibraryView {
    LibraryView {
      liked_total: 12,
      playlists: vec![
        node(CardKind::Playlist, "p:zed", "Zed", vec![]),
        node(
          CardKind::Folder,
          "f:work",
          "Work",
          vec![
            node(CardKind::Playlist, "p:b", "Bravo", vec![]),
            node(
              CardKind::Folder,
              "f:deep",
              "Deep",
              vec![node(CardKind::Playlist, "p:d", "Delta", vec![])],
            ),
            node(CardKind::Playlist, "p:a", "Alpha", vec![]),
          ],
        ),
        node(CardKind::Playlist, "p:mid", "Mid", vec![]),
      ],
      ..LibraryView::default()
    }
  }

  fn shown(rows: &[Row]) -> Vec<String> {
    rows
      .iter()
      .map(|row| match row {
        Row::Liked(_) => "liked".to_owned(),
        Row::Folder { card, depth, open } => {
          format!(
            "{}{}{}",
            "-".repeat(*depth),
            card.name,
            if *open { " (open)" } else { "" }
          )
        }
        Row::Playlist { card, depth } => format!("{}{}", "-".repeat(*depth), card.name),
      })
      .collect()
  }

  const ORDER: Order = Order {
    sort: Sort::Name,
    folders_first: true,
  };

  const CUSTOM: Order = Order {
    sort: Sort::Custom,
    folders_first: true,
  };

  /// "Last listened" with pinned playlists first, and without.
  const LAST: Sidebar = Sidebar {
    follow: false,
    sort: SidebarSort::LastListened,
    pinned_first: true,
    folders_first: false,
  };
  const LAST_UNPINNED: Sidebar = Sidebar {
    pinned_first: false,
    ..LAST
  };

  /// The sidebar with its own `sort`, pins and folders-first.
  fn own(sort: SidebarSort, pinned_first: bool, folders_first: bool) -> Sidebar {
    Sidebar {
      follow: false,
      sort,
      pinned_first,
      folders_first,
    }
  }

  fn playing_times(times: &[(&str, u64)]) -> LibraryView {
    LibraryView {
      played: times
        .iter()
        .map(|(uri, at)| ((*uri).to_owned(), *at))
        .collect(),
      ..nested()
    }
  }

  fn all_open() -> HashSet<String> {
    ["f:work", "f:deep"].map(String::from).into()
  }

  /// The tab as the settings leave it by default: the Library page's order.
  fn rows<'a>(library: &'a LibraryView, open: &HashSet<String>, order: Order) -> Vec<Row<'a>> {
    super::rows(library, open, order, Sidebar::default())
  }

  #[test]
  fn closed_folders_show_only_their_own_row_after_liked_songs() {
    let library = nested();
    let rows = rows(&library, &HashSet::new(), ORDER);
    assert_eq!(shown(&rows), ["liked", "Work", "Mid", "Zed"]);
  }

  #[test]
  fn an_open_folder_unfolds_in_place_with_its_levels_in_the_pages_order() {
    let library = nested();
    let rows = rows(&library, &all_open(), ORDER);
    assert_eq!(
      shown(&rows),
      [
        "liked",
        "Work (open)",
        "-Deep (open)",
        "--Delta",
        "-Alpha",
        "-Bravo",
        "Mid",
        "Zed"
      ]
    );
  }

  #[test]
  fn an_open_folder_nested_in_a_closed_one_stays_hidden() {
    let library = nested();
    let open: HashSet<String> = ["f:deep".to_owned()].into();
    let rows = rows(&library, &open, ORDER);
    assert_eq!(shown(&rows), ["liked", "Work", "Mid", "Zed"]);
  }

  #[test]
  fn the_engines_order_without_folders_first_keeps_folders_where_the_rootlist_has_them() {
    let library = nested();
    let order = Order {
      sort: Sort::Library,
      folders_first: false,
    };
    let rows = rows(&library, &HashSet::new(), order);
    assert_eq!(shown(&rows), ["liked", "Zed", "Work", "Mid"]);
  }

  #[test]
  fn library_order_ignores_the_play_times_it_follows_the_page_not_the_listening() {
    let library = playing_times(&[("p:mid", 30), ("p:zed", 20)]);
    let rows = rows(&library, &HashSet::new(), ORDER);
    assert_eq!(shown(&rows), ["liked", "Work", "Mid", "Zed"]);
  }

  #[test]
  fn nothing_played_keeps_the_librarys_own_order_at_every_level_not_the_alphabet() {
    let library = nested();
    let rows = super::rows(&library, &all_open(), ORDER, LAST);
    assert_eq!(
      shown(&rows),
      [
        "liked",
        "Zed",
        "Work (open)",
        "-Bravo",
        "-Deep (open)",
        "--Delta",
        "-Alpha",
        "Mid"
      ]
    );
  }

  #[test]
  fn the_last_played_playlist_comes_first_whatever_the_pages_sort_or_folders_first() {
    let library = playing_times(&[("p:mid", 30), ("p:zed", 20)]);
    for sort in [Sort::Library, Sort::Name, Sort::Recent, Sort::Custom] {
      for folders_first in [true, false] {
        let order = Order {
          sort,
          folders_first,
        };
        let rows = super::rows(&library, &HashSet::new(), order, LAST);
        // The never played folder sits after the played ones, not before them.
        assert_eq!(shown(&rows), ["liked", "Mid", "Zed", "Work"], "{sort:?}");
      }
    }
  }

  #[test]
  fn a_folder_ranks_by_the_newest_playlist_nested_in_it_at_any_depth() {
    // Delta sits two folders down: it brings Work to the top over a playlist played earlier.
    let library = playing_times(&[("p:d", 50), ("p:mid", 40), ("p:zed", 10)]);
    let rows = super::rows(&library, &HashSet::new(), ORDER, LAST);
    assert_eq!(shown(&rows), ["liked", "Work", "Mid", "Zed"]);
    // And it mixes among the playlists: a playlist played after it goes above.
    let library = playing_times(&[("p:d", 50), ("p:mid", 60)]);
    let again = super::rows(&library, &HashSet::new(), ORDER, LAST);
    assert_eq!(shown(&again), ["liked", "Mid", "Work", "Zed"]);
  }

  #[test]
  fn an_open_folders_own_levels_are_ordered_by_listening_too() {
    let library = playing_times(&[("p:a", 7), ("p:d", 9)]);
    let rows = super::rows(&library, &all_open(), ORDER, LAST);
    assert_eq!(
      shown(&rows),
      [
        "liked",
        "Work (open)",
        "-Deep (open)",
        "--Delta",
        "-Alpha",
        "-Bravo",
        "Zed",
        "Mid"
      ]
    );
  }

  #[test]
  fn pinned_playlists_stay_above_newer_ones_and_are_ordered_by_listening_among_themselves() {
    let mut library = playing_times(&[("p:zed", 90), ("p:mid", 10), ("p:d", 50)]);
    library.playlists[0].card.pinned = true;
    library.playlists[2].card.pinned = true;
    let rows = super::rows(&library, &HashSet::new(), ORDER, LAST);
    // Work (50) is newer than Mid (10) but not pinned; Zed (90) leads the pinned two.
    assert_eq!(shown(&rows), ["liked", "Zed", "Mid", "Work"]);
    library.played.insert("p:mid".into(), 95);
    let rows = super::rows(&library, &HashSet::new(), ORDER, LAST);
    assert_eq!(shown(&rows), ["liked", "Mid", "Zed", "Work"]);
  }

  #[test]
  fn with_pinned_first_off_pinned_playlists_rank_by_their_play_time_like_the_rest() {
    let mut library = playing_times(&[("p:zed", 90), ("p:mid", 10), ("p:d", 50)]);
    library.playlists[0].card.pinned = true;
    library.playlists[2].card.pinned = true;
    let rows = super::rows(&library, &HashSet::new(), ORDER, LAST_UNPINNED);
    assert_eq!(shown(&rows), ["liked", "Zed", "Work", "Mid"]);
    library.played.insert("p:mid".into(), 95);
    let rows = super::rows(&library, &HashSet::new(), ORDER, LAST_UNPINNED);
    assert_eq!(shown(&rows), ["liked", "Mid", "Zed", "Work"]);
  }

  #[test]
  fn liked_songs_is_always_the_first_row() {
    let library = playing_times(&[("p:zed", 9)]);
    for tab in [Sidebar::default(), LAST, LAST_UNPINNED] {
      assert_eq!(
        shown(&super::rows(&library, &HashSet::new(), ORDER, tab))[0],
        "liked"
      );
      assert_eq!(
        shown(&super::rows(&library, &HashSet::new(), CUSTOM, tab))[0],
        "liked"
      );
    }
  }

  #[test]
  fn last_listened_beats_the_pages_custom_order() {
    let library = playing_times(&[("p:mid", 30), ("p:d", 20)]);
    let rows = super::rows(&library, &all_open(), CUSTOM, LAST);
    assert_eq!(
      shown(&rows),
      [
        "liked",
        "Mid",
        "Work (open)",
        "-Deep (open)",
        "--Delta",
        "-Bravo",
        "-Alpha",
        "Zed"
      ]
    );
  }

  #[test]
  fn following_the_page_ranks_every_level_exactly_as_the_page_does() {
    let mut library = playing_times(&[("p:mid", 30), ("p:zed", 20)]);
    library.playlists[0].card.pinned = true;
    library.custom = vec![
      node(CardKind::Playlist, "p:mid", "Mid", vec![]),
      node(CardKind::Folder, "f:work", "Work", vec![]),
      node(CardKind::Playlist, "p:zed", "Zed", vec![]),
    ];
    for sort in [Sort::Library, Sort::Custom, Sort::Name, Sort::Recent] {
      for folders_first in [true, false] {
        let order = Order {
          sort,
          folders_first,
        };
        let tree = library.tree(sort == Sort::Custom);
        let page: Vec<&str> = arrange(
          tree.iter().map(|n| &n.card).collect(),
          order,
          &library.played,
        )
        .iter()
        .map(|c| c.uri.as_str())
        .collect();
        let rows = super::rows(&library, &HashSet::new(), order, Sidebar::default());
        let side: Vec<&str> = rows[1..].iter().map(Row::uri).collect();
        assert_eq!(side, page, "{sort:?} {folders_first}");
      }
    }
  }

  #[test]
  fn the_pages_order_moves_the_sidebar_only_while_it_follows() {
    let library = playing_times(&[("p:mid", 30), ("p:zed", 20)]);
    let other = Order {
      sort: Sort::Name,
      folders_first: false,
    };
    let at =
      |tab: Sidebar, order: Order| shown(&super::rows(&library, &HashSet::new(), order, tab));
    assert_ne!(at(Sidebar::default(), ORDER), at(Sidebar::default(), other));
    assert_eq!(at(LAST, ORDER), at(LAST, other));
    // Off and on again: the own values are still there.
    let back = Sidebar {
      follow: true,
      ..LAST_UNPINNED
    };
    assert_eq!(
      Sidebar {
        follow: false,
        ..back
      },
      LAST_UNPINNED
    );
    assert_eq!(back.resolve(ORDER).ranking, Ranking::Page(Sort::Name));
  }

  #[test]
  fn the_own_name_order_honours_folders_first_and_pinned_first_at_every_level() {
    let mut library = nested();
    library.playlists[2].card.pinned = true; // Mid
    let at = |tab| shown(&super::rows(&library, &all_open(), ORDER, tab));
    let name = SidebarSort::Name;
    // Folders mixed, pins off: A to Z ignoring case.
    assert_eq!(
      at(own(name, false, false)),
      [
        "liked",
        "Mid",
        "Work (open)",
        "-Alpha",
        "-Bravo",
        "-Deep (open)",
        "--Delta",
        "Zed"
      ]
    );
    // Pins on: Mid leads.
    assert_eq!(at(own(name, true, false))[1], "Mid");
    assert_eq!(at(own(name, true, false))[2], "Work (open)");
    // Folders first: Work leads (then pinned Mid, then Zed), Deep before Alpha's siblings.
    assert_eq!(
      at(own(name, true, true)),
      [
        "liked",
        "Work (open)",
        "-Deep (open)",
        "--Delta",
        "-Alpha",
        "-Bravo",
        "Mid",
        "Zed"
      ]
    );
  }

  #[test]
  fn the_own_last_listened_order_leads_with_folders_when_asked() {
    let library = playing_times(&[("p:mid", 30), ("p:zed", 20)]);
    let rows = super::rows(
      &library,
      &HashSet::new(),
      ORDER,
      own(SidebarSort::LastListened, true, true),
    );
    assert_eq!(shown(&rows), ["liked", "Work", "Mid", "Zed"]);
    let rows = super::rows(&library, &HashSet::new(), ORDER, LAST);
    assert_eq!(shown(&rows), ["liked", "Mid", "Zed", "Work"]);
  }

  #[test]
  fn the_own_custom_order_draws_the_rootlist_with_folders_first_only_when_on() {
    let mut library = nested();
    library.custom = vec![
      node(CardKind::Playlist, "p:mid", "Mid", vec![]),
      node(CardKind::Folder, "f:work", "Work", vec![]),
      node(CardKind::Playlist, "p:zed", "Zed", vec![]),
    ];
    // The page is sorted by name; the sidebar's own Custom order ignores that.
    let at = |folders| {
      shown(&super::rows(
        &library,
        &HashSet::new(),
        ORDER,
        own(SidebarSort::Custom, true, folders),
      ))
    };
    assert_eq!(at(false), ["liked", "Mid", "Work", "Zed"]);
    assert_eq!(at(true), ["liked", "Work", "Mid", "Zed"]);
  }

  #[test]
  fn a_drag_moves_something_only_while_the_order_in_force_is_custom() {
    let mut library = nested();
    library.custom = library.playlists.clone();
    let can =
      |library: &LibraryView, tab: Sidebar, order: Order| can_reorder(library, &tab.resolve(order));
    // Following: the page's order decides.
    assert!(can(&library, Sidebar::default(), CUSTOM));
    assert!(!can(&library, Sidebar::default(), ORDER));
    // Own: the page does not matter, the sidebar's sort does.
    assert!(can(&library, own(SidebarSort::Custom, true, true), ORDER));
    assert!(!can(&library, own(SidebarSort::Name, true, true), CUSTOM));
    assert!(!can(&library, LAST, CUSTOM));
    assert!(!can(&library, LAST_UNPINNED, CUSTOM));
    // No custom tree (an old page cache): nothing to move.
    library.custom.clear();
    assert!(!can(&library, Sidebar::default(), CUSTOM));
  }

  #[test]
  fn the_drag_notice_names_the_real_place_and_setting_in_every_combination() {
    let notice = |tab: Sidebar, order: Order| drag_notice(&tab.resolve(order));
    assert_eq!(notice(Sidebar::default(), CUSTOM), None);
    assert_eq!(
      notice(Sidebar::default(), ORDER),
      Some("Sort the Library page by Custom order to rearrange")
    );
    assert_eq!(notice(own(SidebarSort::Custom, true, true), ORDER), None);
    for tab in [LAST, own(SidebarSort::Name, true, true)] {
      assert_eq!(
        notice(tab, CUSTOM),
        Some("Set the sidebar to Custom order (Preferences > Library > Sidebar) to rearrange")
      );
    }
  }

  #[test]
  fn custom_order_lists_the_rootlists_tree_with_folders_first_only_when_it_is_on() {
    // The sorted tree (what the other sorts read) differs from the rootlist's own.
    let mut library = nested();
    library.custom = vec![
      node(CardKind::Playlist, "p:mid", "Mid", vec![]),
      node(CardKind::Folder, "f:work", "Work", vec![]),
      node(CardKind::Playlist, "p:zed", "Zed", vec![]),
    ];
    let custom = |folders_first| Order {
      sort: Sort::Custom,
      folders_first,
    };
    let on = rows(&library, &HashSet::new(), custom(true));
    assert_eq!(shown(&on), ["liked", "Work", "Mid", "Zed"]);
    let off = rows(&library, &HashSet::new(), custom(false));
    assert_eq!(shown(&off), ["liked", "Mid", "Work", "Zed"]);
  }

  #[test]
  fn the_playing_playlist_and_the_liked_songs_context_are_marked() {
    let library = nested();
    let rows = rows(&library, &HashSet::new(), ORDER);
    let marked = |context: &str| -> Vec<String> {
      rows
        .iter()
        .filter(|row| is_playing(row, Some(context)))
        .map(|row| row.uri().to_owned())
        .collect()
    };
    assert_eq!(marked("p:mid"), ["p:mid"]);
    assert_eq!(marked("spotify:user:me:collection"), [LIKED_URI]);
    assert!(marked("p:unknown").is_empty());
    assert!(!is_playing(&rows[1], None));
  }
}
