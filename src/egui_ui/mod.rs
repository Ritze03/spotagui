//! spotagui's window: an eframe/egui frontend on the engine, which runs on its own thread
//! (see `runtime/egui.rs`). The window never locks `App`. State arrives as plain view structs
//! through [`link::Shared`]; clicks leave as [`link::Command`]s that this module hands to the
//! engine. Regions of the window live in `bar`, `now` and `content`, laid out by `shell`.

mod bar;
pub mod cache;
mod catalogue;
mod cheat;
mod collections;
mod content;
pub mod demo;
mod dirs;
mod edit;
pub mod engine_choice;
mod glyphs;
mod icon;
mod keys;
mod layout;
pub mod link;
pub mod local_match;
pub mod local_tree;
mod menu;
pub mod model;
mod nav;
mod now;
mod offline;
mod onboarding;
mod pages;
mod pagescroll;
mod prefs;
pub mod publish;
mod queue_locals;
mod remember;
mod scroll;
pub(crate) mod settings;
mod shell;
pub mod smartdj;
mod soloist;
mod spotify_link;
mod style;
mod theme;
mod toast;
mod trace;
pub mod viz;
mod viztrace;
pub mod volume;
mod widgets;

use cache::Covers;
use eframe::egui;
pub use link::{EngineLink, Inbound, Load};
pub use model::Phase;
pub use onboarding::Questions;
pub use settings::SettingsHandle;

use crate::core::action::{Action, SettingInput};
use anyhow::{anyhow, Result};
use link::{pair, Call, Command, UiLink};
use model::PLAYHEAD_REPAINT;
use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long closing the window waits for the engine to save its state and stop.
const ENGINE_STOP_GRACE: Duration = Duration::from_secs(12);

/// The engine thread, as the window sees it: a signal that it has stopped.
pub struct Engine {
  pub stopped: mpsc::Receiver<()>,
}

/// Where the creator callback leaves the engine for the code after the window closed.
type EngineSlot = Arc<Mutex<Option<(Engine, Arc<link::Shared>)>>>;

/// What the window is for.
pub enum Mode {
  /// Paint the first frame, report the time, and close. No engine, no lock, no network.
  Probe,
  /// The real window: `start` runs once the window exists and gets the engine's half of the link.
  Engine(Box<dyn FnOnce(EngineLink) -> Engine>),
  /// A development window with no engine: the views come from the page files in the folder (or
  /// the normal page cache), and [`offline::echo`] answers the controls in memory.
  Offline(Option<std::path::PathBuf>),
}

/// Opens the window and runs it until it is closed, then waits (bounded) for the engine to stop.
pub fn run_window(mode: Mode, began: Instant) -> Result<()> {
  let probe = matches!(mode, Mode::Probe);
  let offline = matches!(mode, Mode::Offline(_));
  let engine_slot: EngineSlot = Arc::default();
  let slot = Arc::clone(&engine_slot);
  let mut mode = Some(mode);
  // Our own folders and settings first: the window opens at the size it closed at (the probe
  // always measures the default one).
  let dirs = dirs::Dirs::resolve();
  let loaded = dirs
    .as_ref()
    .map_or_else(settings::Settings::default, |dirs| {
      settings::load(&dirs.config)
    });
  let viewport = egui::ViewportBuilder::default()
    .with_title("spotagui")
    .with_app_id("spotagui")
    .with_inner_size(remember::initial_size(
      loaded.window_size.filter(|_| !probe),
    ))
    .with_min_inner_size(layout::MIN_WINDOW);
  let options = eframe::NativeOptions {
    viewport,
    ..Default::default()
  };
  eframe::run_native(
    "spotagui",
    options,
    Box::new(move |cc| {
      style::install(&cc.egui_ctx);
      // The icon (`icon.rs`) is decoded off the first-frame path and sent when ready.
      let icon_ctx = cc.egui_ctx.clone();
      std::thread::spawn(move || {
        if let Some(icon) = icon::decode() {
          icon_ctx.send_viewport_cmd(egui::ViewportCommand::Icon(Some(Arc::new(icon))));
        }
      });
      glyphs::install(&cc.egui_ctx);
      let language = crate::core::i18n::system_language();
      // The caches open before the engine exists, so the last session's pages and covers are on
      // screen while it boots.
      let mut services = cache::Services::open(dirs.as_ref(), &loaded, &cc.egui_ctx, !probe);
      if let Some(Mode::Offline(Some(folder))) = &mode {
        services.pages = Arc::new(cache::Pages::open(
          folder.clone(),
          64 << 20,
          Duration::from_secs(1),
        ));
      }
      let own_caches = dirs.as_ref().map(|dirs| {
        prefs::audio::Own::new(&dirs.cache, loaded.cover_cache_mb, loaded.page_cache_mb)
      });
      let settings =
        settings::SettingsHandle::new(dirs.map(|dirs| dirs.config).unwrap_or_default(), loaded);
      let (ui_link, engine_link) = pair(
        cc.egui_ctx.clone(),
        language,
        Arc::clone(&services.pages),
        Arc::clone(&settings),
      );
      let restored = Instant::now();
      engine_link
        .shared
        .update_quietly(|snapshot| publish::restore(snapshot, &services.pages, restored));
      if offline {
        engine_link.shared.update_quietly(offline::seed);
        offline::seed_membership(&engine_link.shared);
      }
      if let Some(Mode::Engine(start)) = mode.take() {
        let shared = Arc::clone(&engine_link.shared);
        *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some((start(engine_link), shared));
      }
      let mut window = Window::new(
        ui_link,
        services.covers,
        settings,
        probe,
        began,
        Arc::clone(&services.pages),
      );
      window.offline = offline;
      window.shell.prefs.demo = offline;
      window.shell.prefs.own = own_caches.unwrap_or_default();
      if offline && (offline::wants_panel() || offline::prefs_open()) {
        window.shell.prefs.open(&cc.egui_ctx);
      }
      // The offline scenarios keep their screens unless they ask to see the panel open itself.
      window.shell.content.auto_opened = offline && !offline::wants_auto_panel();
      Ok(Box::new(window))
    }),
  )
  .map_err(|e| anyhow!("the window failed: {e}"))?;
  let engine = engine_slot
    .lock()
    .unwrap_or_else(PoisonError::into_inner)
    .take();
  if let Some((engine, shared)) = engine {
    // Before boot finished there is nothing to save, and a login may be waiting: do not linger.
    let grace = if matches!(*shared.snapshot().phase, Phase::Running) {
      ENGINE_STOP_GRACE
    } else {
      Duration::from_secs(1)
    };
    wait_for_engine(&engine.stopped, grace, stop_soloist);
  }
  Ok(())
}

/// How long the explicit Soloist stop may take, at most, when the engine did not stop in time.
const SOLOIST_STOP_BOUND: Duration = Duration::from_secs(3);

/// Waits up to `grace` for the engine's orderly shutdown (which stops Soloist itself). When it
/// does not come, `stop_soloist` runs with its own bound: a Soloist start the engine began while
/// it was still booting would otherwise outlive this process (its child is `kill_on_drop`, which
/// does not run on process exit). Either way this returns within `grace` plus that bound.
fn wait_for_engine(
  stopped: &mpsc::Receiver<()>,
  grace: Duration,
  stop_soloist: impl FnOnce(Duration),
) {
  if stopped.recv_timeout(grace).is_err() {
    log::warn!("the engine did not stop within {grace:?}; stopping Soloist and exiting");
    stop_soloist(SOLOIST_STOP_BOUND);
  }
}

/// Stops the Soloist supervisor from this thread: it refuses any later start, asks a running
/// child to leave and waits for it, at most `bound`. With no Soloist started it returns at once.
fn stop_soloist(bound: Duration) {
  let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
    .enable_time()
    .build()
  else {
    return;
  };
  // The supervisor's state is process-wide, so a runtime of our own can wait on it. The outer
  // timeout is the hard bound.
  let _ = runtime.block_on(tokio::time::timeout(
    bound,
    crate::infra::soloist::supervisor::stop(bound),
  ));
}

#[cfg(test)]
mod quit_tests {
  use super::*;

  #[test]
  fn an_engine_that_stops_in_time_needs_no_soloist_stop() {
    let (tx, rx) = mpsc::channel();
    tx.send(()).unwrap();
    let mut stopped = false;
    wait_for_engine(&rx, Duration::from_secs(5), |_| stopped = true);
    assert!(!stopped);
  }

  #[test]
  fn an_engine_that_does_not_stop_within_the_grace_gets_the_bounded_soloist_stop() {
    let (_tx, rx) = mpsc::channel::<()>();
    let began = Instant::now();
    let mut bound = None;
    wait_for_engine(&rx, Duration::from_millis(30), |b| bound = Some(b));
    assert_eq!(bound, Some(SOLOIST_STOP_BOUND));
    assert!(began.elapsed() < Duration::from_secs(2));
  }
}

/// The eframe app: draws the snapshot and passes commands on.
struct Window {
  link: UiLink,
  covers: Covers,
  /// The loaded settings and their setter.
  settings: Arc<settings::SettingsHandle>,
  shell: shell::State,
  /// Decides and fades the colours the regions draw with.
  themer: theme::Themer,
  /// Whether the playing item's latest change was missed (the window was hidden).
  change: link::Change,
  /// No engine: commands go to the in-memory echo.
  offline: bool,
  first_frame: FirstFrame,
  repaints: trace::RepaintTrace,
  /// The page snapshots on disk, read when a collection page opens.
  pages: Arc<cache::Pages>,
  /// What opening the remembered page asks of the engine, held until the engine runs.
  startup: Vec<Command>,
  /// The page `startup` is for: the user leaving it first cancels the commands.
  restored: Option<nav::Page>,
  /// The saved snapshots to read once the window runs (offline mode is known by then).
  restores: Vec<cache::PageKey>,
  /// The inner size of the window while it was last a normal one.
  normal_size: Option<[u32; 2]>,
  /// When the size and the page are written to the settings.
  size_write: remember::Debounce<[u32; 2]>,
  page_write: remember::Debounce<nav::Page>,
  /// The probe measures and leaves no trace.
  probe: bool,
  /// Renames sent and not yet settled: the playlist, its old name and when it was asked. An
  /// error toast soon after puts the old name back.
  renames: std::cell::RefCell<Vec<(String, String, Instant)>>,
  /// Adds to a playlist sent and not yet answered: an error toast soon after takes the row the
  /// window showed back (`edit::PendingAdd`).
  adds: std::cell::RefCell<Vec<edit::PendingAdd>>,
}

/// How long after a rename request an error toast still counts as its failure.
const RENAME_WINDOW: Duration = Duration::from_secs(15);

/// How long the size or the page must stay as it is before it is saved, and the least time
/// between two saves.
const REMEMBER_QUIET: Duration = Duration::from_millis(400);
const REMEMBER_GAP: Duration = Duration::from_secs(1);

impl Window {
  fn new(
    link: UiLink,
    covers: Covers,
    settings: Arc<settings::SettingsHandle>,
    probe: bool,
    began: Instant,
    pages: Arc<cache::Pages>,
  ) -> Self {
    let mut shell = shell::State::default();
    let saved = settings.get();
    shell.content.pages.seed_party_name(&saved.party_name);
    shell.content.pages.library.folders_first = saved.folders_first;
    shell.content.pages.library.seed_sort(saved.library_sort);
    shell.content.pages.library.tab = saved.sidebar();
    shell
      .content
      .pages
      .set_remembered_sorts(saved.collection_sorts.clone());
    // The last session's page opens instead of Home; the history holds just it.
    let mut startup = Vec::new();
    let mut restores = Vec::new();
    let mut restored = None;
    // The window's switches reach the engine thread before its first tick.
    link.shared.set_local_switches(saved.local_switches());
    model::set_adding_local(saved.local_switches().adds());
    pages::set_controls_playback(saved.controls_playback);
    // A remembered Local files page needs the feature: without it the Library opens instead.
    let page = saved
      .last_page
      .clone()
      .filter(|_| !probe)
      .map(|page| match page {
        nav::Page::LocalFiles | nav::Page::LocalFolder(_) if !saved.use_local_files => {
          nav::Page::Library
        }
        // A folder page only exists in the "Folders" view.
        nav::Page::LocalFolder(_) if !saved.local_switches().folders => nav::Page::LocalFiles,
        other => other,
      });
    if let Some(page) = page.clone().filter(|page| *page != nav::Page::Home) {
      let view = link.shared.snapshot();
      restored = Some(page.clone());
      for command in shell.content.pages.start_at(page, &view, Instant::now()) {
        // The saved snapshot is read at once; the engine's part waits until it runs.
        match command {
          Command::Restore(key) => restores.push(key),
          other => startup.push(other),
        }
      }
    }
    let size = remember::initial_size(saved.window_size.filter(|_| !probe));
    let size = [size[0].round() as u32, size[1].round() as u32];
    Window {
      link,
      covers,
      settings,
      shell,
      themer: theme::Themer::new(Instant::now()),
      change: link::Change::default(),
      offline: false,
      pages,
      startup,
      restored,
      restores,
      normal_size: Some(size),
      size_write: remember::Debounce::new(Some(size), REMEMBER_QUIET, REMEMBER_GAP),
      page_write: remember::Debounce::new(
        Some(page.unwrap_or(nav::Page::Home)),
        REMEMBER_QUIET,
        REMEMBER_GAP,
      ),
      probe,
      renames: Default::default(),
      adds: Default::default(),
      repaints: trace::RepaintTrace::new(Instant::now()),
      first_frame: FirstFrame {
        probe,
        began,
        drawn: false,
        reported: false,
      },
    }
  }

  /// A rename the engine refused (an error toast within [`RENAME_WINDOW`] of the request) puts the
  /// old name back; one that is old enough has settled with the engine's refreshed list.
  fn settle_renames(&self, view: &model::Snapshot) {
    let mut renames = self.renames.borrow_mut();
    if renames.is_empty() {
      return;
    }
    let failed = view.status.is_error || !view.status.api_error.is_empty();
    for (playlist, old, at) in renames.drain(..).collect::<Vec<_>>() {
      if at.elapsed() >= RENAME_WINDOW {
        continue;
      }
      if failed {
        let call = Call::RenamePlaylist {
          playlist,
          name: old,
        };
        self
          .link
          .shared
          .update(|snapshot| edit::optimistic(snapshot, &call, now::playing::known));
      } else {
        renames.push((playlist, old, at));
      }
    }
  }

  /// An add the engine refused (an error toast soon after the request) takes back the row the
  /// window showed at once: the playlist is read again. A refused local song also gets a notice
  /// that says so in plain words, because whether Spotify takes such entries at all is untested.
  fn settle_adds(&mut self, ctx: &egui::Context, view: &model::Snapshot) {
    if self.adds.borrow().is_empty() {
      return;
    }
    let failed = edit::settle_adds(&mut self.adds.borrow_mut(), &view.status, Instant::now());
    for add in failed {
      if !self.offline {
        let _ = self.link.inbox.send(Inbound::Call(Call::ReloadPlaylist {
          playlist: add.playlist.clone(),
        }));
      }
      if add.local {
        self
          .shell
          .raise_notice(ctx, toast::Notice::plain(edit::refused_text(&add.error)));
        ctx.request_repaint();
      }
    }
  }

  /// What the held startup commands are, once the engine runs: nothing when the user has left
  /// the remembered page before that.
  fn release_startup(&mut self, running: bool) -> Vec<Command> {
    let still_there = self.restored.as_ref() == Some(self.shell.content.pages.nav.current());
    if !still_there {
      self.startup.clear();
    }
    if running {
      std::mem::take(&mut self.startup)
    } else {
      Vec::new()
    }
  }

  /// Remembers the window's size and page: each is saved once it has held still (see
  /// [`remember::Debounce`]); a window with something waiting wakes itself to save it.
  fn remember(&mut self, ctx: &egui::Context, now: Instant) {
    if self.probe {
      return;
    }
    // The window's size is the screen rectangle's: Wayland gives no inner position, so egui's
    // `inner_rect` is empty there.
    let size = ctx.content_rect().size();
    let (maximized, fullscreen) = ctx.input(|input| {
      let viewport = input.viewport();
      (viewport.maximized, viewport.fullscreen)
    });
    self.normal_size = remember::normal_size(
      Some([size.x, size.y]),
      maximized,
      fullscreen,
      self.normal_size,
    );
    if let Some(size) = self
      .normal_size
      .and_then(|size| self.size_write.feed(size, now))
    {
      self
        .settings
        .update(|settings| settings.window_size = Some(size));
    }
    let page = self.shell.content.pages.nav.current().remembered();
    if let Some(page) = self.page_write.feed(page, now) {
      self
        .settings
        .update(|settings| settings.last_page = Some(page));
    }
    let wake = [self.size_write.wait(now), self.page_write.wait(now)]
      .into_iter()
      .flatten()
      .min();
    if let Some(wake) = wake {
      ctx.request_repaint_after(wake + Duration::from_millis(5));
    }
  }

  /// Reads a collection page's snapshot from disk (off the window's thread) and hands it to the
  /// page as stale content; offline there is no engine to confirm it, so it counts as fresh.
  fn restore(&self, key: cache::PageKey) {
    let pages = Arc::clone(&self.pages);
    let shared = Arc::clone(&self.link.shared);
    let stale = !self.offline || std::env::var_os(offline::STALE_ENV).is_some();
    std::thread::spawn(move || {
      if let Some(view) = pages.load::<model::CollectionView>(&key) {
        shared.update(|snapshot| {
          // The engine may have answered while the disk was read: its content stays.
          let held = snapshot
            .collections
            .slot(view.kind)
            .is_some_and(|held| held.key == view.key);
          if !held {
            if !stale {
              // Offline there is no engine to say which songs are liked: the snapshot's hearts stand.
              Arc::make_mut(&mut snapshot.liked).extend(view.liked.iter().cloned());
            }
            snapshot.cached = Arc::new(model::Cached::push(&snapshot.cached, view, stale));
          }
        });
      }
    });
  }

  fn dispatch(&self, ctx: &egui::Context, commands: Vec<Command>) {
    for command in commands {
      // The last guard: nothing that is not a Spotify track or a local entry goes into a playlist.
      let Some(command) = edit::vet(command) else {
        continue;
      };
      if !self.offline {
        let status = self.link.shared.snapshot().status;
        let pending = edit::PendingAdd::of(&command, &status, Instant::now());
        self.adds.borrow_mut().extend(pending);
      }
      edit::note_membership(
        &self.link.shared.membership,
        self.link.shared.snapshot().collections.playlist.as_deref(),
        &command,
      );
      match command {
        Command::Colour(colouring) => {
          self
            .settings
            .update(|settings| settings.colouring = colouring);
          // The theme reads the setting each frame: one more frame shows it.
          ctx.request_repaint();
        }
        Command::ColourAmount(amount) => {
          self
            .settings
            .update(|settings| settings.colour_amount = amount);
          ctx.request_repaint();
        }
        Command::VizStyle(style) => {
          self.settings.update(|settings| settings.viz_style = style);
          ctx.request_repaint();
        }
        Command::VizSmoothing(smoothing) => {
          self
            .settings
            .update(|settings| settings.viz_smoothing = smoothing);
          ctx.request_repaint();
        }
        Command::GlowStyle(style) => {
          self.settings.update(|settings| settings.glow_style = style);
          ctx.request_repaint();
        }
        Command::CycleGlowStyle => {
          self
            .settings
            .update(|settings| settings.glow_style = settings.glow_style.next());
          ctx.request_repaint();
        }
        Command::MaxVolume(percent) => {
          // The runtime sees the new cap on its next tick and sends the current volume again.
          self
            .settings
            .update(|settings| settings.max_volume = percent);
          ctx.request_repaint();
        }
        Command::ScrollSpeed(percent) => {
          self
            .settings
            .update(|settings| settings.scroll_percent = percent);
          ctx.request_repaint();
        }
        Command::ToggleVizStyle => {
          self
            .settings
            .update(|settings| settings.viz_style = settings.viz_style.other());
          ctx.request_repaint();
        }
        Command::LyricsOffset(ms) => {
          self
            .settings
            .update(|settings| settings.lyrics_offset_ms = ms);
          ctx.request_repaint();
        }
        Command::LocalSwitch(which, on) => {
          self.settings.update(|settings| match which {
            link::LocalSwitch::Use => settings.use_local_files = on,
            link::LocalSwitch::ScanAtStart => settings.local_scan_at_start = on,
            link::LocalSwitch::PlayMixed => settings.local_play_mixed = on,
            link::LocalSwitch::AllowAdding => settings.local_allow_adding = on,
          });
          // The engine reads them at its next tick, and the window's gates this frame.
          let switches = self.settings.get().local_switches();
          self.link.shared.set_local_switches(switches);
          model::set_adding_local(switches.adds());
          ctx.request_repaint();
        }
        Command::LocalView(view) => {
          self.settings.update(|settings| settings.local_view = view);
          self
            .link
            .shared
            .set_local_switches(self.settings.get().local_switches());
          ctx.request_repaint();
        }
        Command::FoldersFirst(on) => {
          self.settings.update(|settings| settings.folders_first = on);
          ctx.request_repaint();
        }
        Command::ControlsPlayback(on) => {
          self
            .settings
            .update(|settings| settings.controls_playback = on);
          pages::set_controls_playback(on);
          ctx.request_repaint();
        }
        Command::SidebarFollow(on) => {
          self
            .settings
            .update(|settings| settings.sidebar_follow_library = on);
          ctx.request_repaint();
        }
        Command::SidebarSort(sort) => {
          self
            .settings
            .update(|settings| settings.sidebar_sort = sort);
          ctx.request_repaint();
        }
        Command::SidebarPinnedFirst(on) => {
          self
            .settings
            .update(|settings| settings.sidebar_pinned_first = on);
          ctx.request_repaint();
        }
        Command::SidebarFoldersFirst(on) => {
          self
            .settings
            .update(|settings| settings.sidebar_folders_first = on);
          ctx.request_repaint();
        }
        Command::LibrarySort(sort) => {
          self
            .settings
            .update(|settings| settings.library_sort = sort);
        }
        Command::RememberSort(key, sort) => {
          self.settings.update(|settings| {
            if sort.is_original() {
              settings.collection_sorts.remove(&key);
            } else {
              settings.collection_sorts.insert(key, sort);
            }
          });
        }
        Command::PartyName(name) => {
          self.settings.update(|settings| settings.party_name = name);
        }
        Command::DismissError if self.offline => {
          self.link.shared.update(offline::dismiss_party_error);
        }
        Command::DismissError => {
          let _ = self.link.inbox.send(Inbound::DismissError);
        }
        Command::Answer { yes, .. } if self.offline => {
          // No engine and no settings file: only the screen changes.
          self
            .link
            .shared
            .update(|snapshot| offline::answer_startup_question(snapshot, yes));
        }
        Command::Act(action) if self.offline => {
          let now = Instant::now();
          self
            .link
            .shared
            .update(|snapshot| offline::echo(snapshot, &action, now));
        }
        Command::Restore(key) => self.restore(key),
        Command::Notice(_) => {}
        Command::SearchPage {
          query,
          kind,
          offset,
        } if self.offline => {
          let now = Instant::now();
          self
            .link
            .shared
            .update(|snapshot| offline::echo_search_page(snapshot, &query, kind, offset, now));
        }
        Command::SearchPage {
          query,
          kind,
          offset,
        } => {
          let _ = self.link.inbox.send(Inbound::SearchPage {
            query,
            kind,
            offset,
          });
        }
        Command::Call(call) if self.offline => {
          let now = Instant::now();
          self
            .link
            .shared
            .update(|snapshot| offline::echo_call(snapshot, &call, now));
        }
        Command::Call(call) => {
          if let Call::RenamePlaylist { playlist, .. } = &call {
            let old = self
              .link
              .shared
              .snapshot()
              .library
              .playlist_cards()
              .into_iter()
              .find(|card| &card.uri == playlist)
              .map(|card| card.name.clone());
            if let Some(old) = old {
              self
                .renames
                .borrow_mut()
                .push((playlist.clone(), old, Instant::now()));
            }
          }
          // The rows and the name are shown as the edit leaves them at once; the engine's own
          // reload replaces them when it answers.
          self
            .link
            .shared
            .update(|snapshot| edit::optimistic(snapshot, &call, now::playing::known));
          let _ = self.link.inbox.send(Inbound::Call(call));
        }
        Command::Load(_) if self.offline => {}
        Command::Load(load) => {
          let _ = self.link.inbox.send(Inbound::Load(load));
        }
        Command::Act(action) => {
          // Back to librespot in the panel: the startup question must not fight that choice.
          if let Action::SetSetting {
            id,
            value: SettingInput::Text(value),
          } = &*action
          {
            if engine_choice::is_switch_to_librespot(id, value) {
              self
                .settings
                .update(|settings| settings.keep_librespot = true);
            }
          }
          if matches!(
            &*action,
            Action::RemoveTrackFromPlaylist { .. } | Action::AddTrackToPlaylist { .. }
          ) {
            self
              .link
              .shared
              .update(|snapshot| edit::optimistic_action(snapshot, &action, now::playing::known));
          }
          let _ = self.link.inbox.send(Inbound::Action(action));
        }
        Command::Answer { seq, yes } => self.link.questions.answer(seq, yes),
      }
    }
  }
}

impl eframe::App for Window {
  fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
    self.first_frame.after_paint(ctx);
  }

  fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
    let now = Instant::now();
    for key in std::mem::take(&mut self.restores) {
      self.restore(key);
    }
    let view = self.link.shared.snapshot();
    link::set_snapping(ui.ctx(), self.change.frame(view.item_changed, now));
    self.settle_renames(&view);
    self.settle_adds(ui.ctx(), &view);
    // The cover of the opened album, artist or playlist tints the page; Home and Library are no
    // collection, so they have none.
    let opened = pages::opened_cover(self.shell.content.pages.nav.current(), &view);
    let sources = theme::Sources {
      mode: self.settings.get().colouring,
      amount: self.settings.get().colour_amount,
      opened: opened.as_deref(),
      context: now::playing::context_cover(&view),
      track: view
        .playback
        .item
        .as_ref()
        .and_then(|item| item.image_url.as_deref()),
    };
    let theme = self.themer.frame(ui.ctx(), &self.covers, sources, now);
    let settings = self.settings.get();
    // The Local files switches: the gates the window itself asks, and the copy the engine reads.
    let switches = settings.local_switches();
    model::set_adding_local(switches.adds());
    self.link.shared.set_local_switches(switches);
    // "spotagui controls playback": how the tables start a list this frame.
    pages::set_controls_playback(settings.controls_playback);
    if !switches.folders || !switches.enabled {
      // A folder page of the disk view has no place in the one list: Back and Forward never
      // land on one, and an open one gives way to the list.
      let commands = self
        .shell
        .content
        .pages
        .forget_local_folders(&view, Instant::now());
      self.dispatch(ui.ctx(), commands);
    }
    if !switches.enabled {
      // The page needs the feature: it leaves the history, and the window stands on the one
      // before it.
      let commands = self
        .shell
        .content
        .pages
        .forget_local_files(&view, Instant::now());
      self.dispatch(ui.ctx(), commands);
    }
    // The settings hold the value; the Library page reads it from its own state.
    self.shell.content.pages.library.folders_first = settings.folders_first;
    self.shell.content.pages.library.tab = settings.sidebar();
    self.shell.content.pages.library.local = switches;
    self
      .shell
      .content
      .pages
      .set_remembered_sorts(settings.collection_sorts.clone());
    let viz = pages::VizEnv {
      slot: &self.link.shared.viz,
      style: settings.viz_style,
      smoothing: settings.viz_smoothing,
      glow: settings.glow_style,
      synthetic: self.offline.then(offline::viz_source),
    };
    let commands = shell::show(
      ui,
      &view,
      &mut self.shell,
      &self.covers,
      &theme,
      settings.lyrics_offset_ms,
      settings.colouring,
      &viz,
      now,
    );
    let (notices, commands): (Vec<_>, Vec<_>) = commands
      .into_iter()
      .partition(|command| matches!(command, Command::Notice(_)));
    for command in notices {
      if let Command::Notice(notice) = command {
        self.shell.raise_notice(ui.ctx(), *notice);
        ui.ctx().request_repaint();
      }
    }
    self.dispatch(ui.ctx(), commands);
    let startup = self.release_startup(*view.phase == Phase::Running);
    self.dispatch(ui.ctx(), startup);
    self.remember(ui.ctx(), now);
    // A playing window moves the playhead twice a second; a paused or idle one never wakes itself.
    if view.is_playing() {
      ui.ctx().request_repaint_after(PLAYHEAD_REPAINT);
    }
    self.first_frame.ui_ran(ui.ctx());
    self.repaints.frame(ui.ctx(), now);
  }

  fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
    if !self.probe {
      // What is still waiting for its quiet time is saved now.
      let page = self.shell.content.pages.nav.current().remembered();
      let size = self.normal_size;
      self.settings.update(|settings| {
        settings.last_page = Some(page);
        if size.is_some() {
          settings.window_size = size;
        }
      });
      self.settings.wait_saved_for(Duration::from_secs(2));
    }
    self.link.shared.close();
    let _ = self.link.inbox.send(Inbound::Quit);
  }
}

#[cfg(test)]
mod window_tests {
  use super::*;

  #[test]
  fn the_colour_command_changes_the_colouring_the_theme_reads_and_saves_it() {
    let dir = tempfile::tempdir().unwrap();
    let settings =
      settings::SettingsHandle::new(dir.path().to_path_buf(), settings::Settings::default());
    let ctx = egui::Context::default();
    let pages = Arc::new(cache::Pages::open(
      dir.path().join("pages"),
      1 << 20,
      Duration::from_millis(1),
    ));
    let (ui_link, _engine) = pair(
      ctx.clone(),
      crate::core::i18n::Language::En,
      Arc::clone(&pages),
      Arc::clone(&settings),
    );
    let window = Window::new(
      ui_link,
      Covers::off(),
      Arc::clone(&settings),
      false,
      Instant::now(),
      pages,
    );
    assert_eq!(settings.get().colouring, settings::Colouring::PlaylistFirst);
    window.dispatch(&ctx, vec![Command::Colour(settings::Colouring::Off)]);
    assert_eq!(settings.get().colouring, settings::Colouring::Off);
    settings.wait_saved();
    assert_eq!(
      settings::load(dir.path()).colouring,
      settings::Colouring::Off
    );
  }

  /// Every command that goes into a playlist leaves through `Window::dispatch`: a local song
  /// reaches the engine as its `spotify:local:` entry, and a `file://` uri never does.
  #[test]
  fn no_command_leaves_the_window_with_a_file_uri_for_a_playlist() {
    let dir = tempfile::tempdir().unwrap();
    // The feature is on in this test: the adds below are the ones it lets through.
    let settings = settings::SettingsHandle::new(
      dir.path().to_path_buf(),
      settings::Settings {
        use_local_files: true,
        ..settings::Settings::default()
      },
    );
    let ctx = egui::Context::default();
    let pages = Arc::new(cache::Pages::open(
      dir.path().join("pages"),
      1 << 20,
      Duration::from_millis(1),
    ));
    let (ui_link, mut engine) = pair(
      ctx.clone(),
      crate::core::i18n::Language::En,
      Arc::clone(&pages),
      Arc::clone(&settings),
    );
    let window = Window::new(
      ui_link,
      Covers::off(),
      settings,
      false,
      Instant::now(),
      pages,
    );
    let entry = "spotify:local:Band:Album:Song:200";
    let file = "file:///music/a.mp3";
    let add = |track: &str| {
      Command::act(Action::AddTrackToPlaylist {
        playlist: "spotify:playlist:p".into(),
        track: track.into(),
      })
    };
    let insert = Command::Call(Call::AddTracksAt {
      playlist: "spotify:playlist:p".into(),
      uris: vec![file.into(), entry.into()],
      position: 0,
    });
    window.dispatch(&ctx, vec![add(file), add(entry), insert]);
    let mut sent = Vec::new();
    while let Ok(message) = engine.inbox.try_recv() {
      sent.push(message);
    }
    assert_eq!(sent.len(), 2, "the file add never left: {sent:?}");
    assert!(matches!(
      &sent[0],
      Inbound::Action(action) if matches!(&**action, Action::AddTrackToPlaylist { track, .. } if track == entry)
    ));
    assert!(matches!(
      &sent[1],
      Inbound::Call(Call::AddTracksAt { uris, .. }) if uris == &[entry.to_owned()]
    ));
    // Both adds wait for the engine's answer, so a refusal can take the shown row back.
    assert_eq!(window.adds.borrow().len(), 2);
    assert!(window.adds.borrow().iter().all(|add| add.local));
  }

  /// What leaves `Window::dispatch` for the three adds of a file, a local entry and an insert,
  /// under `settings`.
  fn adds_that_leave(settings: settings::Settings) -> usize {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings::SettingsHandle::new(dir.path().to_path_buf(), settings);
    let ctx = egui::Context::default();
    let pages = Arc::new(cache::Pages::open(
      dir.path().join("pages"),
      1 << 20,
      Duration::from_millis(1),
    ));
    let (ui_link, mut engine) = pair(
      ctx.clone(),
      crate::core::i18n::Language::En,
      Arc::clone(&pages),
      Arc::clone(&settings),
    );
    let window = Window::new(
      ui_link,
      Covers::off(),
      settings,
      false,
      Instant::now(),
      pages,
    );
    let entry = "spotify:local:Band:Album:Song:200";
    let add = |track: &str| {
      Command::act(Action::AddTrackToPlaylist {
        playlist: "spotify:playlist:p".into(),
        track: track.into(),
      })
    };
    let insert = Command::Call(Call::AddTracksAt {
      playlist: "spotify:playlist:p".into(),
      uris: vec![entry.into()],
      position: 0,
    });
    let spotify = add("spotify:track:t");
    window.dispatch(&ctx, vec![add(entry), insert, spotify]);
    let mut sent = 0;
    while engine.inbox.try_recv().is_ok() {
      sent += 1;
    }
    sent
  }

  #[test]
  fn local_adds_leave_only_with_the_feature_and_allow_adding_on_and_spotify_adds_always() {
    let on = settings::Settings {
      use_local_files: true,
      ..settings::Settings::default()
    };
    assert_eq!(adds_that_leave(on.clone()), 3);
    // The defaults: the feature is off, so only the Spotify track goes.
    assert_eq!(adds_that_leave(settings::Settings::default()), 1);
    // The feature on, "Allow adding local songs" off.
    let no_adding = settings::Settings {
      local_allow_adding: false,
      ..on
    };
    assert_eq!(adds_that_leave(no_adding), 1);
    model::set_adding_local(true);
  }

  /// Sends `DismissError` through the window and returns what reached the engine's inbox.
  fn dismiss_roundtrip(window: &Window, ctx: &egui::Context) -> Option<Inbound> {
    let (ui_link, mut engine) = pair(
      ctx.clone(),
      crate::core::i18n::Language::En,
      Arc::clone(&window.pages),
      Arc::clone(&window.settings),
    );
    let probe = Window::new(
      ui_link,
      Covers::off(),
      Arc::clone(&window.settings),
      false,
      Instant::now(),
      Arc::clone(&window.pages),
    );
    probe.dispatch(ctx, vec![Command::DismissError]);
    engine.inbox.try_recv().ok()
  }

  #[test]
  fn the_guest_name_is_saved_by_a_command_and_a_new_window_starts_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let settings =
      settings::SettingsHandle::new(dir.path().to_path_buf(), settings::Settings::default());
    let ctx = egui::Context::default();
    let pages = Arc::new(cache::Pages::open(
      dir.path().join("pages"),
      1 << 20,
      Duration::from_millis(1),
    ));
    let make = |settings: &Arc<settings::SettingsHandle>| {
      let (ui_link, _engine) = pair(
        ctx.clone(),
        crate::core::i18n::Language::En,
        Arc::clone(&pages),
        Arc::clone(settings),
      );
      Window::new(
        ui_link,
        Covers::off(),
        Arc::clone(settings),
        false,
        Instant::now(),
        Arc::clone(&pages),
      )
    };
    let window = make(&settings);
    assert_eq!(window.shell.content.pages.party_name(), "");
    assert!(matches!(
      dismiss_roundtrip(&window, &ctx),
      Some(Inbound::DismissError)
    ));
    window.dispatch(&ctx, vec![Command::PartyName("Mo".into())]);
    settings.wait_saved();
    let reloaded =
      settings::SettingsHandle::new(dir.path().to_path_buf(), settings::load(dir.path()));
    assert_eq!(make(&reloaded).shell.content.pages.party_name(), "Mo");
  }
}

#[cfg(test)]
mod remember_tests {
  use super::*;

  fn window_in(dir: &std::path::Path) -> (Window, Arc<settings::SettingsHandle>, egui::Context) {
    let settings = settings::SettingsHandle::new(dir.to_path_buf(), settings::load(dir));
    let ctx = egui::Context::default();
    let pages = Arc::new(cache::Pages::open(
      dir.join("pages"),
      1 << 20,
      Duration::from_millis(1),
    ));
    let (ui_link, _engine) = pair(
      ctx.clone(),
      crate::core::i18n::Language::En,
      Arc::clone(&pages),
      Arc::clone(&settings),
    );
    let window = Window::new(
      ui_link,
      Covers::off(),
      Arc::clone(&settings),
      false,
      Instant::now(),
      pages,
    );
    (window, settings, ctx)
  }

  #[test]
  fn the_window_opens_on_the_remembered_page_and_its_history_holds_just_that_page() {
    let dir = tempfile::tempdir().unwrap();
    let album = nav::Page::Album(nav::Target {
      id: "alb1".into(),
      title: "An album".into(),
      sub: String::new(),
      image_url: None,
    });
    let seed =
      settings::SettingsHandle::new(dir.path().to_path_buf(), settings::Settings::default());
    seed.update(|s| s.last_page = Some(album.clone()));
    seed.wait_saved();
    let (window, _, _) = window_in(dir.path());
    let nav = &window.shell.content.pages.nav;
    assert_eq!(*nav.current(), album);
    assert!(!nav.can_back() && !nav.can_forward());
    // The engine's part (the page's data) waits for the engine to run.
    assert!(!window.startup.is_empty());
  }

  #[test]
  fn a_remembered_local_files_page_opens_the_library_unless_the_feature_is_on() {
    for (on, expected) in [(false, nav::Page::Library), (true, nav::Page::LocalFiles)] {
      let dir = tempfile::tempdir().unwrap();
      let seed = settings::SettingsHandle::new(
        dir.path().to_path_buf(),
        settings::Settings {
          use_local_files: on,
          ..settings::Settings::default()
        },
      );
      seed.update(|s| s.last_page = Some(nav::Page::LocalFiles));
      seed.wait_saved();
      let (window, _, _) = window_in(dir.path());
      assert_eq!(
        *window.shell.content.pages.nav.current(),
        expected,
        "on: {on}"
      );
    }
  }

  #[test]
  fn a_remembered_folder_page_opens_only_in_the_folders_view() {
    let folder = nav::Page::LocalFolder("a/b".into());
    for (on, view, expected) in [
      (false, settings::LocalView::Folders, nav::Page::Library),
      (true, settings::LocalView::OneList, nav::Page::LocalFiles),
      (true, settings::LocalView::Folders, folder.clone()),
    ] {
      let dir = tempfile::tempdir().unwrap();
      let seed = settings::SettingsHandle::new(
        dir.path().to_path_buf(),
        settings::Settings {
          use_local_files: on,
          local_view: view,
          ..settings::Settings::default()
        },
      );
      let page = folder.clone();
      seed.update(|s| s.last_page = Some(page));
      seed.wait_saved();
      let (window, _, _) = window_in(dir.path());
      assert_eq!(
        *window.shell.content.pages.nav.current(),
        expected,
        "{on} {view:?}"
      );
    }
  }

  #[test]
  fn the_switch_commands_write_the_settings_and_reach_the_engines_copy_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let (window, _, ctx) = window_in(dir.path());
    let shared = Arc::clone(&window.link.shared);
    assert_eq!(shared.local_switches(), settings::LocalSwitches::default());
    assert!(
      !shared.local_switches().enabled,
      "off until the user turns it on"
    );
    use link::LocalSwitch::{AllowAdding, PlayMixed, ScanAtStart, Use};
    window.dispatch(
      &ctx,
      vec![
        Command::LocalSwitch(Use, true),
        Command::LocalSwitch(ScanAtStart, false),
        Command::LocalSwitch(PlayMixed, false),
        Command::LocalSwitch(AllowAdding, false),
      ],
    );
    let switches = shared.local_switches();
    assert!(switches.enabled && !switches.scan_at_start);
    assert!(!switches.play_mixed && !switches.allow_adding);
    assert_eq!(window.settings.get().local_switches(), switches);
  }

  #[test]
  fn the_held_commands_wait_for_the_engine_and_are_dropped_when_the_user_left_the_page_first() {
    let album = nav::Page::Album(nav::Target {
      id: "alb1".into(),
      title: "An album".into(),
      sub: String::new(),
      image_url: None,
    });
    let make = || {
      let dir = tempfile::tempdir().unwrap();
      let seed =
        settings::SettingsHandle::new(dir.path().to_path_buf(), settings::Settings::default());
      seed.update(|s| s.last_page = Some(album.clone()));
      seed.wait_saved();
      let (window, _, _) = window_in(dir.path());
      (window, dir)
    };
    let (mut waiting, _keep) = make();
    assert!(waiting.release_startup(false).is_empty());
    assert!(!waiting.release_startup(true).is_empty());
    assert!(waiting.release_startup(true).is_empty(), "sent once");
    let (mut left, _keep) = make();
    let view = left.link.shared.snapshot();
    left
      .shell
      .content
      .pages
      .open(nav::Page::Library, &view, Instant::now());
    assert!(left.release_startup(true).is_empty());
    assert!(left.startup.is_empty());
  }

  #[test]
  fn an_unknown_remembered_page_opens_home_and_keeps_the_other_settings() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
      dir.path().join("settings.yml"),
      "last_page: PageFromTheFuture\nviz_style: glow\nparty_name: Mo\n",
    )
    .unwrap();
    let (window, settings, _) = window_in(dir.path());
    assert_eq!(*window.shell.content.pages.nav.current(), nav::Page::Home);
    assert!(window.startup.is_empty());
    assert_eq!(settings.get().viz_style, settings::VizStyle::Glow);
    assert_eq!(window.shell.content.pages.party_name(), "Mo");
  }

  #[test]
  fn a_page_change_is_saved_once_it_has_held_still_and_not_before() {
    let dir = tempfile::tempdir().unwrap();
    let (mut window, settings, ctx) = window_in(dir.path());
    let view = window.link.shared.snapshot();
    let t0 = Instant::now();
    window
      .shell
      .content
      .pages
      .open(nav::Page::Library, &view, t0);
    let at = |window: &mut Window, ms: u64| {
      let mut output = ctx.run_ui(egui::RawInput::default(), |_| {
        window.remember(&ctx, t0 + Duration::from_millis(ms));
      });
      output.textures_delta.clear();
      settings.wait_saved();
    };
    at(&mut window, 0);
    at(&mut window, 200);
    assert_eq!(settings.get().last_page, None);
    at(&mut window, 450);
    assert_eq!(settings.get().last_page, Some(nav::Page::Library));
    assert_eq!(
      settings::load(dir.path()).last_page,
      Some(nav::Page::Library)
    );
  }

  #[test]
  fn the_window_size_is_saved_on_exit_and_a_maximised_size_is_not_what_is_saved() {
    let dir = tempfile::tempdir().unwrap();
    let (mut window, _settings, ctx) = window_in(dir.path());
    let t0 = Instant::now();
    let frame = |window: &mut Window, size: [f32; 2], maximized: bool| {
      let mut input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
          egui::Pos2::ZERO,
          egui::vec2(size[0], size[1]),
        )),
        ..Default::default()
      };
      let viewport = input.viewports.entry(egui::ViewportId::ROOT).or_default();
      viewport.maximized = Some(maximized);
      let mut output = ctx.run_ui(input, |_| window.remember(&ctx, t0));
      output.textures_delta.clear();
    };
    frame(&mut window, [900.0, 600.0], false);
    frame(&mut window, [1920.0, 1080.0], true);
    assert_eq!(window.normal_size, Some([900, 600]));
    eframe::App::on_exit(&mut window, None);
    assert_eq!(settings::load(dir.path()).window_size, Some([900, 600]));
  }
}

#[cfg(test)]
mod viz_style_tests {
  use super::*;

  #[test]
  fn the_style_commands_set_and_switch_the_saved_visualizer_style() {
    let dir = tempfile::tempdir().unwrap();
    let settings =
      settings::SettingsHandle::new(dir.path().to_path_buf(), settings::Settings::default());
    let ctx = egui::Context::default();
    let pages = Arc::new(cache::Pages::open(
      dir.path().join("pages"),
      1 << 20,
      Duration::from_millis(1),
    ));
    let (ui_link, _engine) = pair(
      ctx.clone(),
      crate::core::i18n::Language::En,
      Arc::clone(&pages),
      Arc::clone(&settings),
    );
    let window = Window::new(
      ui_link,
      Covers::off(),
      Arc::clone(&settings),
      false,
      Instant::now(),
      pages,
    );
    assert_eq!(settings.get().viz_style, settings::VizStyle::Bars);
    window.dispatch(&ctx, vec![Command::ToggleVizStyle]);
    assert_eq!(settings.get().viz_style, settings::VizStyle::Glow);
    window.dispatch(&ctx, vec![Command::VizStyle(settings::VizStyle::Bars)]);
    assert_eq!(settings.get().viz_style, settings::VizStyle::Bars);
    window.dispatch(&ctx, vec![Command::ToggleVizStyle]);
    settings.wait_saved();
    assert_eq!(
      settings::load(dir.path()).viz_style,
      settings::VizStyle::Glow
    );
  }
}

/// Measures the time to the end of the first painted frame: the frame after the first `ui` call
/// begins once the first one has been presented.
struct FirstFrame {
  probe: bool,
  began: Instant,
  drawn: bool,
  reported: bool,
}

impl FirstFrame {
  /// The first frame's `ui` ran: make sure another frame follows to see it presented.
  fn ui_ran(&mut self, ctx: &egui::Context) {
    if !self.drawn {
      self.drawn = true;
      ctx.request_repaint();
    }
  }

  fn after_paint(&mut self, ctx: &egui::Context) {
    if !self.drawn || self.reported {
      return;
    }
    self.reported = true;
    let line = trace::first_frame_line(trace::process_age(self.began));
    log::info!("{line}");
    if self.probe || std::env::var_os("SPOTAGUI_TRACE_STARTUP").is_some() {
      eprintln!("{line}");
    }
    if self.probe {
      ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
  }
}
