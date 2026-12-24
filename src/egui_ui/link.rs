//! The two threads' meeting point. The engine publishes into [`Shared`]; the window clones
//! a [`Snapshot`] out of it at the start of each frame. Commands go the other way, as
//! [`Inbound`] values over an unbounded channel. Neither side ever waits for the other.

use super::cache::{PageKey, Pages};
use super::model::{item_key, Snapshot};
use super::onboarding::Questions;
use super::predict;
use super::viz::VizSlot;
use crate::core::action::Action;
use crate::core::plugin_api::TrackInfo;
use eframe::egui;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

/// What a region of the window asks for. Regions return these; they never touch the engine.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
  /// Run this action on the engine, the way the other frontends do.
  Act(Box<Action>),
  /// Answer the open first-run question with this `seq`.
  Answer { seq: u64, yes: bool },
  /// Fetch a page's data again, in the background.
  Load(Load),
  /// Read a collection page's saved snapshot from disk (the window does this itself, with no
  /// engine) so the page shows at once while the engine's answer is on its way.
  Restore(PageKey),
  /// Where the window's colours come from: spotagui's own setting, saved by the window.
  Colour(super::settings::Colouring),
  /// How much of the cover's colour the window takes, spotagui's own setting.
  ColourAmount(super::settings::ColourAmount),
  /// The lyrics timing offset in milliseconds, spotagui's own setting.
  LyricsOffset(i64),
  /// The visualizer page's style, spotagui's own setting.
  VizStyle(super::settings::VizStyle),
  /// The other visualizer style (the `V` key and the command).
  ToggleVizStyle,
  /// How calmly the visualizer follows the music, spotagui's own setting.
  VizSmoothing(super::settings::VizSmoothing),
  /// How the glow reacts to the music, spotagui's own setting.
  GlowStyle(super::settings::GlowStyle),
  /// The next glow style (the omnibox command).
  CycleGlowStyle,
  /// The top of the volume slider in percent of the engine's, spotagui's own setting.
  MaxVolume(u8),
  /// How far the wheel scrolls, in percent of the standard speed, spotagui's own setting.
  ScrollSpeed(u16),
  /// The Library's "Folders first", spotagui's own setting.
  FoldersFirst(bool),
  /// "spotagui controls playback" (experimental), spotagui's own setting; applies at once.
  ControlsPlayback(bool),
  /// One of the four Local files switches, spotagui's own setting; applies at once.
  LocalSwitch(LocalSwitch, bool),
  /// How the Local files page shows the music folder, spotagui's own setting; applies at once.
  LocalView(super::settings::LocalView),
  /// "Same order as the Library page" for the sidebar, spotagui's own setting.
  SidebarFollow(bool),
  /// The sidebar's own sort (used with the switch off), spotagui's own setting.
  SidebarSort(super::pages::SidebarSort),
  /// Whether pinned playlists lead the sidebar's own order, spotagui's own setting.
  SidebarPinnedFirst(bool),
  /// Whether folders lead the sidebar's own order, spotagui's own setting.
  SidebarFoldersFirst(bool),
  /// The Library's sort for the playlists, remembered in `settings.yml`.
  LibrarySort(super::pages::Sort),
  /// A collection page's sort changed: remember it under the page's key (`settings.yml`,
  /// `collection_sorts`); the page's own order forgets it.
  RememberSort(String, super::pages::TrackSort),
  /// Dismiss the engine's live error (a failed party start or join), through its own call.
  DismissError,
  /// Something only an `App` method does (there is no `Action` for it).
  Call(Call),
  /// A notice of the window's own, shown as the toast (the engine's messages come from it).
  Notice(Box<super::toast::Notice>),
  /// The next page of one kind of hit for the search page: `offset` is how many it holds. A new
  /// `query` starts the page's lists over (`App::request_search_page`). Not an `Action`, for the
  /// reason `Call` gives, and not a `Call` because the playlist edits own that enum.
  SearchPage {
    query: String,
    kind: crate::core::app::SearchKind,
    offset: usize,
  },
}

/// What the window asks for that no `Action` says: the edits of playlists and of the liked songs,
/// which leave one at a time and in order (`runtime/playlist_edits.rs`), and some `App` methods.
/// They are not `Action`s because a new `Action` variant forces an arm in the terminal's keymap.
#[derive(Debug, Clone, PartialEq)]
pub enum Call {
  /// One contiguous block (`count` items from `from`, whose first is `first_uri`) goes to the gap
  /// `insert_before`: places in Spotify's list as it is now, not rows (`edit::gap_place`).
  MovePlaylistItems {
    playlist: String,
    first_uri: String,
    from: usize,
    count: usize,
    insert_before: usize,
  },
  /// The tracks go in before the item at place `position` of Spotify's list, or at its end.
  AddTracksAt {
    playlist: String,
    uris: Vec<String>,
    position: Option<usize>,
  },
  /// A new name; the description is not touched.
  RenamePlaylist { playlist: String, name: String },
  /// A new description (empty clears it); the name is not touched.
  DescribePlaylist {
    playlist: String,
    description: String,
  },
  /// Asks for the description Spotify holds: the answer is [`Answer::Description`].
  ReadDescription { playlist: String },
  /// Deletes an own playlist or leaves another one (one call on Spotify). The window forgets it
  /// only when Spotify has done it: [`Answer::Deleted`].
  DeletePlaylist { playlist: String, name: String },
  /// Likes these tracks, or takes them out of the liked songs. Says which, unlike the engine's
  /// `Action::ToggleSaveTrack`: a second press never does the opposite.
  SetLiked { uris: Vec<String>, liked: bool },
  /// `App::play_spotify_queue_entry`: start the upcoming Spotify queue entry now. `index` is its
  /// place in Spotify's list (the native queue's rows are not counted).
  PlayQueueEntry { uri: String, index: usize },
  /// `App::remove_spotify_queue_entry`, addressed the same way.
  RemoveQueueEntry { uri: String, index: usize },
  /// `App::mixed_play_entry`: start the local song of the playing mixed playlist that the Queue
  /// tab lists, and go on with the playlist from it. `entry` is its place in the playlist's
  /// order and `uri` its entry; the order may have changed since the row was shown, so the
  /// engine looks `uri` up when `entry` no longer holds it.
  PlayQueueLocal { entry: usize, uri: String },
  /// Play next: `App::queue_next_many`, the tracks go in front of the own queue in this order (a
  /// selection keeps its row order; the next press plays before an earlier one).
  QueueNext(Vec<TrackInfo>),
  /// `App::request_switch`: start this list once the playing track and the own queue are done
  /// (replaces an earlier request). `start` is what its Play button does, `preview` the first
  /// songs the window holds of it.
  SwitchContext {
    uri: String,
    name: String,
    start: crate::core::app::SwitchStart,
    preview: Vec<TrackInfo>,
  },
  /// `App::cancel_context_switch`.
  CancelContextSwitch,
  /// `App::request_track_details`: everything Spotify says about the track, for the Info dialog;
  /// the runtime also starts publishing it.
  TrackDetails { uri: String },
  /// `core::driver::retry_lyrics`: the lyrics lookup of the playing track failed, ask again.
  RetryLyrics,
  /// A Smart DJ click (start or stop, a new order, continue the stored one) for the playing
  /// playlist or album. Run by the runtime, which owns the session.
  SmartDj(super::smartdj::DjCmd),
  /// `App::move_library_item`: a playlist or folder of the library goes before `before`, else to
  /// the end of folder `into`, else to the end of the top level.
  MoveLibraryItem {
    item: String,
    before: Option<String>,
    into: Option<String>,
  },
  /// Takes these tracks out of a playlist, every occurrence of each (the removal by uri, which
  /// needs no position).
  RemoveFromPlaylist {
    playlist: String,
    name: String,
    uris: Vec<String>,
  },
  /// Takes these rows out of a playlist, one `(uri, position)` per row, in a single request: the
  /// removal by position that also works for a local row (the engine's own action cannot read a
  /// `spotify:local:` uri). One request, so the positions all refer to the list as it is now.
  RemoveAt {
    playlist: String,
    items: Vec<(String, usize)>,
  },
  /// `App::mixed_play`: play a playlist that holds local songs from a row, the whole list in the
  /// order it plays in (or none, when the engine has to read it).
  PlayMixed(crate::core::app::MixedPlay),
  /// `App::sorted_play`: play a list in the order the table shows it (a sorted or filtered
  /// playlist or album, the Liked Songs, an artist's top tracks); the engine keeps that order.
  PlaySorted(crate::core::app::SortedStart),
  /// `App::sorted_expect_rest`, right after a [`Call::PlaySorted`]: the page was still loading.
  SortedRest(crate::core::app::ListRest),
  /// `App::sorted_set_controlled`: "spotagui controls playback" was switched; a list that plays
  /// goes on in the new mode.
  SortedControl(bool),
}

/// The list [`Call::SetLiked`] edits, as [`Call::edits`] names it.
pub const LIKED_LIST: &str = "liked";

impl Call {
  /// The list this call edits (a playlist's uri, or [`LIKED_LIST`]): such a call goes to the one
  /// ordered worker (`runtime/playlist_edits.rs`), and the engine's older content of that list is
  /// not shown over the edit while it is under way ([`Shared::editing`]).
  pub fn edits(&self) -> Option<&str> {
    match self {
      Call::MovePlaylistItems { playlist, .. }
      | Call::AddTracksAt { playlist, .. }
      | Call::RenamePlaylist { playlist, .. }
      | Call::DescribePlaylist { playlist, .. }
      | Call::DeletePlaylist { playlist, .. }
      | Call::RemoveFromPlaylist { playlist, .. }
      | Call::RemoveAt { playlist, .. } => Some(playlist),
      Call::SetLiked { .. } => Some(LIKED_LIST),
      _ => None,
    }
  }
}

/// What the engine's side hands back to the window's own state, beside the snapshot.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
  /// The description of a playlist as Spotify holds it, or why it could not be read.
  Description {
    playlist: String,
    text: Result<String, String>,
  },
  /// Spotify deleted (or left) the playlist: it leaves the window's history.
  Deleted { playlist: String },
}

/// The pages whose data the engine refreshes when the window opens them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Load {
  /// Made For You and the recently played tracks (the playlists and albums are Library's).
  Home,
  /// Playlists, saved albums, followed artists, saved podcasts and the liked songs' count.
  Library,
  /// Spotify's queue, for the Queue tab (it asks when it comes into view).
  Queue,
  /// Read the music folder again (Preferences' "Rescan", the Local files page's menu). Run by the
  /// runtime, which owns the list; it needs no Spotify session.
  LocalFiles,
}

impl Command {
  pub fn act(action: Action) -> Command {
    Command::Act(Box::new(action))
  }
}

/// What the engine's loop receives.
#[derive(Debug)]
pub enum Inbound {
  Action(Box<Action>),
  Load(Load),
  /// `App::clear_api_error`, the one way to dismiss the engine's error.
  DismissError,
  Call(Call),
  SearchPage {
    query: String,
    kind: crate::core::app::SearchKind,
    offset: usize,
  },
  Quit,
}

/// Runs a [`Call`] on the engine thread; the edits and what the runtime owns are not for here.
pub fn run_call(app: &mut crate::core::app::App, call: Call) {
  match call {
    Call::PlayQueueEntry { uri, index } => {
      app.play_spotify_queue_entry(uri, index);
      app.note_display_changes();
    }
    Call::RemoveQueueEntry { uri, index } => {
      app.remove_spotify_queue_entry(uri, index);
      app.note_display_changes();
    }
    Call::PlayQueueLocal { entry, uri } => {
      // A local song of a mixed playlist, else a row of a sorted list's continuation.
      if !app.mixed_play_entry(entry, &uri) {
        app.sorted_play_entry(entry, &uri);
      }
      app.note_display_changes();
    }
    Call::QueueNext(tracks) => {
      app.queue_next_many(tracks);
      app.refresh_up_next();
      app.note_display_changes();
    }
    Call::SwitchContext {
      uri,
      name,
      start,
      preview,
    } => {
      if app.request_switch(uri, name, start, preview) {
        app.request_switch_preview();
      }
      app.note_display_changes();
    }
    Call::CancelContextSwitch => {
      app.cancel_context_switch();
      app.note_display_changes();
    }
    Call::TrackDetails { uri } => app.request_track_details(&uri),
    Call::RetryLyrics => {
      crate::core::driver::retry_lyrics(app);
      app.note_display_changes();
    }
    Call::MoveLibraryItem { item, before, into } => app.move_library_item(item, before, into),
    Call::PlayMixed(play) => app.mixed_play(play),
    Call::PlaySorted(start) => {
      app.sorted_play(start);
      app.note_display_changes();
    }
    Call::SortedRest(rest) => app.sorted_expect_rest(rest),
    Call::SortedControl(on) => {
      app.sorted_set_controlled(on);
      app.note_display_changes();
    }
    // The runtime runs these itself (they are async requests): see `runtime::egui`.
    Call::MovePlaylistItems { .. }
    | Call::AddTracksAt { .. }
    | Call::RenamePlaylist { .. }
    | Call::DescribePlaylist { .. }
    | Call::ReadDescription { .. }
    | Call::DeletePlaylist { .. }
    | Call::SetLiked { .. }
    | Call::RemoveFromPlaylist { .. }
    | Call::RemoveAt { .. }
    | Call::SmartDj(_) => {}
  }
}

/// How many uris one add request carries.
const ADD_BATCH: usize = 100;

/// The requests an insert of `uris` before place `position` is: chunks of [`ADD_BATCH`], each with
/// the place it goes in before (it advances by what the earlier chunks added), none for the end.
pub fn add_requests(uris: &[String], position: Option<usize>) -> Vec<(Option<usize>, &[String])> {
  uris
    .chunks(ADD_BATCH)
    .enumerate()
    .map(|(n, chunk)| (position.map(|at| at + n * ADD_BATCH), chunk))
    .collect()
}

/// Which Local files switch a [`Command::LocalSwitch`] sets (Preferences > Library > Local files).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalSwitch {
  /// "Use local files": the master switch.
  Use,
  /// "Scan when spotagui starts".
  ScanAtStart,
  /// "Play local songs" inside Spotify playlists.
  PlayMixed,
  /// "Allow adding local songs" to Spotify playlists.
  AllowAdding,
}

/// The latest published state, plus the handle that wakes the window when it changes.
pub struct Shared {
  snapshot: Mutex<(Snapshot, predict::Layer)>,
  ctx: egui::Context,
  closed: AtomicBool,
  /// The visualizer's levels and watch flag: frame-rate data, outside the snapshot.
  pub viz: VizSlot,
  /// Which tracks the user's playlists hold: read by the window's marks, filled by both sides.
  pub membership: Arc<super::cache::Membership>,
  /// The Local files switches: the window writes them from its settings, the engine thread reads
  /// them each tick. Off until the window says otherwise, so nothing is read before it has.
  local: Mutex<super::settings::LocalSwitches>,
  /// The edits sent and not yet answered.
  edits: Mutex<Edits>,
}

/// The window's edits under way, and what their answers left behind.
#[derive(Default)]
struct Edits {
  /// How many edits of each list wait for their answer.
  open: HashMap<String, usize>,
  /// The descriptions read or written this session, by playlist: the engine has no field for them.
  descriptions: HashMap<String, String>,
  answers: Vec<Answer>,
}

impl Shared {
  pub fn new(ctx: egui::Context) -> Arc<Self> {
    Arc::new(Shared {
      snapshot: Mutex::default(),
      ctx,
      closed: AtomicBool::new(false),
      viz: VizSlot::default(),
      membership: Arc::default(),
      local: Mutex::new(super::settings::LocalSwitches::default()),
      edits: Mutex::default(),
    })
  }

  fn edits(&self) -> std::sync::MutexGuard<'_, Edits> {
    self.edits.lock().unwrap_or_else(PoisonError::into_inner)
  }

  /// An edit of `list` is on its way. Called before the window shows it.
  pub fn edit_sent(&self, list: &str) {
    *self.edits().open.entry(list.to_owned()).or_default() += 1;
  }

  /// An edit of `list` was answered; true when no other one is under way, so the list may be
  /// read again.
  pub fn edit_answered(&self, list: &str) -> bool {
    let mut edits = self.edits();
    let left = edits.open.get(list).map_or(0, |n| n.saturating_sub(1));
    if left == 0 {
      edits.open.remove(list);
    } else {
      edits.open.insert(list.to_owned(), left);
    }
    left == 0
  }

  /// Whether an edit of `list` waits for its answer: what the engine holds of the list is older
  /// than what the window shows.
  pub fn editing(&self, list: &str) -> bool {
    self.edits().open.contains_key(list)
  }

  pub fn set_description(&self, playlist: &str, text: &str) {
    self
      .edits()
      .descriptions
      .insert(playlist.to_owned(), text.to_owned());
  }

  /// The description of `playlist` as last read or written this session.
  pub fn description(&self, playlist: &str) -> Option<String> {
    self.edits().descriptions.get(playlist).cloned()
  }

  /// Leaves `answer` for the window's next frame and wakes it.
  pub fn answer(&self, answer: Answer) {
    self.edits().answers.push(answer);
    self.wake();
  }

  pub fn take_answers(&self) -> Vec<Answer> {
    std::mem::take(&mut self.edits().answers)
  }

  /// The Local files switches as the window last set them.
  pub fn local_switches(&self) -> super::settings::LocalSwitches {
    *self.local.lock().unwrap_or_else(PoisonError::into_inner)
  }

  /// The window's Local files switches, for the engine thread to read.
  pub fn set_local_switches(&self, switches: super::settings::LocalSwitches) {
    *self.local.lock().unwrap_or_else(PoisonError::into_inner) = switches;
  }

  /// A cheap copy (a handful of `Arc` clones) for one frame: what the window draws, with what a
  /// click will play laid over it (`predict.rs`).
  pub fn snapshot(&self) -> Snapshot {
    self.lock().0.clone()
  }

  /// The same as the engine published it, with no prediction: what the engine's side reads.
  pub fn engine_snapshot(&self) -> Snapshot {
    let held = self.lock();
    let mut snapshot = held.0.clone();
    held.1.engine(&mut snapshot);
    snapshot
  }

  /// Shows what `command` will play, before the engine answers.
  pub fn press(&self, command: &Command) {
    let now = Instant::now();
    {
      let mut held = self.lock();
      let (snapshot, layer) = &mut *held;
      let shown = snapshot.clone();
      layer.press(&shown, command, now);
      Self::stamped(&mut held, |_| {}, now);
    }
    self.ctx.request_repaint();
  }

  /// When the prediction has something to do with no news from the engine: a song's end, a time
  /// limit. The engine's loop sleeps to it and calls [`Shared::predict`].
  pub fn predict_due(&self) -> Option<Instant> {
    let held = self.lock();
    held.1.due(&held.0)
  }

  pub fn predict(&self) {
    self.update(|_| {});
  }

  /// Change the snapshot and wake the window.
  pub fn update(&self, change: impl FnOnce(&mut Snapshot)) {
    Self::stamped(&mut self.lock(), change, Instant::now());
    self.ctx.request_repaint();
  }

  /// Change the snapshot without waking the window (the playhead, which it interpolates).
  pub fn update_quietly(&self, change: impl FnOnce(&mut Snapshot)) {
    let mut held = self.lock();
    let before = item_key(&held.0.playback).map(|key| (key.0.to_owned(), key.1.map(str::to_owned)));
    Self::stamped(&mut held, change, Instant::now());
    let after = item_key(&held.0.playback).map(|key| (key.0.to_owned(), key.1.map(str::to_owned)));
    drop(held);
    // A song's end can be predicted from the playhead alone: that wakes the window.
    if before != after {
      self.ctx.request_repaint();
    }
  }

  /// Runs `change`, and stamps `item_changed` when it changed the playing item.
  fn stamped(
    held: &mut (Snapshot, predict::Layer),
    change: impl FnOnce(&mut Snapshot),
    now: Instant,
  ) {
    let (snapshot, layer) = held;
    let before = Arc::clone(&snapshot.playback);
    layer.around(snapshot, change, now);
    if item_key(&before) != item_key(&snapshot.playback) {
      snapshot.item_changed = now;
    }
  }

  /// Wake the window for a repaint without changing the snapshot (a new visualizer frame).
  pub fn wake(&self) {
    self.ctx.request_repaint();
  }

  /// Ask the window to close (a signal stopped the engine).
  pub fn close_window(&self) {
    self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
  }

  /// The window is closing: a blocked first-run question gives up.
  pub fn close(&self) {
    self.closed.store(true, Ordering::Relaxed);
  }

  pub fn is_closed(&self) -> bool {
    self.closed.load(Ordering::Relaxed)
  }

  fn lock(&self) -> std::sync::MutexGuard<'_, (Snapshot, predict::Layer)> {
    self.snapshot.lock().unwrap_or_else(PoisonError::into_inner)
  }
}

/// A track change that the window first draws later than this after it happened is stale: the
/// window was hidden (another workspace, minimised), so it shows the new track as it is, with no
/// animation. Why: a hidden window gets no frames, so the animations would start on return. The
/// age of the change is the test, never the gap between two drawn frames: egui draws nothing
/// while a visible window is idle, and the next track change after minutes of that is live and
/// must animate. A live change is drawn within a few frames (the engine's `update` wakes the
/// window at once), so the threshold only has to clear a busy frame.
pub const STALE_AFTER: Duration = Duration::from_millis(500);

/// Whether a change stamped at `changed` is stale at the frame drawn at `now`.
pub fn is_stale(changed: Instant, now: Instant) -> bool {
  now.saturating_duration_since(changed) > STALE_AFTER
}

/// The window's verdict on the playing item's latest change, made once at the first frame that
/// sees it and kept until the item changes again.
#[derive(Debug, Default)]
pub struct Change {
  seen: Option<Instant>,
  snap: bool,
}

impl Change {
  /// This frame's verdict: true while the latest change is a stale one. It holds for that whole
  /// change, so a texture or palette that arrives late still snaps instead of animating then.
  pub fn frame(&mut self, changed: Instant, now: Instant) -> bool {
    if self.seen != Some(changed) {
      self.seen = Some(changed);
      self.snap = is_stale(changed, now);
    }
    self.snap
  }
}

fn snap_id() -> egui::Id {
  egui::Id::unique("track-change-snaps")
}

/// Publishes the frame's verdict for the animations to read (see [`snapping`]).
pub fn set_snapping(ctx: &egui::Context, snap: bool) {
  ctx.data_mut(|data| data.insert_temp(snap_id(), snap));
}

/// Whether track-change animations go straight to their end state: the latest change happened
/// while the window was hidden. Every one of them asks this one question.
pub fn snapping(ctx: &egui::Context) -> bool {
  ctx.data(|data| data.get_temp(snap_id())).unwrap_or(false)
}

/// The window's half of the link.
pub struct UiLink {
  pub shared: Arc<Shared>,
  pub inbox: UnboundedSender<Inbound>,
  pub questions: Arc<Questions>,
}

/// The engine thread's half of the link.
pub struct EngineLink {
  pub shared: Arc<Shared>,
  pub pages: Arc<Pages>,
  pub inbox: UnboundedReceiver<Inbound>,
  pub questions: Arc<Questions>,
  /// spotagui's own settings: the startup question stores its answer there.
  pub settings: Arc<super::settings::SettingsHandle>,
}

/// Both halves of a new link, for the window `ctx` belongs to.
pub fn pair(
  ctx: egui::Context,
  language: crate::core::i18n::Language,
  pages: Arc<Pages>,
  settings: Arc<super::settings::SettingsHandle>,
) -> (UiLink, EngineLink) {
  let shared = Shared::new(ctx.clone());
  shared.membership.load(&pages);
  super::cache::share_membership(&ctx, &shared.membership);
  let questions = Arc::new(Questions::new(Arc::clone(&shared), language));
  let (tx, rx) = unbounded_channel();
  (
    UiLink {
      shared: Arc::clone(&shared),
      inbox: tx,
      questions: Arc::clone(&questions),
    },
    EngineLink {
      shared,
      pages,
      inbox: rx,
      questions,
      settings,
    },
  )
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::egui_ui::model::Phase;

  #[test]
  fn a_published_change_is_visible_to_the_next_snapshot_and_old_ones_keep_theirs() {
    let shared = Shared::new(egui::Context::default());
    let before = shared.snapshot();
    shared.update(|snapshot| snapshot.phase = Arc::new(Phase::Running));
    assert_eq!(*before.phase, Phase::Connecting);
    assert_eq!(*shared.snapshot().phase, Phase::Running);
  }

  #[test]
  fn a_long_insert_is_split_into_chunks_of_100_with_advancing_positions() {
    let uris: Vec<String> = (0..250).map(|n| format!("spotify:track:{n}")).collect();
    let shape = |position| -> Vec<(Option<usize>, usize)> {
      add_requests(&uris, position)
        .iter()
        .map(|(at, c)| (*at, c.len()))
        .collect()
    };
    assert_eq!(
      shape(Some(7)),
      [(Some(7), 100), (Some(107), 100), (Some(207), 50)]
    );
    assert_eq!(shape(None), [(None, 100), (None, 100), (None, 50)]);
    assert!(add_requests(&[], Some(3)).is_empty());
  }

  #[test]
  fn closing_is_seen_by_the_other_thread() {
    let shared = Shared::new(egui::Context::default());
    assert!(!shared.is_closed());
    shared.close();
    assert!(shared.is_closed());
  }

  #[test]
  fn a_change_of_the_playing_item_is_stamped_and_a_position_or_pause_is_not() {
    use crate::egui_ui::model::{NowPlaying, PlaybackView};
    let shared = Shared::new(egui::Context::default());
    let first = shared.snapshot().item_changed;
    std::thread::sleep(Duration::from_millis(5));
    let playing = |title: &str, is_playing: bool| {
      Arc::new(PlaybackView {
        item: Some(NowPlaying {
          title: title.into(),
          is_playing,
          ..NowPlaying::default()
        }),
        ..PlaybackView::default()
      })
    };
    shared.update(|snapshot| snapshot.playback = playing("A", true));
    let a = shared.snapshot().item_changed;
    assert!(a > first);
    std::thread::sleep(Duration::from_millis(5));
    shared.update(|snapshot| snapshot.playback = playing("A", false));
    assert_eq!(shared.snapshot().item_changed, a, "pausing is no change");
    shared.update_quietly(|snapshot| snapshot.playback = playing("B", false));
    assert!(shared.snapshot().item_changed > a);
  }

  #[test]
  fn a_change_first_drawn_long_after_it_happened_is_stale_and_one_drawn_at_once_is_live() {
    let changed = Instant::now();
    let mut change = Change::default();
    assert!(change.frame(changed, changed + Duration::from_secs(30)));
    let mut change = Change::default();
    assert!(!change.frame(changed, changed + Duration::from_millis(80)));
  }

  #[test]
  fn a_verdict_holds_for_the_whole_change_and_the_next_change_is_judged_afresh() {
    let first = Instant::now();
    let mut change = Change::default();
    assert!(change.frame(first, first + Duration::from_secs(30)));
    // A late texture or palette frames later: still the stale change's.
    assert!(change.frame(first, first + Duration::from_secs(31)));
    // The window then idles for minutes (egui draws nothing) and a live change follows.
    let second = first + Duration::from_secs(900);
    assert!(!change.frame(second, second + Duration::from_millis(40)));
    assert!(!change.frame(second, second + Duration::from_secs(5)));
  }

  #[test]
  fn the_animations_ask_the_frames_verdict_from_the_context() {
    let ctx = egui::Context::default();
    assert!(!snapping(&ctx));
    set_snapping(&ctx, true);
    assert!(snapping(&ctx));
    set_snapping(&ctx, false);
    assert!(!snapping(&ctx));
  }
}
