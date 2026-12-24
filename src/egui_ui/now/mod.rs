//! The left column (the mock's `.now`): the cover, the title block, the Queue | History switch
//! and the list under it. The cover's edge follows the mock's `fitCover()`, so a short window
//! shrinks the cover before it squeezes the list.

mod head;
mod lists;
pub mod next;
pub mod playing;
mod rail;
mod tabs;
pub mod typing;
pub mod words;
// The queue rows' clicks, for the playtest.
#[cfg(any(test, feature = "playtest"))]
pub(crate) use lists::{move_commands, play_entry, remove_entry};

use super::cache::Covers;
use super::link::Command;
use super::model::{Card, Snapshot};
use super::pages::{Order, Sort};
use super::style::Palette;
use eframe::egui::{Id, Ui, Vec2};

/// The bar's height and the part of the column that is not cover and not list (the mock's
/// `H - 88 - 222`).
const BAR_AND_CHROME: f32 = 88.0 + 222.0;
const COVER_MIN: f32 = 160.0;
const SIDE_PADDING: f32 = 32.0;
const TITLE_GAP: f32 = 14.0;
const TABS_GAP: f32 = 15.0;
/// A restored list is shown dimmed until the engine answers.
const STALE_OPACITY: f32 = 0.7;

/// Which list the column shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tab {
  /// The library tree (not in the small layout).
  Playlists,
  #[default]
  Queue,
  History,
}

#[derive(Default)]
pub struct State {
  pub tab: Tab,
  /// Window commands the party badge asked for, for the shell to run.
  asked: Vec<crate::egui_ui::keys::Cmd>,
  /// Pages a row's menu asked to open (Go to artist, Go to album), for the shell to open.
  opens: Vec<Card>,
  /// The folders unfolded in the Playlists tab (their URIs); kept while the window runs.
  folders: std::collections::HashSet<String>,
  /// How the sidebar's Playlists tab is ordered; the shell copies it from the Library page's state each frame.
  pub playlists_tab: crate::egui_ui::pages::Sidebar,
}

impl State {
  pub fn take_opens(&mut self) -> Vec<Card> {
    std::mem::take(&mut self.opens)
  }

  pub fn take_asked(&mut self) -> Vec<crate::egui_ui::keys::Cmd> {
    std::mem::take(&mut self.asked)
  }
}

/// The cover's side: as wide as the column allows, at least 160, and short enough that the list
/// keeps its room in a short window (`clamp(160, H - 88 - 222, W - 32)` in the mock).
pub fn cover_edge(window_height: f32, column_width: f32) -> f32 {
  let wide = column_width - SIDE_PADDING;
  let tall = window_height - BAR_AND_CHROME;
  tall.min(wide).max(COVER_MIN).round()
}

pub fn show(
  ui: &mut Ui,
  view: &Snapshot,
  state: &mut State,
  covers: &Covers,
  palette: &Palette,
  order: Order,
) -> Vec<Command> {
  let mut commands = Vec::new();
  ui.spacing_mut().item_spacing = Vec2::ZERO;
  let column = ui.available_width() + SIDE_PADDING;
  let edge = cover_edge(ui.ctx().content_rect().height(), column);
  // The cover and the title are the playback's; a restored one is dimmed like the bar.
  ui.scope(|ui| {
    if view.stale.playback {
      ui.multiply_opacity(STALE_OPACITY);
    }
    let cover = head::cover(
      ui,
      view,
      covers,
      palette,
      edge,
      playing::Out {
        commands: &mut commands,
        opens: &mut state.opens,
      },
    );
    if view.party.in_party()
      && head::party_badge(ui, palette, cover, view.party.members(), view.is_playing())
    {
      state.asked.push(crate::egui_ui::keys::Cmd::Party);
    }
    ui.add_space(TITLE_GAP);
    head::title(
      ui,
      view,
      palette,
      playing::Out {
        commands: &mut commands,
        opens: &mut state.opens,
      },
    );
    head::playing_from(ui, view, palette, &mut state.opens);
  });
  ui.add_space(TABS_GAP);
  queue_and_history(
    ui,
    view,
    state,
    covers,
    palette,
    Some(order),
    false,
    &mut commands,
  );
  commands
}

/// The cover alone, for the small layout.
pub use head::cover;

/// The Playlists | Queue | History switch and the list under it, filling the room the `ui` has
/// left. `playlists` is the library page's order for the Playlists tab (used while the sidebar follows it; `state.playlists_tab` says whether it does);
/// `None` leaves the tab out (the small layout).
#[allow(clippy::too_many_arguments)]
pub fn queue_and_history(
  ui: &mut Ui,
  view: &Snapshot,
  state: &mut State,
  covers: &Covers,
  palette: &Palette,
  playlists: Option<Order>,
  always_remove: bool,
  commands: &mut Vec<Command>,
) {
  // Without the tab a remembered Playlists choice shows the queue.
  if playlists.is_none() && state.tab == Tab::Playlists {
    state.tab = Tab::Queue;
  }
  let stale = match state.tab {
    Tab::Playlists => view.stale.library,
    Tab::Queue => view.stale.queue,
    Tab::History => view.stale.history,
  };
  if stale {
    ui.multiply_opacity(STALE_OPACITY);
  }
  // Only what was queued by hand counts, not the context's "Next from" tracks.
  let queued = view.queue.context_start();
  // Spotify's queue is asked for when its tab comes into view, never in a loop.
  let was_queue: bool = ui
    .data(|data| data.get_temp(Id::unique("now-last-tab-queue")))
    .unwrap_or(false);
  let is_queue = state.tab == Tab::Queue;
  ui.data_mut(|data| data.insert_temp(Id::unique("now-last-tab-queue"), is_queue));
  if is_queue && !was_queue {
    commands.push(Command::Load(crate::egui_ui::link::Load::Queue));
  }
  tabs::show(ui, palette, &mut state.tab, queued, playlists.is_some());
  match state.tab {
    Tab::Playlists => rail::show(
      ui,
      view,
      covers,
      palette,
      playlists.unwrap_or(Order {
        sort: Sort::Library,
        folders_first: true,
      }),
      state.playlists_tab,
      // `always_remove` is the small layout's list: there a click on a playlist plays it.
      always_remove,
      &mut state.folders,
      &mut state.opens,
      commands,
    ),
    Tab::Queue => lists::queue(
      ui,
      view,
      covers,
      palette,
      always_remove,
      commands,
      &mut state.opens,
    ),
    Tab::History => lists::history(
      ui,
      view,
      covers,
      palette,
      !always_remove,
      commands,
      &mut state.opens,
    ),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_cover_fills_the_column_in_a_tall_window() {
    assert_eq!(cover_edge(1000.0, 280.0), 248.0);
    assert_eq!(cover_edge(750.0, 280.0), 248.0);
  }

  #[test]
  fn a_short_window_shrinks_the_cover_before_it_squeezes_the_list() {
    // 560 high: 560 - 310 = 250 would still fit, 540 gives 230.
    assert_eq!(cover_edge(560.0, 280.0), 248.0);
    assert_eq!(cover_edge(540.0, 280.0), 230.0);
    assert_eq!(cover_edge(500.0, 280.0), 190.0);
  }

  #[test]
  fn the_cover_never_gets_smaller_than_160() {
    assert_eq!(cover_edge(400.0, 280.0), 160.0);
    assert_eq!(cover_edge(100.0, 280.0), 160.0);
  }
}
