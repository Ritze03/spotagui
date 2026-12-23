//! The Queue and History lists: rows of the shared track row, virtualised, so a list of 500
//! costs what the visible rows cost.

use crate::core::action::Action;
use crate::egui_ui::cache::Covers;
use crate::egui_ui::link::{Call, Command};
use crate::egui_ui::menu::{self, Member, Place, Subject};
use crate::egui_ui::model::{Card, QueueView, Snapshot, TrackRow};
use crate::egui_ui::style::{self, Palette};
use crate::egui_ui::widgets::clip::{self, Keyed, Press};
use crate::egui_ui::widgets::reorder;
use crate::egui_ui::widgets::select::{self, Mode};
use crate::egui_ui::widgets::{
  dnd, middle_click_command, track_row, track_row_with, RowOut, Trailing, ROW_HEIGHT,
};
use eframe::egui::style::ScrollStyle;
use eframe::egui::{self, vec2, Id, Margin, RichText, ScrollArea, Sense, Ui, UiBuilder};
use std::sync::Arc;

/// The mock's `.qlist{margin:0 -8px;padding:0 8px 10px}`: the list's box is 8 wider than the rows
/// on each side, the scrollbar lives in that gutter, and 10 points of padding end the list.
const GUTTER: f32 = 8.0;
/// The queue header's height: the "Next in queue" label and "Clear" share this line.
const HEADER_HEIGHT: f32 = 24.0;
const CLEAR_HEIGHT: f32 = 22.0;
const END_PADDING: i8 = 10;
/// The thumb's width and its distance from the column's edge.
const THUMB: f32 = 6.0;
const THUMB_EDGE: f32 = 1.0;

/// The name the queue's rows carry as the list they came from.
const QUEUE: &str = "queue";
/// A drag this close to the top or bottom of the queue scrolls it.
const EDGE: f32 = 36.0;
const EDGE_SPEED: f32 = 14.0;

/// A history row's tooltip: a click plays in the small layout and selects in the normal one.
fn history_tip(multi: bool) -> &'static str {
  if multi {
    "Double click plays it · middle click adds it to the queue"
  } else {
    "Play it · middle click adds it to the queue"
  }
}

/// A queue row's click: jump to it.
pub fn play_queue_item(row: &TrackRow, position: usize) -> Option<Command> {
  row.uri.as_ref().map(|uri| {
    Command::act(Action::PlayQueueItem {
      uri: uri.clone(),
      position,
    })
  })
}

/// A queue row's "remove": by URI, with the position as the tie-breaker for duplicates.
pub fn remove_queue_item(row: &TrackRow, position: usize) -> Option<Command> {
  row.uri.as_ref().map(|uri| {
    Command::act(Action::RemoveFromQueue {
      uri: uri.clone(),
      position,
    })
  })
}

/// What a queue row can be started or removed through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
  /// A row of the app's own queue (addressed by its position among those rows).
  Own,
  /// An upcoming Spotify entry; the number is its index in the engine's own queue list
  /// (`QueueView::engine_index`), not its row: the rows the own queue mirrors are hidden from the
  /// window's list, so the two differ. The engine uses it as a guard and falls back to the first
  /// entry with the same uri.
  Spotify(usize),
  /// A local song of the playing mixed playlist, listed between Spotify's own entries of the
  /// continuation: it has no place in the engine's list, and starts through the playlist
  /// (`QueueView::locals`). Always playable, never removable.
  Local,
}

/// Which way row `index` is addressed, or `None` when nothing can be done to it: a Spotify entry
/// of a player that does not take edits (a decoded source or an external device).
pub fn entry_of(queue: &QueueView, index: usize) -> Option<Entry> {
  // A song of a list that is yet to start: nothing to start or take out.
  if queue.is_coming(index) {
    return None;
  }
  let native_len = queue.native.len();
  if index < native_len {
    Some(Entry::Own)
  } else if queue.local_at(index - native_len).is_some() {
    Some(Entry::Local)
  } else if queue.editable {
    Some(Entry::Spotify(queue.engine_index(index - native_len)))
  } else {
    None
  }
}

/// Starts queue row `index` now.
pub fn play_entry(queue: &QueueView, row: &TrackRow, index: usize) -> Option<Command> {
  match entry_of(queue, index)? {
    Entry::Own => play_queue_item(row, index),
    Entry::Spotify(at) => Some(Command::Call(Call::PlayQueueEntry {
      uri: row.uri.clone()?,
      index: at,
    })),
    Entry::Local => {
      let local = queue.local_at(index - queue.native.len())?;
      Some(Command::Call(Call::PlayQueueLocal {
        entry: local.entry,
        uri: local.uri.clone(),
      }))
    }
  }
}

/// Takes queue row `index` out of the queue. The own queue's rows and the Spotify entries the own
/// queue does not know (a phone's, in front of `context_start`) can go; the context's
/// continuation ("Next from ...") cannot: it is not a queue, it is what plays after it.
pub fn remove_entry(queue: &QueueView, row: &TrackRow, index: usize) -> Option<Command> {
  match entry_of(queue, index)? {
    Entry::Own => remove_queue_item(row, index),
    Entry::Local => None,
    Entry::Spotify(_) if index >= queue.context_start() => None,
    Entry::Spotify(at) => Some(Command::Call(Call::RemoveQueueEntry {
      uri: row.uri.clone()?,
      index: at,
    })),
  }
}

/// The removals for the rows `rows` of the queue, the last row first so the positions of the
/// ones still to go stay true while the engine drops them one by one.
pub fn remove_entries(queue: &QueueView, rows: &[usize]) -> Vec<Command> {
  let mut rows = rows.to_vec();
  rows.sort_unstable_by(|a, b| b.cmp(a));
  rows.dedup();
  rows
    .into_iter()
    .filter_map(|at| {
      let row = queue.row(at)?;
      remove_entry(queue, &row, at)
    })
    .collect()
}

/// What a list key does to the selected queue `rows`: Delete takes them out of the queue (the
/// ones that can go: see [`entry_of`]), Ctrl+C copies their tracks, Ctrl+X does both. A paste
/// has no meaning in the queue.
pub fn keyed(queue: &QueueView, rows: &[usize], press: &Press) -> Keyed {
  let copy = || {
    let uris: Vec<String> = rows
      .iter()
      .filter_map(|&at| queue.row(at)?.playlist_uri())
      .collect();
    (!uris.is_empty()).then_some(uris)
  };
  let remove = || remove_entries(queue, rows);
  match press {
    Press::Delete => Keyed {
      commands: remove(),
      copy: None,
    },
    Press::Copy => Keyed {
      commands: Vec::new(),
      copy: copy(),
    },
    Press::Cut => Keyed {
      commands: remove(),
      copy: copy(),
    },
    Press::Paste(_) => Keyed::default(),
  }
}

/// A history row's click: play that one track.
pub fn play_history_item(row: &TrackRow) -> Option<Command> {
  row.uri.as_ref().map(|uri| {
    Command::act(Action::PlayUris {
      uris: vec![uri.clone()],
      offset: None,
    })
  })
}

/// A row's menu: its choices go into `out` and `opens` (the pages it asked for). `build` says
/// what the menu is for when it opens.
fn row_menu(
  response: &egui::Response,
  view: &Snapshot,
  palette: &Palette,
  build: impl FnOnce() -> (Subject, Place),
  out: &mut Vec<Command>,
  opens: &mut Vec<Card>,
) {
  let env = menu::Env {
    palette,
    library: &view.library,
  };
  if let Some(chosen) = menu::show(response, false, &env, build) {
    out.extend(chosen.commands);
    opens.extend(chosen.open);
  }
}

fn is_liked(view: &Snapshot, row: &TrackRow) -> bool {
  row
    .track
    .as_ref()
    .and_then(|track| track.id.as_deref())
    .is_some_and(|id| view.liked.contains(id))
}

/// The selection of one list (the queue, the history): rows are keyed by index and URI.
struct Rows<'a> {
  owner: Id,
  len: usize,
  /// Clicks select (and a double click plays); off, a click plays at once (the small layout).
  multi: bool,
  /// The list the rows can be dragged around in, and how many of its first rows can move.
  reorder: Option<(&'static str, usize)>,
  row: &'a dyn Fn(usize) -> Option<TrackRow>,
}

impl Rows<'_> {
  fn key(&self, index: usize) -> String {
    (self.row)(index)
      .and_then(|row| row.uri)
      .unwrap_or_default()
  }

  fn order(&self) -> Vec<usize> {
    (0..self.len).collect()
  }

  fn contains(&self, ctx: &egui::Context, index: usize, row: &TrackRow) -> bool {
    self.multi
      && select::with(ctx, |selection| {
        selection.contains(self.owner, index, row.uri.as_deref().unwrap_or(""))
      })
  }

  fn click(&self, ctx: &egui::Context, mode: Mode, index: usize) {
    let order = self.order();
    select::with(ctx, |selection| {
      selection.apply(self.owner, mode, &order, index, |at| self.key(at));
    });
  }

  /// The selected rows, top to bottom.
  fn selected(&self, ctx: &egui::Context) -> Vec<usize> {
    select::with(ctx, |selection| {
      selection.ordered(self.owner, &self.order())
    })
  }

  /// Once a frame: the selection forgets rows that changed, Ctrl+A takes the whole list, and a
  /// click on the list's empty space clears it.
  fn frame(&self, ui: &Ui, area: egui::Rect, over_row: bool) {
    if !self.multi {
      return;
    }
    let ctx = ui.ctx();
    if select::select_all_pressed(ctx, ui.rect_contains_pointer(area)) {
      let order = self.order();
      select::with(ctx, |selection| {
        selection.select_all(self.owner, &order, |at| self.key(at));
      });
    }
    let empty = !over_row
      && ui.rect_contains_pointer(area)
      && ui.input(|input| input.pointer.primary_clicked());
    if empty {
      select::with(ctx, |selection| {
        if selection.count(self.owner) > 0 {
          selection.clear();
        }
      });
    }
  }

  /// What a row does with the pointer before it is drawn as selected: a right click or a drag
  /// that starts on a row outside the selection makes it the selection; a drag then carries
  /// the selected rows.
  fn pointer(&self, ui: &Ui, index: usize, row: &TrackRow, result: &RowOut) {
    if !self.multi {
      dnd::drag_source(&result.response, || {
        let uri = row.playlist_uri()?;
        dnd::Tracks::of_rows([(uri.as_str(), row.title.as_str(), row.image_url.as_deref())])
      });
      return;
    }
    let ctx = ui.ctx();
    let secondary = result.response.contains_pointer()
      && ui.input(|input| input.pointer.button_clicked(egui::PointerButton::Secondary));
    let inside = self.contains(ctx, index, row);
    if (secondary || result.response.drag_started()) && !inside {
      self.click(ctx, Mode::Replace, index);
    }
    dnd::drag_source(&result.response, || {
      let selected = self.selected(ctx);
      let rows: Vec<TrackRow> = selected.iter().filter_map(|&at| (self.row)(at)).collect();
      let uris: Vec<Option<String>> = rows.iter().map(TrackRow::playlist_uri).collect();
      let mut tracks = dnd::Tracks::of_rows(rows.iter().zip(&uris).filter_map(|(row, uri)| {
        Some((
          uri.as_deref()?,
          row.title.as_str(),
          row.image_url.as_deref(),
        ))
      }));
      // A list that reorders can be dragged by rows no playlist takes (a local file).
      if let (Some((list, movable)), Some(first)) = (self.reorder, rows.first()) {
        let held = tracks
          .get_or_insert_with(|| dnd::Tracks::one("", &first.title, first.image_url.as_deref()));
        if selected.iter().all(|&at| at < movable) {
          held.from = Some(dnd::Origin {
            list,
            rows: selected.clone(),
          });
        }
        held.uris.retain(|uri| !uri.is_empty());
      }
      tracks
    });
  }

  /// The click of a row: plays it, or selects it (a double click plays).
  fn clicked(&self, ui: &Ui, index: usize, result: &RowOut) -> Click {
    if !self.multi {
      return if result.clicked {
        Click::Play
      } else {
        Click::None
      };
    }
    if result.double_clicked {
      Click::Play
    } else if result.clicked {
      self.click(ui.ctx(), Mode::of(ui.input(|input| input.modifiers)), index);
      Click::None
    } else {
      Click::None
    }
  }

  /// The menu's subject for a row: the selected rows when this one is among several.
  fn subject(
    &self,
    ctx: &egui::Context,
    view: &Snapshot,
    index: usize,
    row: &TrackRow,
    member: impl Fn(usize, Subject) -> Member,
  ) -> Option<Subject> {
    let rows = self.selected(ctx);
    if !self.multi || rows.len() < 2 || !rows.contains(&index) {
      return None;
    }
    let members = rows
      .into_iter()
      .filter_map(|at| {
        let row = if at == index {
          row.clone()
        } else {
          (self.row)(at)?
        };
        let liked = is_liked(view, &row);
        Some(member(at, Subject::of_row(&row, liked)))
      })
      .collect();
    Some(Subject::of_group(members))
  }
}

enum Click {
  None,
  Play,
}

/// A queue row's trailing button: the remove ✕ only on a row the app queued itself, an empty
/// slot of the same size on the others (so rows do not shift).
fn queue_trailing(removable: bool, always_shown: bool) -> Trailing {
  match (removable, always_shown) {
    (false, _) => Trailing::Blank,
    (true, true) => Trailing::RemoveShown,
    (true, false) => Trailing::Remove,
  }
}

/// The menu's subject for queue row `index`: a local song of a mixed playlist is the song of
/// its entry (it goes into playlists as that entry), any other row is its track.
fn row_subject(queue: &QueueView, index: usize, row: &TrackRow, liked: bool) -> Subject {
  let local = index
    .checked_sub(queue.native.len())
    .filter(|_| !queue.is_coming(index))
    .and_then(|at| queue.local_at(at));
  match (local, &row.track, &row.uri) {
    (Some(local), Some(track), Some(file)) => Subject::of_local_row(
      track,
      &crate::egui_ui::model::LocalRow::matched(local.uri.clone(), file.clone()),
    ),
    _ => Subject::of_row(row, liked),
  }
}

/// One line of the queue list: a track row (by its index in the queue) or a group heading.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Slot {
  Row(usize),
  /// "Next from NAME": the context's own upcoming tracks.
  Context,
  /// Why a pending switch lists no songs.
  Shuffled,
}

/// The lines of a queue of `len` rows whose context part starts at `split`. The "Next in queue"
/// heading is not a line: it is the pinned header above the list ([`queue_header`]).
#[cfg(test)]
fn slots(len: usize, split: usize) -> Vec<Slot> {
  slots_with(len, split, false)
}

/// [`slots`], with the context's heading kept when a pending context switch has to be shown
/// there even though the context lists no upcoming track.
fn slots_with(len: usize, split: usize, switch: bool) -> Vec<Slot> {
  let split = split.min(len);
  let mut out = Vec::with_capacity(len + 1);
  out.extend((0..split).map(Slot::Row));
  if split < len || switch {
    out.push(Slot::Context);
  }
  out.extend((split..len).map(Slot::Row));
  out
}

/// What an empty queue says: when Spotify answered with nothing while a context plays, the player
/// publishes no upcoming tracks (Soloist, an external device), which is not the same as empty.
fn empty_text(view: &Snapshot) -> &'static str {
  if view.queue.loaded && super::playing::playing_from(view).is_some() {
    "Upcoming tracks are not available from this player."
  } else {
    "Queue is empty."
  }
}

/// A group heading in a row-high slot: a hairline on top (the separator) except for the first
/// one, then the small muted title at the bottom.
fn heading(ui: &mut Ui, palette: &Palette, text: &str, separator: bool) {
  let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::hover());
  if separator {
    ui.painter().hline(
      rect.x_range(),
      rect.top() + 4.0,
      egui::Stroke::new(1.0, palette.text_3.gamma_multiply(0.4)),
    );
  }
  // A party's heading carries a list's name and a person's: cut at the column's edge.
  let mut job = egui::text::LayoutJob::simple_singleline(
    text.to_owned(),
    style::semibold(11.5),
    palette.text_3,
  );
  job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 8.0);
  let galley = ui.painter().layout_job(job);
  let at = egui::pos2(rect.left() + 4.0, rect.bottom() - 6.0 - galley.size().y);
  ui.painter().galley(at, galley, palette.text_3);
}

/// "Then: NAME" where "Next from ..." would be, with a Cancel at the right: the pending context
/// switch. The returned command cancels it.
fn switch_heading(ui: &mut Ui, palette: &Palette, name: &str, separator: bool) -> Option<Command> {
  let mut cancel = None;
  ui.allocate_ui_with_layout(
    vec2(ui.available_width(), ROW_HEIGHT),
    egui::Layout::left_to_right(egui::Align::BOTTOM),
    |ui| {
      ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
      if separator {
        let rect = ui.max_rect();
        ui.painter().hline(
          rect.x_range(),
          rect.top() + 4.0,
          egui::Stroke::new(1.0, palette.text_3.gamma_multiply(0.4)),
        );
      }
      ui.add_space(4.0);
      ui.add(
        egui::Label::new(
          RichText::new(format!("Then: {name}"))
            .font(style::semibold(11.5))
            .color(palette.text_3),
        )
        .truncate()
        .selectable(false),
      );
      ui.with_layout(egui::Layout::right_to_left(egui::Align::BOTTOM), |ui| {
        let response = ui
          .add(
            egui::Label::new(
              RichText::new("Cancel")
                .font(style::regular(11.5))
                .color(palette.text_2),
            )
            .selectable(false)
            .sense(Sense::click()),
          )
          .on_hover_cursor(egui::CursorIcon::PointingHand)
          .on_hover_text("Keep playing the current context");
        if response.clicked() {
          cancel = Some(Command::Call(Call::CancelContextSwitch));
        }
      });
    },
  );
  cancel
}

/// The header of the rows queued by hand: the "Next in queue" label and, on the same line at the
/// right, "Clear" (what a click on it asks for is returned). Shown only while that group holds
/// rows, so "Clear" never offers to empty nothing.
fn queue_header(ui: &mut Ui, palette: &Palette) -> Option<Command> {
  let mut clear = None;
  ui.allocate_ui_with_layout(
    vec2(ui.available_width(), HEADER_HEIGHT),
    egui::Layout::left_to_right(egui::Align::Center),
    |ui| {
      ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
      ui.add_space(4.0);
      ui.add(
        egui::Label::new(
          RichText::new("Next in queue")
            .font(style::semibold(11.5))
            .color(palette.text_3),
        )
        .selectable(false),
      );
      ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        clear = clear_button(ui, palette)
      });
    },
  );
  clear
}

fn clear_button(ui: &mut Ui, palette: &Palette) -> Option<Command> {
  let font = style::regular(12.6);
  let galley = egui::WidgetText::from("Clear").into_galley(
    ui,
    Some(egui::TextWrapMode::Extend),
    f32::INFINITY,
    font.clone(),
  );
  let (rect, response) =
    ui.allocate_exact_size(vec2(galley.size().x + 16.0, CLEAR_HEIGHT), Sense::click());
  let t = ui
    .ctx()
    .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.15);
  ui.painter().rect_filled(
    rect,
    CLEAR_HEIGHT / 2.0,
    style::mix(egui::Color32::TRANSPARENT, palette.raised, t),
  );
  ui.painter().text(
    rect.center(),
    egui::Align2::CENTER_CENTER,
    "Clear",
    font,
    style::mix(palette.text_2, palette.text, t),
  );
  response
    .on_hover_cursor(egui::CursorIcon::PointingHand)
    .clicked()
    .then(|| Command::act(Action::ClearQueue))
}

/// Where row `row` of `old` is in `new`, the queue after a change: the song decides, not the
/// number. Of several copies the nth stays the nth; `None` when the row is gone, or when a copy
/// came or went so that it cannot be told which one this was (Delete must not hit another).
fn follow(old: &QueueView, new: &QueueView, row: usize) -> Option<usize> {
  let key = old.row(row)?.uri?;
  let copies = |queue: &QueueView| -> Vec<usize> {
    (0..queue.len())
      .filter(|&at| {
        queue
          .row(at)
          .is_some_and(|row| row.uri.as_ref() == Some(&key))
      })
      .collect()
  };
  let (was, is) = (copies(old), copies(new));
  if was.len() != is.len() {
    return None;
  }
  is.get(was.iter().position(|&at| at == row)?).copied()
}

/// The queue changed since the last frame (a song started, an edit): the selection and a running
/// drag go with their songs.
///
/// *Why:* both are row numbers. When a song ended during a drag, the drop moved the row below the
/// one that was picked up, and the selection was lost or, with two copies, on the wrong row.
fn follow_queue(ctx: &egui::Context, owner: Id, queue: &Arc<QueueView>) {
  let id = Id::unique("queue-last-shown");
  let old: Option<Arc<QueueView>> = ctx.data(|data| data.get_temp(id));
  if old.as_ref().is_some_and(|old| Arc::ptr_eq(old, queue)) {
    return;
  }
  ctx.data_mut(|data| data.insert_temp(id, queue.clone()));
  let Some(old) = old else { return };
  select::with(ctx, |selection| {
    selection.remap(owner, |row, _| follow(&old, queue, row));
  });
  let Some(mut tracks) = dnd::payload(ctx).map(|tracks| (*tracks).clone()) else {
    return;
  };
  let Some(from) = tracks.from.as_mut().filter(|from| from.list == QUEUE) else {
    return;
  };
  from.rows = from
    .rows
    .iter()
    .filter_map(|&row| follow(&old, queue, row))
    .filter(|&row| row < queue.native.len())
    .collect();
  from.rows.sort_unstable();
  if from.rows.is_empty() {
    tracks.from = None;
  }
  egui::DragAndDrop::set_payload(ctx, tracks);
}

pub fn queue(
  ui: &mut Ui,
  view: &Snapshot,
  covers: &Covers,
  palette: &Palette,
  always_remove: bool,
  out: &mut Vec<Command>,
  opens: &mut Vec<Card>,
) {
  let queue = &view.queue;
  let rows = Rows {
    owner: Id::unique("select-queue"),
    len: queue.len(),
    multi: !always_remove,
    reorder: Some((QUEUE, queue.native.len())),
    row: &|at| queue.row(at),
  };
  follow_queue(ui.ctx(), rows.owner, queue);
  select::sync(ui.ctx(), rows.owner, |at, uri| rows.key(at) == uri);
  ui.spacing_mut().item_spacing.y = 0.0;
  if queue.context_start() > 0 && queue.len() > 0 {
    out.extend(queue_header(ui, palette));
  }
  let area = ui.available_rect_before_wrap();
  let mut over_row = false;
  let mut drop = Reorder::new(ui, area, queue.native.len());
  let mut slots = slots_with(queue.len(), queue.context_start(), queue.switch.is_some());
  if queue.switch.is_some() && queue.coming_shuffled {
    let at = slots.iter().position(|slot| *slot == Slot::Context);
    slots.insert(at.map_or(slots.len(), |at| at + 1), Slot::Shuffled);
  }
  let context = super::playing::playing_from(view).map(|from| from.name);
  list(
    ui,
    "now-queue",
    slots.len(),
    empty_text(view),
    palette,
    |ui, slot| {
      let i = match &slots[slot] {
        Slot::Row(i) => *i,
        Slot::Shuffled => return heading(ui, palette, "Shuffled when it starts", false),
        Slot::Context => {
          if let Some((_, name)) = &queue.switch {
            out.extend(switch_heading(ui, palette, name, queue.context_start() > 0));
            return;
          }
          let text = match (&queue.party, view.smart_dj.queue_label(), &context) {
            (Some(party), _, _) => party.clone(),
            (None, Some(label), _) => label,
            (None, None, Some(name)) => format!("Next from {name}"),
            (None, None, None) => "Next up".to_owned(),
          };
          return heading(ui, palette, &text, queue.context_start() > 0);
        }
      };
      let Some(row) = queue.row(i) else { return };
      let id = Id::unique(("now-queue-row", i));
      let tip = format!("{}\n{}", row.title, row.artists);
      // What the app queued, and Spotify's own entries while the player takes edits.
      let entry = entry_of(queue, i);
      // Play now works on every row the player takes edits for; the removal only on the queue's
      // own rows (see `remove_entry`).
      let playable = entry.is_some();
      let removable = match entry {
        Some(Entry::Spotify(_)) => i < queue.context_start() && !queue.shared,
        Some(Entry::Local) => false,
        other => other.is_some(),
      };
      let selected = rows.contains(ui.ctx(), i, &row);
      let result = track_row_with(
        ui,
        palette,
        covers,
        id,
        &row,
        queue_trailing(removable, always_remove),
        selected,
        &tip,
        playable,
      );
      over_row |= result.response.contains_pointer();
      rows.pointer(ui, i, &row, &result);
      drop.row(ui, palette, i, result.response.rect);
      let play = |out: &mut Vec<Command>| out.extend(play_entry(queue, &row, i));
      if result.cover_clicked || matches!(rows.clicked(ui, i, &result), Click::Play) {
        play(out);
      }
      if result.trailing_clicked {
        out.extend(remove_entry(queue, &row, i));
      }
      if result.middle_clicked && removable {
        // The whole selection when the row is part of one, else the row alone.
        let targets = if rows.multi {
          select::middle_targets(&rows.selected(ui.ctx()), i)
        } else {
          vec![i]
        };
        out.extend(remove_entries(queue, &targets));
      }
      let ctx = ui.ctx().clone();
      row_menu(
        &result.response,
        view,
        palette,
        || {
          let member = |at: usize, subject: Subject| Member {
            subject,
            position: Some(at),
            removable: at < queue.native.len(),
          };
          let place = Place::Queue {
            position: i,
            removable: i < queue.native.len(),
          };
          match rows.subject(&ctx, view, i, &row, member) {
            Some(group) => (group, place),
            None => (row_subject(queue, i, &row, is_liked(view, &row)), place),
          }
        },
        out,
        opens,
      );
    },
  );
  rows.frame(ui, area, over_row);
  if rows.multi {
    // Delete, Ctrl+C and Ctrl+X over the queue act on the selected rows.
    let keys = clip::pressed(ui.ctx(), ui.rect_contains_pointer(area));
    for press in &keys {
      let done = keyed(queue, &rows.selected(ui.ctx()), press);
      out.extend(done.commands);
      if let Some(uris) = done.copy {
        clip::copy(ui.ctx(), uris);
      }
    }
  }
  out.extend(drop.finish(ui, &queue.native));
}

/// A drag of queue rows over the queue: the insertion line, the edge scroll and, on release,
/// the moves. Only the app's own queue (the first `movable` rows) reorders: Spotify's has no
/// move call.
struct Reorder {
  rows: Option<Vec<usize>>,
  movable: usize,
  area: egui::Rect,
  pointer: Option<egui::Pos2>,
  /// The line as of the last frame (what is drawn), and as the pointer puts it now.
  shown: Option<usize>,
  now: Option<usize>,
  scrolled: bool,
}

impl Reorder {
  fn new(ui: &Ui, area: egui::Rect, movable: usize) -> Reorder {
    let rows = dnd::payload(ui.ctx())
      .and_then(|tracks| tracks.from.clone())
      .filter(|from| from.list == QUEUE)
      .map(|from| from.rows);
    Reorder {
      shown: rows
        .as_ref()
        .and_then(|_| ui.data(|data| data.get_temp(Id::unique("queue-gap")))),
      rows,
      movable,
      area,
      pointer: ui.input(|input| input.pointer.hover_pos()),
      now: None,
      scrolled: false,
    }
  }

  /// Row `i` at `rect`: finds the line under the pointer, draws it where the last frame found
  /// it, and scrolls when the pointer is at the list's edge.
  fn row(&mut self, ui: &Ui, palette: &Palette, i: usize, rect: egui::Rect) {
    let (Some(rows), Some(pointer)) = (&self.rows, self.pointer) else {
      return;
    };
    // Only a pointer over the list itself picks a line: a drop on the page beside it is not
    // a queue move.
    if pointer.y >= rect.top()
      && pointer.y < rect.bottom()
      && self.area.x_range().contains(pointer.x)
    {
      let gap = reorder::gap_over(i, pointer.y > rect.center().y);
      self.now = Some(gap.min(self.movable));
    }
    let gap = self
      .shown
      .filter(|&gap| !reorder::is_noop(self.movable, rows, gap));
    let y = match gap {
      Some(gap) if gap == i && i < self.movable => Some(rect.top()),
      Some(gap) if gap == self.movable && i + 1 == self.movable => Some(rect.bottom()),
      _ => None,
    };
    if let Some(y) = y {
      let line = egui::Stroke::new(2.0, palette.accent);
      ui.painter().hline(rect.x_range(), y, line);
      ui.painter()
        .circle_filled(egui::pos2(rect.left() + 3.0, y), 3.5, palette.accent);
    }
    if !self.scrolled {
      self.scrolled = true;
      let dy = reorder::edge_scroll(
        pointer.y - self.area.top(),
        self.area.height(),
        EDGE,
        EDGE_SPEED,
      );
      if dy != 0.0 && self.area.x_range().contains(pointer.x) {
        ui.scroll_with_delta(vec2(0.0, dy));
        ui.ctx().request_repaint();
      }
    }
  }

  /// The end of the frame: remembers the line for the next one, and on release sends the moves.
  fn finish(self, ui: &Ui, native: &[crate::core::plugin_api::TrackInfo]) -> Vec<Command> {
    let id = Id::unique("queue-gap");
    let Some(rows) = self.rows else {
      ui.data_mut(|data| data.remove::<usize>(id));
      return Vec::new();
    };
    ui.data_mut(|data| match self.now {
      Some(gap) => {
        data.insert_temp(id, gap);
      }
      None => data.remove::<usize>(id),
    });
    let released = ui.input(|input| input.pointer.any_released());
    let (true, Some(gap)) = (released, self.now) else {
      return Vec::new();
    };
    ui.data_mut(|data| data.remove::<usize>(id));
    move_commands(native, &rows, gap)
  }
}

/// The moves a drop of `rows` (ascending) at `gap` sends for the app's own queue.
pub fn move_commands(
  native: &[crate::core::plugin_api::TrackInfo],
  rows: &[usize],
  gap: usize,
) -> Vec<Command> {
  reorder::plan(native.len(), rows, gap)
    .into_iter()
    .filter_map(|step| {
      let uri = native.get(step.item)?.uri.clone()?;
      Some(Command::act(Action::MoveQueueItem {
        uri,
        from: step.from,
        to: step.to,
      }))
    })
    .collect()
}

pub fn history(
  ui: &mut Ui,
  view: &Snapshot,
  covers: &Covers,
  palette: &Palette,
  multi: bool,
  out: &mut Vec<Command>,
  opens: &mut Vec<Card>,
) {
  let history = &view.history;
  let rows = Rows {
    owner: Id::unique("select-history"),
    len: history.len(),
    multi,
    reorder: None,
    row: &|at| history.row(at),
  };
  select::sync(ui.ctx(), rows.owner, |at, uri| rows.key(at) == uri);
  let area = ui.available_rect_before_wrap();
  let mut over_row = false;
  list(
    ui,
    "now-history",
    history.len(),
    "Nothing played yet.",
    palette,
    |ui, i| {
      let Some(row) = history.row(i) else { return };
      let id = Id::unique(("now-history-row", i));
      let selected = rows.contains(ui.ctx(), i, &row);
      let result = track_row(
        ui,
        palette,
        covers,
        id,
        &row,
        Trailing::AddToQueue,
        selected,
        history_tip(rows.multi),
      );
      over_row |= result.response.contains_pointer();
      rows.pointer(ui, i, &row, &result);
      if matches!(rows.clicked(ui, i, &result), Click::Play) {
        out.extend(play_history_item(&row));
      }
      if result.middle_clicked && rows.multi {
        // The whole selection when the row is part of one, else the row alone.
        let targets = select::middle_targets(&rows.selected(ui.ctx()), i);
        for at in targets {
          let target = if at == i {
            Some(row.clone())
          } else {
            history.row(at)
          };
          out.extend(target.and_then(|row| middle_click_command(&row)));
        }
      } else if result.middle_clicked || result.trailing_clicked {
        out.extend(middle_click_command(&row));
      }
      let ctx = ui.ctx().clone();
      row_menu(
        &result.response,
        view,
        palette,
        || {
          let member = |at: usize, subject: Subject| Member {
            subject,
            position: Some(at),
            removable: false,
          };
          match rows.subject(&ctx, view, i, &row, member) {
            Some(group) => (group, Place::History),
            None => (Subject::of_row(&row, is_liked(view, &row)), Place::History),
          }
        },
        out,
        opens,
      );
    },
  );
  rows.frame(ui, area, over_row);
}

pub(super) fn list(
  ui: &mut Ui,
  salt: &str,
  len: usize,
  empty: &str,
  palette: &Palette,
  mut row: impl FnMut(&mut Ui, usize),
) {
  if len == 0 {
    ui.add_space(6.0);
    ui.label(
      RichText::new(empty)
        .font(style::regular(12.6))
        .color(palette.text_2),
    );
    return;
  }
  // The list's box reaches the gutter on each side of the column's content, but the parent is
  // told it used only the content's width: its own size (and the panel's) stays what it was.
  let own = ui.available_rect_before_wrap();
  let mut list = ui.new_child(UiBuilder::new().max_rect(own.expand2(vec2(GUTTER, 0.0))));
  thumb_style(&mut list);
  let ctx = list.ctx().clone();
  crate::egui_ui::pagescroll::run(
    &ctx,
    Id::unique(("list-scroll-tween", salt)),
    false,
    Some((ROW_HEIGHT, 0.0)),
    false,
    ScrollArea::vertical()
      .id_salt(salt)
      .auto_shrink([false, false])
      .content_margin(Margin {
        left: GUTTER as i8,
        right: GUTTER as i8,
        top: 0,
        bottom: END_PADDING,
      }),
    |area| {
      area.show_rows(&mut list, ROW_HEIGHT, len, |ui, range| {
        ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
        for i in range {
          row(ui, i);
        }
      })
    },
  );
  ui.allocate_rect(own, Sense::hover());
}

/// The mock's `scrollbar-color:#ffffff33 transparent`, for this list only: a floating bar in the
/// gutter right of the rows, no track, a white thumb at 20% that brightens a little under the
/// pointer.
fn thumb_style(ui: &mut Ui) {
  ui.spacing_mut().scroll = ScrollStyle {
    floating: true,
    bar_width: THUMB,
    floating_width: THUMB,
    bar_outer_margin: THUMB_EDGE,
    dormant_background_opacity: 0.0,
    active_background_opacity: 0.0,
    interact_background_opacity: 0.0,
    dormant_handle_opacity: 0.2,
    active_handle_opacity: 0.2,
    interact_handle_opacity: 0.35,
    foreground_color: false,
    ..ScrollStyle::floating()
  };
  let widgets = &mut ui.visuals_mut().widgets;
  for state in [
    &mut widgets.inactive,
    &mut widgets.hovered,
    &mut widgets.active,
  ] {
    state.bg_fill = egui::Color32::WHITE;
    state.corner_radius = egui::CornerRadius::same((THUMB / 2.0) as u8);
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::egui_ui::demo;

  /// The demo queue with every Spotify row queued by hand: no "Next from" heading shifts the rows
  /// (the pinned "Next in queue" header sits above them all).
  fn plain_queue() -> crate::egui_ui::model::QueueView {
    let mut queue = demo::queue();
    queue.manual = queue.spotify.items.len();
    queue
  }

  fn own_queue(names: &[(&str, u64)]) -> Arc<QueueView> {
    let mut queue = QueueView::default();
    queue.native = names
      .iter()
      .map(|(name, seed)| demo::track(name, "Artist", *seed as _))
      .collect();
    Arc::new(queue)
  }

  #[test]
  fn a_selection_and_a_drag_go_with_their_songs_when_the_first_one_starts() {
    let ctx = egui::Context::default();
    let owner = Id::unique("select-queue");
    let old = own_queue(&[("a", 1), ("b", 2), ("c", 3)]);
    follow_queue(&ctx, owner, &old);
    let key = |at: usize| old.row(at).unwrap().uri.unwrap();
    select::with(&ctx, |s| s.apply(owner, Mode::Replace, &[0, 1, 2], 2, key));
    let mut tracks = dnd::Tracks::one(&key(2), "c", None);
    tracks.from = Some(dnd::Origin {
      list: QUEUE,
      rows: vec![0, 2],
    });
    egui::DragAndDrop::set_payload(&ctx, tracks);
    // "a" starts and leaves the queue.
    follow_queue(&ctx, owner, &own_queue(&[("b", 2), ("c", 3)]));
    assert_eq!(select::with(&ctx, |s| s.ordered(owner, &[0, 1])), [1]);
    let from = dnd::payload(&ctx).unwrap().from.clone();
    assert_eq!(from.unwrap().rows, [1], "the song that plays is let go");
    // The dragged song starts too: nothing is left to move.
    follow_queue(&ctx, owner, &own_queue(&[("b", 2)]));
    assert!(dnd::payload(&ctx).unwrap().from.is_none());
    assert_eq!(select::with(&ctx, |s| s.count(owner)), 0);
  }

  #[test]
  fn a_song_that_stands_twice_keeps_its_own_row_and_is_let_go_when_a_copy_left() {
    let old = own_queue(&[("x", 1), ("y", 2), ("x", 1)]);
    let moved = own_queue(&[("y", 2), ("x", 1), ("x", 1)]);
    assert_eq!(follow(&old, &moved, 2), Some(2));
    assert_eq!(follow(&old, &moved, 0), Some(1));
    assert_eq!(follow(&old, &own_queue(&[("y", 2), ("x", 1)]), 2), None);
  }

  #[test]
  fn clicking_a_queue_row_plays_it_and_removing_names_its_position() {
    let row = TrackRow::of_track(&demo::track("Song", "Artist", 7));
    let uri = row.uri.clone().unwrap();
    assert_eq!(
      play_queue_item(&row, 3),
      Some(Command::act(Action::PlayQueueItem {
        uri: uri.clone(),
        position: 3
      }))
    );
    assert_eq!(
      remove_queue_item(&row, 3),
      Some(Command::act(Action::RemoveFromQueue { uri, position: 3 }))
    );
  }

  #[test]
  fn entries_are_addressed_by_their_place_in_their_own_list_and_only_while_the_player_takes_edits()
  {
    // Five own rows, then Spotify's: row 5 is Spotify's first entry.
    let mut queue = demo::queue();
    assert_eq!(entry_of(&queue, 1), Some(Entry::Own));
    assert_eq!(entry_of(&queue, 5), Some(Entry::Spotify(0)));
    assert_eq!(entry_of(&queue, 8), Some(Entry::Spotify(3)));
    let row = queue.row(9).unwrap();
    let uri = row.uri.clone().unwrap();
    assert_eq!(
      play_entry(&queue, &row, 9),
      Some(Command::Call(Call::PlayQueueEntry {
        uri: uri.clone(),
        index: 4
      }))
    );
    let phone = queue.row(6).unwrap();
    assert_eq!(
      remove_entry(&queue, &phone, 6),
      Some(Command::Call(Call::RemoveQueueEntry {
        uri: phone.uri.clone().unwrap(),
        index: 1
      }))
    );
    queue.editable = false;
    assert_eq!(play_entry(&queue, &row, 9), None);
    assert_eq!(remove_entry(&queue, &phone, 6), None);
    assert!(matches!(
      remove_entry(&queue, &row, 1),
      Some(Command::Act(_))
    ));
  }

  /// A queue as published when the own queue mirrors two hand-queued entries: the engine list is
  /// `[a, b, x, y, x]` (a, b mirrored), the window lists `[x, y, x]`.
  fn hidden_queue() -> QueueView {
    let mut queue = demo::queue();
    queue.native.truncate(2);
    queue.spotify.items = [2usize, 3, 2]
      .iter()
      .map(|&i| queue.spotify.items[i].clone())
      .collect();
    queue.origin = vec![2, 3, 4];
    queue.manual = 0;
    queue
  }

  #[test]
  fn play_now_on_a_continuation_row_sends_the_engine_index_of_that_row() {
    let queue = hidden_queue();
    let row = queue.row(3).unwrap();
    let Some(Command::Call(Call::PlayQueueEntry { index, .. })) = play_entry(&queue, &row, 3)
    else {
      panic!("no play call")
    };
    assert_eq!(index, 3);
  }

  #[test]
  fn duplicates_of_one_uri_address_the_right_one() {
    let queue = hidden_queue();
    let index_of = |row: usize| match play_entry(&queue, &queue.row(row).unwrap(), row) {
      Some(Command::Call(Call::PlayQueueEntry { index, .. })) => index,
      other => panic!("{other:?}"),
    };
    assert_eq!(queue.row(2).unwrap().uri, queue.row(4).unwrap().uri);
    assert_eq!((index_of(2), index_of(4)), (2, 4));
  }

  #[test]
  fn a_phone_entry_among_hidden_ones_is_removed_by_its_engine_index() {
    // Engine list `[a, phone, c1]`, `a` mirrored and hidden: the window lists `[phone, c1]` and
    // the phone entry is still queued by hand.
    let mut queue = hidden_queue();
    queue.spotify.items.truncate(2);
    queue.origin = vec![1, 2];
    queue.manual = 1;
    let row = queue.row(2).unwrap();
    assert!(matches!(
      remove_entry(&queue, &row, 2),
      Some(Command::Call(Call::RemoveQueueEntry { index: 1, .. }))
    ));
    assert_eq!(remove_entry(&queue, &queue.row(3).unwrap(), 3), None);
    assert!(matches!(
      play_entry(&queue, &queue.row(3).unwrap(), 3),
      Some(Command::Call(Call::PlayQueueEntry { index: 2, .. }))
    ));
  }

  #[test]
  fn delete_removes_the_selected_queue_rows_copy_keeps_them_and_cut_does_both() {
    let queue = demo::queue();
    let native = queue.native.len();
    let rows = [1, native + 1];
    let delete = keyed(&queue, &rows, &Press::Delete);
    assert_eq!(delete.commands.len(), 2);
    assert!(delete.copy.is_none());
    let copy = keyed(&queue, &rows, &Press::Copy);
    assert!(copy.commands.is_empty());
    assert_eq!(copy.copy.as_ref().map(Vec::len), Some(2));
    let cut = keyed(&queue, &rows, &Press::Cut);
    assert_eq!(
      (cut.commands.len(), cut.copy.as_ref().map(Vec::len)),
      (2, Some(2))
    );
    assert_eq!(
      keyed(&queue, &rows, &Press::Paste("x".into())),
      Keyed::default()
    );
    // A player that takes no edits: its entries cannot go, the app's own rows still can.
    let mut closed = queue;
    closed.editable = false;
    assert_eq!(keyed(&closed, &rows, &Press::Delete).commands.len(), 1);
  }

  #[test]
  fn removing_several_rows_goes_last_first_and_skips_rows_that_cannot_go() {
    let mut queue = demo::queue();
    let native = queue.native.len();
    let gone = remove_entries(&queue, &[native, native + 2, 0]);
    let indexes: Vec<String> = gone
      .iter()
      .map(|command| match command {
        Command::Call(Call::RemoveQueueEntry { index, .. }) => format!("s{index}"),
        Command::Act(action) => match &**action {
          Action::RemoveFromQueue { position, .. } => format!("n{position}"),
          other => format!("{other:?}"),
        },
        other => format!("{other:?}"),
      })
      .collect();
    // The continuation row (`native + 2`) has no removal; the phone-added ones do.
    assert_eq!(indexes, ["s0", "n0"]);
    queue.editable = false;
    assert_eq!(remove_entries(&queue, &[native, 0]).len(), 1);
  }

  #[test]
  fn only_a_row_the_app_queued_offers_the_remove_button_and_the_others_keep_its_slot() {
    assert_eq!(queue_trailing(true, false), Trailing::Remove);
    assert_eq!(queue_trailing(true, true), Trailing::RemoveShown);
    assert_eq!(queue_trailing(false, false), Trailing::Blank);
    assert_eq!(queue_trailing(false, true), Trailing::Blank);
  }

  #[test]
  fn the_context_continuation_has_play_now_but_no_removal() {
    let queue = demo::queue();
    let start = queue.context_start();
    let row = queue.row(start).unwrap();
    assert!(matches!(
      play_entry(&queue, &row, start),
      Some(Command::Call(Call::PlayQueueEntry { .. }))
    ));
    assert_eq!(remove_entry(&queue, &row, start), None);
    assert!(remove_entries(&queue, &[start, start + 1]).is_empty());
    // A Spotify entry in front of it (a phone's) and the own rows keep theirs.
    assert!(remove_entry(&queue, &row, start - 1).is_some());
    assert!(remove_entry(&queue, &row, 0).is_some());
  }

  /// The demo queue with one local song listed first in the continuation (row `start`) and one
  /// after the second continuation row.
  fn queue_with_locals() -> QueueView {
    use crate::core::app::MixedNext;
    let mut queue = demo::queue();
    let tail = queue.spotify.items.len() - queue.manual;
    let local = |entry: usize, name: &str| MixedNext::Local {
      entry,
      uri: format!("spotify:local:{name}"),
      file: format!("file:///music/{name}.mp3"),
    };
    let mut next = vec![local(2, "r3"), MixedNext::Spotify(0), MixedNext::Spotify(1)];
    next.push(local(5, "r6"));
    next.extend((2..tail).map(MixedNext::Spotify));
    crate::egui_ui::queue_locals::lay(&mut queue, next, &[]);
    queue
  }

  #[test]
  fn play_now_on_a_local_continuation_row_starts_the_playlist_at_its_entry() {
    let queue = queue_with_locals();
    let start = queue.context_start();
    let row = queue.row(start).unwrap();
    assert_eq!(entry_of(&queue, start), Some(Entry::Local));
    assert_eq!(
      play_entry(&queue, &row, start),
      Some(Command::Call(Call::PlayQueueLocal {
        entry: 2,
        uri: "spotify:local:r3".to_owned()
      }))
    );
    // The second local song, between Spotify rows, is addressed by its own entry.
    let second = start + 3;
    assert_eq!(
      play_entry(&queue, &queue.row(second).unwrap(), second),
      Some(Command::Call(Call::PlayQueueLocal {
        entry: 5,
        uri: "spotify:local:r6".to_owned()
      }))
    );
  }

  #[test]
  fn a_local_row_plays_now_even_while_the_player_takes_no_edits() {
    // A file plays: Spotify's rows cannot be started, the file's playlist can.
    let mut queue = queue_with_locals();
    queue.editable = false;
    let start = queue.context_start();
    assert!(play_entry(&queue, &queue.row(start).unwrap(), start).is_some());
    assert_eq!(
      play_entry(&queue, &queue.row(start + 1).unwrap(), start + 1),
      None
    );
  }

  #[test]
  fn play_now_on_a_spotify_row_after_a_local_one_still_sends_its_engine_index() {
    let queue = queue_with_locals();
    let start = queue.context_start();
    // Row start+1 is the first Spotify row of the continuation: engine index `manual`.
    let Some(Command::Call(Call::PlayQueueEntry { index, .. })) =
      play_entry(&queue, &queue.row(start + 1).unwrap(), start + 1)
    else {
      panic!("no play call")
    };
    assert_eq!(index, queue.manual);
    // The row after the second local song keeps its engine index, two past the first two.
    let Some(Command::Call(Call::PlayQueueEntry { index, .. })) =
      play_entry(&queue, &queue.row(start + 4).unwrap(), start + 4)
    else {
      panic!("no play call")
    };
    assert_eq!(index, queue.manual + 2);
  }

  #[test]
  fn a_local_continuation_row_has_no_removal_and_the_own_rows_stay_as_they_were() {
    let queue = queue_with_locals();
    let start = queue.context_start();
    let row = queue.row(start).unwrap();
    assert_eq!(remove_entry(&queue, &row, start), None);
    assert!(remove_entries(&queue, &[start, start + 3]).is_empty());
    assert_eq!(keyed(&queue, &[start], &Press::Delete).commands, Vec::new());
    // The copy of the row is the song's entry in a playlist, not its file.
    let copy = keyed(&queue, &[start], &Press::Copy).copy.unwrap();
    assert!(copy[0].starts_with("spotify:local:"), "{copy:?}");
    assert_eq!(entry_of(&queue, 1), Some(Entry::Own));
    assert!(remove_entry(&queue, &queue.row(1).unwrap(), 1).is_some());
    assert_eq!(queue.native.len(), demo::queue().native.len());
  }

  #[test]
  fn the_menu_of_a_local_continuation_row_is_the_menu_of_a_local_song() {
    let queue = queue_with_locals();
    let start = queue.context_start();
    let row = queue.row(start).unwrap();
    let subject = row_subject(&queue, start, &row, false);
    assert_eq!(subject.playlist_uri.as_deref(), Some("spotify:local:r3"));
    assert_eq!(subject.uri.as_deref(), Some("file:///music/r3.mp3"));
    // A Spotify row of the same list is the Spotify track.
    let spotify = queue.row(start + 1).unwrap();
    let subject = row_subject(&queue, start + 1, &spotify, false);
    assert!(subject
      .uri
      .as_deref()
      .unwrap()
      .starts_with("spotify:track:"));
  }

  #[test]
  fn clicking_a_history_row_plays_that_single_track() {
    let row = TrackRow::of_track(&demo::track("Song", "Artist", 7));
    let uri = row.uri.clone().unwrap();
    assert_eq!(
      play_history_item(&row),
      Some(Command::act(Action::PlayUris {
        uris: vec![uri],
        offset: None
      }))
    );
  }

  /// Right-clicks the middle of queue row `row` in a headless column and says whether a menu is open.
  fn right_click_opens_a_menu(row: usize) -> bool {
    use eframe::egui::{pos2, Event, Modifiers, PointerButton, RawInput, Rect};
    let ctx = egui::Context::default();
    crate::egui_ui::style::install(&ctx);
    let view = Snapshot {
      queue: std::sync::Arc::new(plain_queue()),
      ..Snapshot::default()
    };
    let at = pos2(
      120.0,
      6.0 + row as f32 * crate::egui_ui::widgets::ROW_HEIGHT + 20.0,
    );
    let button = |pressed| Event::PointerButton {
      pos: at,
      button: PointerButton::Secondary,
      pressed,
      modifiers: Modifiers::NONE,
    };
    let mut time = 1.0;
    let mut last_out = Vec::new();
    for events in [
      vec![],
      vec![Event::PointerMoved(at)],
      vec![button(true)],
      vec![button(false)],
      vec![],
      vec![],
    ] {
      time += 0.1;
      let input = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(280.0, 600.0))),
        time: Some(time),
        events,
        ..Default::default()
      };
      let mut output = ctx.run_ui(input, |ui| {
        let mut opens = Vec::new();
        let out = &mut last_out;
        queue(
          ui,
          &view,
          &Covers::off(),
          &Palette::NEUTRAL,
          false,
          out,
          &mut opens,
        );
      });
      output.textures_delta.clear();
    }
    egui::Popup::is_any_open(&ctx)
  }

  #[test]
  fn a_secondary_click_opens_the_menu_on_every_queue_row() {
    let opened: Vec<bool> = (0..7).map(right_click_opens_a_menu).collect();
    assert_eq!(opened, [true; 7]);
  }

  #[test]
  fn the_queue_splits_into_queued_and_context_groups_with_a_context_heading() {
    assert_eq!(
      slots(4, 1),
      [
        Slot::Row(0),
        Slot::Context,
        Slot::Row(1),
        Slot::Row(2),
        Slot::Row(3)
      ]
    );
    // Nothing queued by hand: only the context heading; nothing from a context: no heading (the
    // queued group's own heading is the pinned header).
    assert_eq!(slots(2, 0), [Slot::Context, Slot::Row(0), Slot::Row(1)]);
    assert_eq!(slots(2, 2), [Slot::Row(0), Slot::Row(1)]);
    assert!(slots(0, 0).is_empty());
    // A pending switch keeps the heading even with no upcoming track.
    assert_eq!(slots_with(0, 0, true), [Slot::Context]);
    assert_eq!(slots_with(1, 1, true), [Slot::Row(0), Slot::Context]);
  }

  #[test]
  fn an_empty_answer_while_a_context_plays_says_the_player_publishes_no_upcoming_tracks() {
    let mut view = Snapshot::default();
    assert_eq!(empty_text(&view), "Queue is empty.");
    Arc::make_mut(&mut view.playback).context_uri = Some("spotify:playlist:p".into());
    Arc::make_mut(&mut view.playback).context_label = Some(("playlist".into(), "Mix".into()));
    assert_eq!(empty_text(&view), "Queue is empty.");
    Arc::make_mut(&mut view.queue).loaded = true;
    assert!(empty_text(&view).starts_with("Upcoming tracks are not available"));
  }

  #[test]
  fn dropping_queue_rows_sends_one_move_per_row_that_has_to_move() {
    let native: Vec<_> = (0..5).map(|n| demo::track("Song", "Artist", n)).collect();
    let uri = |n: usize| native[n].uri.clone().unwrap();
    assert_eq!(
      move_commands(&native, &[0], 3),
      vec![Command::act(Action::MoveQueueItem {
        uri: uri(0),
        from: 0,
        to: 2
      })]
    );
    assert!(
      move_commands(&native, &[1, 2], 2).is_empty(),
      "inside itself"
    );
    let two = move_commands(&native, &[0, 1], 5);
    assert_eq!(two.len(), 2);
  }

  /// A headless queue column driven by pointer events and held keys.
  struct QueueRig {
    ctx: egui::Context,
    view: Snapshot,
    time: f64,
    modifiers: egui::Modifiers,
    reported: egui::Modifiers,
    out: Vec<Command>,
  }

  impl QueueRig {
    fn new() -> QueueRig {
      let ctx = egui::Context::default();
      crate::egui_ui::style::install(&ctx);
      QueueRig {
        ctx,
        view: Snapshot {
          queue: std::sync::Arc::new(plain_queue()),
          ..Snapshot::default()
        },
        time: 1.0,
        modifiers: egui::Modifiers::NONE,
        reported: egui::Modifiers::NONE,
        out: Vec::new(),
      }
    }

    fn frame(&mut self, events: Vec<egui::Event>) {
      use eframe::egui::{pos2, RawInput, Rect};
      self.time += 0.1;
      let changed = std::mem::replace(&mut self.reported, self.modifiers) != self.modifiers;
      let events: Vec<_> = changed
        .then_some(egui::Event::ModifiersChanged(self.modifiers))
        .into_iter()
        .chain(events)
        .collect();
      let input = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(280.0, 600.0))),
        time: Some(self.time),
        events,
        ..Default::default()
      };
      let view = &self.view;
      let out = &mut self.out;
      self
        .ctx
        .run_ui(input, |ui| {
          let mut opens = Vec::new();
          queue(
            ui,
            view,
            &Covers::off(),
            &Palette::NEUTRAL,
            false,
            out,
            &mut opens,
          );
        })
        .textures_delta
        .clear();
    }

    fn at(row: usize) -> egui::Pos2 {
      egui::pos2(
        120.0,
        6.0 + HEADER_HEIGHT + row as f32 * crate::egui_ui::widgets::ROW_HEIGHT + 20.0,
      )
    }

    fn click(&mut self, row: usize, modifiers: egui::Modifiers) {
      let pos = Self::at(row);
      self.modifiers = modifiers;
      let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers,
      };
      self.frame(vec![]);
      self.frame(vec![egui::Event::PointerMoved(pos)]);
      self.frame(vec![]);
      self.frame(vec![button(true)]);
      self.frame(vec![button(false)]);
      self.frame(vec![]);
      self.modifiers = egui::Modifiers::NONE;
    }

    fn picked(&self) -> Vec<usize> {
      let order: Vec<usize> = (0..self.view.queue.len()).collect();
      select::with(&self.ctx, |selection| {
        selection.ordered(Id::unique("select-queue"), &order)
      })
    }
  }

  #[test]
  fn a_click_in_the_queue_selects_and_ctrl_and_shift_extend_without_playing() {
    use egui::Modifiers as M;
    let mut rig = QueueRig::new();
    rig.click(1, M::NONE);
    rig.click(3, M::COMMAND);
    assert_eq!(rig.picked(), [1, 3]);
    rig.click(4, M::SHIFT);
    assert_eq!(rig.picked(), [3, 4]);
    assert!(rig.out.is_empty(), "a click only selects: {:?}", rig.out);
  }

  #[test]
  fn dragging_a_selected_queue_row_carries_every_selected_row_and_where_they_came_from() {
    use egui::Modifiers as M;
    let mut rig = QueueRig::new();
    rig.click(0, M::NONE);
    rig.click(2, M::COMMAND);
    let start = QueueRig::at(2);
    let button = |pressed, pos| egui::Event::PointerButton {
      pos,
      button: egui::PointerButton::Primary,
      pressed,
      modifiers: M::NONE,
    };
    rig.frame(vec![egui::Event::PointerMoved(start)]);
    rig.frame(vec![button(true, start)]);
    let away = QueueRig::at(3);
    rig.frame(vec![egui::Event::PointerMoved(away)]);
    rig.frame(vec![egui::Event::PointerMoved(away + vec2(0.0, 4.0))]);
    let carried = dnd::payload(&rig.ctx).expect("dragging");
    assert_eq!(carried.ghost_text(), "2 tracks");
    assert_eq!(
      carried.from,
      Some(dnd::Origin {
        list: QUEUE,
        rows: vec![0, 2]
      })
    );
    // Released over the lower half of row 4: the rows gather there, in order.
    let drop = QueueRig::at(4) + vec2(0.0, 12.0);
    rig.frame(vec![egui::Event::PointerMoved(drop)]);
    rig.frame(vec![egui::Event::PointerMoved(drop + vec2(0.0, 1.0))]);
    rig.frame(vec![button(false, drop)]);
    let moves: Vec<_> = rig
      .out
      .iter()
      .filter_map(|command| match command {
        Command::Act(action) => match &**action {
          Action::MoveQueueItem { from, to, .. } => Some((*from, *to)),
          _ => None,
        },
        _ => None,
      })
      .collect();
    assert!(!moves.is_empty(), "the drop sent moves: {:?}", rig.out);
  }

  #[test]
  fn a_drop_moves_the_dragged_song_when_the_first_one_started_meanwhile() {
    let mut rig = QueueRig::new();
    let native = rig.view.queue.native.clone();
    let dragged = native[2].uri.clone().unwrap();
    rig.click(2, egui::Modifiers::NONE);
    let button = |pressed, pos| egui::Event::PointerButton {
      pos,
      button: egui::PointerButton::Primary,
      pressed,
      modifiers: egui::Modifiers::NONE,
    };
    rig.frame(vec![egui::Event::PointerMoved(QueueRig::at(2))]);
    rig.frame(vec![button(true, QueueRig::at(2))]);
    rig.frame(vec![egui::Event::PointerMoved(QueueRig::at(3))]);
    rig.frame(vec![]);
    Arc::make_mut(&mut rig.view.queue).native.remove(0);
    let drop = QueueRig::at(3) + vec2(0.0, 12.0);
    rig.frame(vec![egui::Event::PointerMoved(drop)]);
    rig.frame(vec![egui::Event::PointerMoved(drop + vec2(0.0, 1.0))]);
    rig.frame(vec![button(false, drop)]);
    let moves = rig.out.iter().filter_map(|command| match command {
      Command::Act(action) => match &**action {
        Action::MoveQueueItem { uri, from, to } => Some((uri.clone(), *from, *to)),
        _ => None,
      },
      _ => None,
    });
    assert_eq!(moves.collect::<Vec<_>>(), [(dragged, 1, 3)]);
    assert_eq!(rig.picked(), [1], "the selection went with the song too");
  }
}
