//! The Smart DJ session on the engine thread: reads the playing playlist's tracks, asks the engine
//! for their sound features, builds the order off the loop, and takes over the play order at a
//! track boundary. The rules are the pure functions of `egui_ui::smartdj`; this file only does the
//! I/O. One session at a time; it never edits a playlist. What outlives a session: the features it
//! fetched (also the "no analysis" answers) and each finished order with the position reached.

use crate::core::action::Action;
use crate::core::app::App;
use crate::egui_ui::cache::djorders::{self, StoredOrder};
use crate::egui_ui::cache::{features, Pages};
use crate::egui_ui::link::Shared;
use crate::egui_ui::model::{PlaybackEngine, Repeat, Snapshot};
use crate::egui_ui::smartdj::{self, DjCmd, DjView, Stage, Step};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

/// What the session's background work reports.
pub(super) enum Event {
  /// The playlist's tracks (None: could not be read).
  Read(String, Option<Vec<String>>),
  /// The order for the playlist.
  Ordered(String, Vec<String>),
}

/// How many newly analysed tracks, or how long, between two saves of a running analysis.
const SAVE_EVERY_TRACKS: usize = 20;
const SAVE_EVERY: Duration = Duration::from_secs(15);

struct Session {
  context: String,
  name: String,
  /// Reading, Analysing, Ordering, or Ready (the order exists).
  stage: Stage,
  /// The order is the stored one brought up to date, not a new random one.
  resume: bool,
  all: Vec<String>,
  order: Vec<String>,
  /// The part of `order` already handed to the player.
  sent: Range<usize>,
  /// The player was handed our list at some time and has not been seen back on the playlist: a
  /// finished order is still playing while a new one waits (`sent` is empty then).
  taken: bool,
  /// The player plays one of the sent tracks now (the button is "active", not "ready").
  live: bool,
  issued_at: Option<Instant>,
  /// Shuffle was on when the session began: it is turned back on at the end.
  restore_shuffle: bool,
  /// Shuffle has been seen off since the session began (the switch-off took effect).
  shuffle_seen_off: bool,
  /// Switched off after the order took over: the playlist resumes at the next track boundary.
  exiting: bool,
  done: usize,
  /// The engine is Soloist: the first hand-over is checked (it is built for it but unverified).
  soloist: bool,
  /// Set by the first hand-over under Soloist, until it is judged.
  verify: Option<Verify>,
  /// The track on at the last tick.
  playing: Option<String>,
  /// Since when nothing plays.
  gone_since: Option<Instant>,
  /// Uris the own queue held at earlier ticks: one of them playing is an interlude, not a stray.
  queued: HashSet<String>,
  /// Analysed tracks of the run at the last save, and when.
  saved_done: usize,
  saved_at: Instant,
}

/// What the first hand-over is judged against.
struct Verify {
  /// The place in the order it starts at.
  from: usize,
  since: Instant,
  /// The errors the engine showed before it, so an old one does not count.
  api_error: String,
  status: Option<String>,
}

pub(super) struct Dj {
  session: Option<Session>,
  tx: UnboundedSender<Event>,
  pages: Arc<Pages>,
  shown: DjView,
  /// The finished orders, newest last (`cache/djorders.rs`).
  orders: Vec<StoredOrder>,
  /// Saves run one at a time, each holding the whole cache, so the newest wins.
  saving: Arc<std::sync::Mutex<()>>,
}

impl Dj {
  pub(super) fn new(pages: Arc<Pages>, tx: UnboundedSender<Event>) -> Dj {
    Dj {
      session: None,
      tx,
      pages,
      shown: DjView::default(),
      orders: Vec::new(),
      saving: Arc::default(),
    }
  }

  /// Gives the engine's cache what earlier sessions saved, and loads the stored orders.
  pub(super) fn seed(&mut self, app: &mut App) {
    let saved = features::load(&self.pages);
    if !saved.is_empty() {
      app.seed_track_features(saved);
    }
    let missing = features::load_missing(&self.pages);
    if !missing.is_empty() {
      app.seed_track_features_missing(missing);
    }
    self.orders = djorders::load(&self.pages);
  }

  pub(super) fn toggle(&mut self, app: &mut App, snap: &Snapshot, cmd: DjCmd) {
    let stage = self.session.as_ref().map(|s| s.stage);
    let exiting = self.session.as_ref().is_some_and(|s| s.exiting);
    match smartdj::click(cmd, stage, exiting) {
      smartdj::Click::Start { resume } => self.start(app, snap, resume),
      smartdj::Click::Stop => self.stop(app),
      smartdj::Click::Keep => {
        if let Some(session) = self.session.as_mut() {
          session.exiting = false;
        }
      }
      smartdj::Click::Regenerate { resume } => self.regenerate(app, snap, resume),
      smartdj::Click::Ignore => {}
    }
  }

  fn start(&mut self, app: &mut App, snap: &Snapshot, resume: bool) {
    let playback = &snap.playback;
    let Some(context) = playback
      .context_uri
      .clone()
      .filter(|uri| uri.starts_with("spotify:playlist:") || uri.starts_with("spotify:album:"))
    else {
      app.set_status_message("Smart DJ works on a playing playlist or album", 5);
      return;
    };
    if resume && djorders::find(&self.orders, &context).is_none() {
      app.set_status_message("Smart DJ has no stored order for this one", 5);
      return;
    }
    let name = playback
      .context_label
      .as_ref()
      .map(|(_, name)| name.clone())
      .unwrap_or_default();
    // The DJ owns the order: shuffle would reshuffle every list it sends.
    let restore_shuffle = playback.shuffle;
    if restore_shuffle {
      app.apply(Action::SetShuffle(false));
    }
    self.session = Some(Session {
      context: context.clone(),
      name,
      stage: Stage::Reading,
      resume,
      all: Vec::new(),
      order: Vec::new(),
      sent: 0..0,
      taken: false,
      live: false,
      issued_at: None,
      restore_shuffle,
      shuffle_seen_off: !restore_shuffle,
      exiting: false,
      done: 0,
      soloist: snap.playback.engine == Some(PlaybackEngine::Soloist),
      verify: None,
      playing: playback.item.as_ref().and_then(|i| i.uri.clone()),
      gone_since: None,
      queued: HashSet::new(),
      saved_done: 0,
      saved_at: Instant::now(),
    });
    let tx = self.tx.clone();
    tokio::spawn(async move {
      let uris = if context.starts_with("spotify:album:") {
        super::read_album_uris(&context).await
      } else {
        super::read_uris(&context).await
      }
      .ok();
      let _ = tx.send(Event::Read(context, uris));
    });
  }

  /// A new order (or the stored one) while a session lives: once the order exists it is made
  /// again from the playing track and takes over at the next track boundary. While the session
  /// is still generating, the click changes nothing.
  fn regenerate(&mut self, app: &mut App, snap: &Snapshot, resume: bool) {
    let Some(session) = self.session.as_mut() else {
      return;
    };
    if session.stage != Stage::Ready {
      return;
    }
    if resume && djorders::find(&self.orders, &session.context).is_none() {
      return;
    }
    session.resume = resume;
    session.exiting = false;
    let start = snap.playback.item.as_ref().and_then(|i| i.uri.clone());
    self.begin_ordering(app, start);
  }

  /// Off: before the order took over it ends at once; after, the playlist resumes at the next
  /// track boundary (a new list is never cut into the current track).
  fn stop(&mut self, app: &mut App) {
    let Some(session) = self.session.as_mut() else {
      return;
    };
    if session.taken {
      session.exiting = true;
    } else {
      self.finish(app);
    }
  }

  fn finish(&mut self, app: &mut App) {
    if let Some(session) = self.session.take() {
      if session.stage == Stage::Analysing {
        // What the run found so far is saved, then the run stops.
        self.persist(app);
        app.cancel_track_features();
      }
      if session.restore_shuffle {
        app.apply(Action::SetShuffle(true));
      }
    }
  }

  pub(super) fn on_event(&mut self, app: &mut App, event: Event) {
    match event {
      Event::Read(context, uris) => {
        if self
          .session
          .as_ref()
          .is_none_or(|s| s.context != context || s.stage != Stage::Reading)
        {
          return;
        }
        let Some(uris) = uris else {
          app.set_status_message("Smart DJ could not read the tracks", 5);
          self.finish(app);
          return;
        };
        let mut seen = HashSet::new();
        let all: Vec<String> = uris
          .into_iter()
          .filter(|uri| uri.starts_with("spotify:track:") && seen.insert(uri.clone()))
          .collect();
        if all.len() < 2 {
          app.set_status_message("Smart DJ needs at least two tracks", 5);
          self.finish(app);
          return;
        }
        app.request_track_features(all.clone());
        let running = app.track_features_progress().running;
        let Some(session) = self.session.as_mut() else {
          return;
        };
        session.all = all;
        if running {
          let needed = app.track_features_progress().requested;
          app.set_status_message(format!("Smart DJ is analysing {needed} tracks"), 5);
          session.stage = Stage::Analysing;
        } else {
          // Everything is known already: no tick to wait for, no request to make.
          let start = session.playing.clone();
          self.begin_ordering(app, start);
        }
      }
      Event::Ordered(context, order) => {
        let Some(session) = self.session.as_mut().filter(|s| s.context == context) else {
          return;
        };
        session.order = order.clone();
        session.sent = 0..0;
        session.stage = Stage::Ready;
        let last = session.playing.clone();
        djorders::put(
          &mut self.orders,
          StoredOrder {
            context,
            order,
            last,
          },
          djorders::CAP,
        );
        djorders::store(&self.pages, &self.orders);
      }
    }
  }

  /// Builds the order off the loop, starting at `start`: a new random one, or the stored one
  /// brought up to date.
  fn begin_ordering(&mut self, app: &App, start: Option<String>) {
    let Some(session) = self.session.as_mut() else {
      return;
    };
    session.stage = Stage::Ordering;
    let known: HashMap<String, _> = session
      .all
      .iter()
      .filter_map(|uri| app.track_features(uri).map(|f| (uri.clone(), *f)))
      .collect();
    let all = session.all.clone();
    let context = session.context.clone();
    let stored = session
      .resume
      .then(|| djorders::find(&self.orders, &context).cloned())
      .flatten();
    let seed = rand::random::<u64>();
    let tx = self.tx.clone();
    tokio::task::spawn_blocking(move || {
      let known = |uri: &str| known.get(uri).copied();
      let order = match stored {
        Some(stored) => smartdj::continue_order(
          &stored.order,
          stored.last.as_deref(),
          &all,
          start.as_deref(),
          known,
        ),
        None => smartdj::plan(&all, start.as_deref(), known, seed),
      };
      let _ = tx.send(Event::Ordered(context, order));
    });
  }

  /// Saves what the run found (answers and "no analysis" ones), off the loop.
  fn persist(&mut self, app: &App) {
    if let Some(session) = self.session.as_mut() {
      session.saved_done = app.track_features_progress().done;
      session.saved_at = Instant::now();
    }
    let found = app.track_features_cached();
    let missing = app.track_features_missing();
    let pages = Arc::clone(&self.pages);
    let saving = Arc::clone(&self.saving);
    tokio::task::spawn_blocking(move || {
      let _one_at_a_time = saving.lock().unwrap_or_else(|e| e.into_inner());
      let merged = features::merge(features::load(&pages), found, features::CAP);
      features::store(&pages, &merged);
      let missing = features::merge_missing(features::load_missing(&pages), missing, features::CAP);
      features::store_missing(&pages, &missing);
    });
  }

  fn issue(&mut self, app: &mut App, from: usize) {
    let Some(session) = self.session.as_mut() else {
      return;
    };
    if from >= session.order.len() {
      return;
    }
    let first = !session.taken;
    session.sent = 0..session.order.len();
    session.taken = true;
    session.issued_at = Some(Instant::now());
    if session.soloist && first {
      session.verify = Some(Verify {
        from,
        since: Instant::now(),
        api_error: app.api_error().to_owned(),
        status: app
          .status_message_is_error()
          .then(|| app.status_message().unwrap_or_default().to_owned()),
      });
    }
    // The engine's list session keeps the order from here on; the DJ only plans and ends.
    app.sorted_play_uris(&session.order, from);
  }

  /// One engine tick.
  pub(super) fn tick(&mut self, app: &mut App, snap: &Snapshot, now: Instant) {
    let Some(session) = self.session.as_mut() else {
      return;
    };
    let playing = snap
      .playback
      .item
      .as_ref()
      .and_then(|item| item.uri.clone());
    if playing.is_some() {
      session.playing.clone_from(&playing);
    }
    // Shuffle: the DJ switched it off; the listener switching it on again wants it, so the DJ
    // steps aside and leaves it on.
    if !snap.playback.shuffle {
      session.shuffle_seen_off = true;
    } else if smartdj::shuffle_turned_on(session.shuffle_seen_off, true) {
      session.restore_shuffle = false;
      app.set_status_message("Smart DJ stopped: shuffle was switched on", 5);
      self.finish(app);
      return;
    }
    if let Some(verify) = &session.verify {
      let error = (!app.api_error().is_empty() && app.api_error() != verify.api_error)
        || (app.status_message_is_error() && app.status_message() != verify.status.as_deref());
      let sent = &session.order[verify.from..];
      let elapsed = verify.since.elapsed().as_millis() as u64;
      match smartdj::start_outcome(playing.as_deref(), sent, elapsed, error) {
        smartdj::Start::Waiting => return,
        smartdj::Start::Playing => session.verify = None,
        smartdj::Start::Failed => {
          // The player did not take the list: the session ends and shuffle comes back.
          app.set_error_status_message("Smart DJ could not start on this player", 6);
          self.finish(app);
          return;
        }
      }
    }
    // Nothing plays: a gap between tracks passes, a real stop ends the session.
    let Some(playing) = playing else {
      let since = *session.gone_since.get_or_insert(now);
      if smartdj::gone_for_good(now.saturating_duration_since(since).as_millis() as u64) {
        self.finish(app);
      }
      return;
    };
    session.gone_since = None;
    let interlude = !session.all.contains(&playing) && session.queued.contains(&playing);
    if session.all.contains(&playing) {
      session.queued.clear();
    }
    session.queued.extend(
      snap
        .queue
        .native
        .iter()
        .filter_map(|track| track.uri.clone()),
    );
    if smartdj::session_over(
      &playing,
      snap.playback.context_uri.as_deref(),
      &session.context,
      &session.all,
      session.taken,
      interlude,
    ) {
      self.finish(app);
      return;
    }
    if interlude {
      return;
    }
    // The listener started the playlist again (a click on a row): our list no longer plays.
    if session.taken
      && smartdj::returned_to_context(
        snap.playback.context_uri.as_deref(),
        &session.context,
        &playing,
        &session.order[session.sent.clone()],
        session.issued_at.map_or(u64::MAX, |at| {
          now.saturating_duration_since(at).as_millis() as u64
        }),
      )
    {
      session.taken = false;
      session.live = false;
      session.sent = 0..0;
      session.exiting = false;
    }
    match session.stage {
      Stage::Analysing => {
        let done = session
          .all
          .iter()
          .filter(|uri| app.track_features_known(uri))
          .count();
        session.done = done;
        let progress = app.track_features_progress();
        if !progress.running {
          self.persist(app);
          self.begin_ordering(app, Some(playing));
        } else if progress.done >= session.saved_done + SAVE_EVERY_TRACKS
          || (progress.done > session.saved_done
            && now.saturating_duration_since(session.saved_at) >= SAVE_EVERY)
        {
          self.persist(app);
        }
      }
      Stage::Ready => self.tick_on(app, snap, now, playing),
      _ => {}
    }
  }

  fn tick_on(&mut self, app: &mut App, snap: &Snapshot, now: Instant, playing: String) {
    let Some(session) = self.session.as_mut() else {
      return;
    };
    let item = snap.playback.item.as_ref();
    let is_playing = item.is_some_and(|i| i.is_playing);
    let duration = item.map_or(0, |item| u64::from(item.duration_ms));
    let at = snap.position.at(now, is_playing, duration as u32);
    let remaining = duration.saturating_sub(at);
    session.live = session
      .order
      .iter()
      .position(|uri| *uri == playing)
      .is_some_and(|i| session.sent.contains(&i));
    if session.live && djorders::reach(&mut self.orders, &session.context, &playing) {
      // One small write per track change; the page cache debounces and skips equal content.
      djorders::store(&self.pages, &self.orders);
      app.sorted_name_upcoming();
    }
    if session.exiting {
      if remaining <= smartdj::LEAD_MS && is_playing {
        let offset = smartdj::exit_offset(&session.all, &playing);
        let context = session.context.clone();
        if let Some(offset) = offset {
          app.apply(Action::PlayContext {
            uri: context,
            offset: Some(offset),
          });
        }
        self.finish(app);
      }
      return;
    }
    if smartdj::needs_replan(&session.order, &playing, session.taken, &session.all) {
      self.begin_ordering(app, Some(playing));
      return;
    }
    // Repeat-one is the listener's wish for this track: no hand-over cuts into it.
    if snap.playback.repeat == Repeat::Track {
      return;
    }
    if let Step::Issue { from } = smartdj::step(
      &session.order,
      &playing,
      remaining,
      &session.sent,
      is_playing,
    ) {
      self.issue(app, from);
    }
  }

  /// A Next press while the order plays: when the next track is not inside what was sent, the
  /// order from there plays now instead of the playlist's own next. True when it was handled.
  pub(super) fn intercept_next(&mut self, app: &mut App, snap: &Snapshot) -> bool {
    let Some(session) = self
      .session
      .as_ref()
      .filter(|s| s.stage == Stage::Ready && !s.exiting)
    else {
      return false;
    };
    let Some(playing) = snap.playback.item.as_ref().and_then(|i| i.uri.as_deref()) else {
      return false;
    };
    let Some(from) = smartdj::next_from(&session.order, playing, &session.sent) else {
      return false;
    };
    self.issue(app, from);
    true
  }

  /// What the window shows; pushed into the snapshot when it changed.
  pub(super) fn publish(&mut self, shared: &Shared) {
    let stored: Vec<String> = self.orders.iter().map(|o| o.context.clone()).collect();
    let view = match &self.session {
      Some(s) => DjView {
        stage: match s.stage {
          Stage::Ready if s.exiting => Stage::Stopping,
          Stage::Ready if s.live => Stage::Active,
          stage => stage,
        },
        name: s.name.clone(),
        done: s.done,
        total: s.all.len(),
        stored,
      },
      None => DjView {
        stored,
        ..DjView::default()
      },
    };
    if view != self.shown {
      self.shown = view.clone();
      shared.update(|snapshot| snapshot.smart_dj = Arc::new(view));
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::infra::network::IoEvent;

  #[test]
  fn the_order_goes_to_the_list_session_and_not_to_the_player_as_a_list() {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut app = App::new(tx, crate::core::user_config::UserConfig::new(), None);
    app.spotify_connected = true;
    app.enable_queue_delegation();
    let (events, _keep) = tokio::sync::mpsc::unbounded_channel();
    let dir = tempfile::tempdir().unwrap();
    let pages = Pages::open(dir.path().to_path_buf(), 1 << 20, Duration::from_millis(1));
    let mut dj = Dj::new(Arc::new(pages), events);
    let order: Vec<String> = (0..150)
      .map(|n| format!("spotify:track:{n:0>22}"))
      .collect();
    dj.session = Some(Session {
      context: "spotify:playlist:p".into(),
      name: String::new(),
      stage: Stage::Ready,
      resume: false,
      all: order.clone(),
      order: order.clone(),
      sent: 0..0,
      taken: false,
      live: false,
      issued_at: None,
      restore_shuffle: false,
      shuffle_seen_off: true,
      exiting: false,
      done: 0,
      soloist: true,
      verify: None,
      playing: Some(order[0].clone()),
      gone_since: None,
      queued: HashSet::new(),
      saved_done: 0,
      saved_at: Instant::now(),
    });
    dj.issue(&mut app, 1);
    // One song goes out; the session holds the whole order and hands on the next one.
    let sent: Vec<IoEvent> = rx.try_iter().collect();
    assert!(sent.iter().any(|event| matches!(
      event,
      IoEvent::StartPlayback(None, Some(uris), Some(0)) if *uris == order[1..2]
    )));
    assert!(sent
      .iter()
      .any(|event| matches!(event, IoEvent::GetPartyTracks(ids) if ids.len() == 50)));
    assert_eq!(app.sorted_order(), Some(order.clone()));
    assert_eq!(app.delegated_queue_uris(), order[2..3]);
    // Nothing more is due from the DJ, at any later song.
    let session = dj.session.as_ref().unwrap();
    let due = smartdj::step(&order, &order[120], 0, &session.sent, true);
    assert_eq!(due, Step::Wait);
  }
}
