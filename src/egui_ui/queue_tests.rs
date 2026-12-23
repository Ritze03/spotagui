//! The own queue from end to end: the real `App` queue code and the real `queue_view` under a
//! model of Soloist, with every step of the event order written out: Soloist's report, the
//! cluster's echo, the queue read, the poll.
//!
//! `tick` runs the queue part of `Driver::tick` (the driver itself would write the user's
//! `last_session.yml`), `fetch` the success arm of `Network::get_queue`, `pump` what
//! `Network::set_user_queue` does with an answer. A model, not Soloist: that it plays only the
//! first song of a list with no context is the repo's own finding (`sort-play.md`).
use super::*;
use crate::core::action::Action;
use crate::core::app::{HandAnswer, PumpWait, QueueState, SortedStart};
use crate::core::test_helpers::queued_track;
use crate::infra::network::IoEvent;
use crate::infra::soloist::protocol::{Command, Event, PositionAnchor, Status};
use crate::infra::soloist::SoloistLink;
use std::sync::mpsc::Receiver;

/// The length of every song (`test_helpers::full_track`).
const SONG_MS: u64 = 180_000;
const PLAYLIST: &str = "spotify:playlist:37i9dQZF1DXcBWIGoYBM5M";

fn id(name: &str) -> String {
  format!("{name:0>22}")
}
fn uri(name: &str) -> String {
  format!("spotify:track:{}", id(name))
}
fn short(uri: &str) -> String {
  let id = uri.rsplit(':').next().unwrap();
  id.trim_start_matches('0').to_owned()
}
fn track(name: &str) -> TrackInfo {
  let mut t = queued_track(&uri(name), name);
  t.id = Some(id(name));
  t
}

/// What the player holds; also what the observer's cluster says after an echo.
#[derive(Clone, Default, Debug)]
struct State {
  now: String,
  group: Vec<String>,
  ctx: Vec<String>,
  in_playlist: bool,
}

struct Bench {
  app: App,
  rx: Receiver<IoEvent>,
  link: Arc<SoloistLink>,
  /// What the app sends past the pump, straight to Soloist's socket.
  socket: tokio::sync::mpsc::UnboundedReceiver<crate::infra::soloist::link::QueuedCommand>,
  player: State,
  cluster: State,
  /// Spotify refuses `set_queue` (403).
  refuse: bool,
  /// A new play empties the player's user queue (unknown of the real one, so both are tried).
  forgets: bool,
  /// The dealer's cluster update comes later than the answer of the command.
  lag: bool,
  /// The player plays the right song under the left one's name.
  swaps: Option<(String, String)>,
  /// The device the poll names.
  device: &'static str,
  /// Commands the player got, in words.
  sent: Vec<String>,
  /// Every song that started, in order.
  played: Vec<String>,
  mark: Option<String>,
  reported: Option<String>,
}

impl Bench {
  /// Song `c0` of a playlist plays on Soloist, `c1..c9` follow, nothing is queued.
  fn new() -> Self {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut app = App::new(
      tx,
      crate::core::user_config::UserConfig::new(),
      Some(std::time::SystemTime::now()),
    );
    app.spotify_connected = true;
    app.enable_queue_delegation();
    app.keep_up_next_fresh();
    let (link, socket) = SoloistLink::test_pair("soloist");
    app.install_soloist_link(link.clone());
    let player = State {
      now: uri("c0"),
      group: Vec::new(),
      ctx: playlist_from(1),
      in_playlist: true,
    };
    let mut bench = Self {
      app,
      rx,
      link,
      socket,
      cluster: player.clone(),
      player,
      refuse: false,
      forgets: false,
      lag: false,
      swaps: None,
      device: "soloist",
      sent: Vec::new(),
      played: Vec::new(),
      mark: None,
      reported: None,
    };
    bench.event(Event::Auth {
      logged_in: true,
      is_active: true,
    });
    bench.event(Event::Playback(Status::Playing));
    bench.report();
    bench.settle();
    bench.later();
    bench.settle();
    bench.sent.clear();
    bench.played.clear();
    bench
  }

  fn event(&mut self, event: Event) {
    self.app.apply_soloist_event(&self.link.clone(), &event);
  }
  /// Soloist's own report of the track that starts, and of its place.
  fn report(&mut self) {
    self.played.push(short(&self.player.now));
    self.event(Event::Track {
      uri: Some(self.player.now.clone()),
      is_episode: false,
    });
    self.at(0);
  }
  /// Soloist reports the playing song at `position_ms`.
  fn at(&mut self, position_ms: u64) {
    self.event(Event::Position(PositionAnchor {
      position_ms,
      timestamp_ms: chrono::Utc::now().timestamp_millis(),
      speed: 1.0,
    }));
  }
  /// The dealer brings the player's state to the observer.
  fn echo(&mut self) {
    self.cluster = self.player.clone();
  }
  /// `GetCurrentPlayback` answers from the cluster.
  fn poll(&mut self) {
    let id = self.cluster.now.rsplit(':').next().unwrap();
    let mut context = crate::core::test_helpers::playing_with_art(id, "");
    context.device.id = Some(self.device.into());
    if self.cluster.in_playlist {
      context.context = Some(rspotify::model::context::Context {
        uri: PLAYLIST.into(),
        href: String::new(),
        external_urls: Default::default(),
        _type: rspotify::model::Type::Playlist,
      });
    }
    self.app.poll_for_test(context);
  }
  /// The success arm of `Network::get_queue`.
  fn fetch(&mut self) {
    let named = |u: &String| PlayableInfo::Track(track(&short(u)));
    let state = QueueState {
      currently_playing: Some(named(&self.cluster.now)),
      queue: self
        .cluster
        .group
        .iter()
        .chain(&self.cluster.ctx)
        .take(20)
        .map(named)
        .collect(),
    };
    self.app.queue_fetch_finished();
    if !self.app.accept_fetched_queue(Some(&self.cluster.now)) {
      return;
    }
    self.app.queue = Some(state);
    self.app.set_queue_manual_count(self.cluster.group.len());
    self.app.reconcile_user_queue();
  }
  /// The queue part of `Driver::tick`, in its order.
  fn tick(&mut self) {
    let snapshot = crate::infra::media_metadata::tracking_playback_snapshot(&self.app);
    let now = snapshot.as_ref().and_then(|s| s.item_uri.clone());
    self.app.queue_watch(snapshot.as_ref());
    self.app.flush_user_queue();
    if self.mark != now {
      self.app.refresh_up_next();
    }
    self.mark = now;
    let reported = self.app.soloist_reported_uri();
    if reported != self.reported {
      if let Some(uri) = reported.as_deref() {
        self.app.queue_advance_to(uri);
        self.app.refresh_up_next();
      }
      self.reported = reported;
    }
    self
      .app
      .follow_up_next(snapshot.as_ref().and_then(|s| s.item_id.as_deref()));
    self.app.mixed_tick();
    self.app.sorted_tick();
  }
  /// What went to Soloist's socket at the press, before anything the pump still holds.
  fn socket(&mut self) {
    while let Ok(queued) = self.socket.try_recv() {
      if queued.command == Command::SkipNext {
        self.sent.push("next".into());
        self.goes_on();
      }
    }
  }
  /// The serial pump: every waiting command, in order.
  fn pump(&mut self) {
    loop {
      self.socket();
      let Ok(event) = self.rx.try_recv() else {
        return;
      };
      let wait = PumpWait::of(&event);
      match event {
        IoEvent::AddItemToQueue(u) => {
          self.sent.push(format!("add_to_queue {}", short(&u)));
          self.player.group.push(u);
          self.taken();
        }
        IoEvent::SetUserQueue(uris) => self.set_user_queue(uris),
        IoEvent::StartPlayback(context, Some(uris), at) => {
          let at = at.unwrap_or(0);
          let playlist = context.is_some() || self.app.ordered_start_context(&uris).is_some();
          self.sent.push(format!(
            "play {}{}",
            short(&uris[at]),
            if playlist { " in the playlist" } else { "" }
          ));
          self.player.now = uris[at].clone();
          self.player.in_playlist = playlist;
          self.player.ctx = if playlist {
            let from = playlist_from(0)
              .iter()
              .position(|u| *u == uris[at])
              .map_or(0, |at| at + 1);
            playlist_from(from)
          } else {
            // One song, and what Spotify's autoplay finds.
            vec![uri("auto")]
          };
          if self.forgets {
            self.player.group.clear();
          }
          self.starts();
          self.echo();
        }
        IoEvent::StartPlayback(Some(context), None, _) => {
          self.sent.push(format!("play {context}"));
          self.player.now = uri("c0");
          self.player.in_playlist = true;
          self.player.ctx = playlist_from(1);
          self.starts();
          self.echo();
        }
        IoEvent::PausePlayback => self.sent.push("pause".into()),
        IoEvent::GetQueue => self.fetch(),
        event => {
          self.app.soloist_transport(&event);
          self.socket();
        }
      }
      if let Some(wait) = wait {
        self.app.pump_finished(wait);
      }
    }
  }
  /// `Network::set_user_queue` with `infra/spotify/player.rs:set_user_queue` behind it.
  fn set_user_queue(&mut self, uris: Vec<String>) {
    let list: Vec<String> = uris.iter().map(|u| short(u)).collect();
    if self.refuse {
      self.sent.push(format!("set_queue {list:?} 403"));
      self.app.queue_push_answered(&uris, HandAnswer::Refused);
      return;
    }
    let known = self.app.queue_known_entries();
    let foreign = |u: &String| known.as_ref().is_some_and(|known| !known.contains(u));
    if self.cluster.group.iter().any(foreign) {
      self.app.queue_push_answered(&uris, HandAnswer::Foreign);
      return;
    }
    self.sent.push(format!("set_queue {list:?}"));
    self.player.group = uris.clone();
    self.taken();
    self.app.queue_push_answered(&uris, HandAnswer::Taken);
  }
  fn taken(&mut self) {
    if !self.lag {
      self.echo();
    }
    self.app.refresh_up_next();
  }
  /// The player's song is `player.now` from here on.
  fn starts(&mut self) {
    if let Some((from, to)) = &self.swaps {
      if self.player.now == *from {
        self.player.now = to.clone();
      }
    }
    self.report();
  }
  /// The player goes on to its next song; only Soloist's report is out yet.
  fn goes_on(&mut self) {
    self.player.now = if self.player.group.is_empty() {
      self.player.ctx.remove(0)
    } else {
      self.player.group.remove(0)
    };
    self.starts();
  }
  /// The playing song comes to its end: the app may act on it, else the player goes on.
  fn ends(&mut self) {
    let before = self.played.len();
    self.at(SONG_MS - 300);
    self.tick();
    self.pump();
    if self.played.len() == before {
      self.goes_on();
    }
  }
  /// The playing song ends and everything comes to rest.
  fn plays_through(&mut self) {
    self.settle();
    self.later();
    self.settle();
    self.ends();
    self.settle();
  }
  /// Minutes pass inside a song: no settle time and no wait is left.
  fn later(&mut self) {
    self.app.queue_time_passes();
  }
  /// Everything comes to rest, the poll included.
  fn settle(&mut self) {
    for _ in 0..8 {
      self.echo();
      self.poll();
      self.tick();
      self.pump();
    }
  }
  fn queue(&mut self, name: &str) {
    self.app.apply(Action::QueueTrack(track(name)));
    self.app.refresh_up_next();
  }
  fn play_row(&mut self, name: &str, position: usize) {
    self.app.apply(Action::PlayQueueItem {
      uri: uri(name),
      position,
    });
  }
  /// The "Next in queue" rows of the Queue tab.
  fn rows(&mut self) -> Vec<String> {
    self.app.note_display_changes();
    let view = queue_view(&self.app, &[]);
    (0..view.context_start())
      .filter_map(|at| view.row(at)?.uri)
      .map(|u| short(&u))
      .collect()
  }
  fn own(&self) -> Vec<String> {
    let uris = self.app.native_queue.iter();
    uris.filter_map(|t| t.uri.as_deref()).map(short).collect()
  }
  fn now(&self) -> String {
    short(&self.player.now)
  }
  /// Liked Songs from its first song: a list with no context, run by the app.
  fn liked(&mut self) {
    self.list(None, false);
  }
  fn list(&mut self, context: Option<&str>, controlled: bool) {
    self.app.sorted_play(SortedStart {
      context: context.map(str::to_owned),
      tracks: ["a", "b", "c", "d", "e"].map(track).to_vec(),
      offset: 0,
      sort: None,
      controlled,
    });
    self.settle();
    self.later();
    self.settle();
    self.sent.clear();
    self.played.clear();
  }
}

fn playlist_from(first: usize) -> Vec<String> {
  (first..10).map(|n| uri(&format!("c{n}"))).collect()
}

/// `x` is queued and in the player's hands.
fn x_handed() -> Bench {
  let mut b = Bench::new();
  b.queue("x");
  b.settle();
  b.later();
  b.settle();
  assert_eq!(b.player.group, [uri("x")]);
  b.sent.clear();
  b
}

// ---- whole stories ----

#[test]
fn three_songs_added_quickly_each_play_once_and_leave_the_queue_as_they_start() {
  for forgets in [false, true] {
    let mut b = Bench::new();
    b.forgets = forgets;
    for name in ["x", "y", "z"] {
      b.queue(name);
      assert_eq!(b.rows().last().map(String::as_str), Some(name), "at once");
      b.tick();
      b.pump();
    }
    assert_eq!(b.rows(), ["x", "y", "z"]);
    b.settle();
    assert_eq!(b.rows(), ["x", "y", "z"]);
    for left in [vec!["y", "z"], vec!["z"], vec![]] {
      b.plays_through();
      assert_eq!(b.rows(), left);
    }
    b.plays_through();
    assert_eq!(b.played, ["x", "y", "z", "c1"]);
    assert!(!b.sent.iter().any(|sent| sent.starts_with("play")));
  }
}

#[test]
fn the_queue_plays_through_in_every_kind_of_list_and_the_list_goes_on_at_its_place() {
  // Liked Songs, a sorted playlist, the same with spotagui in control.
  for (context, controlled) in [
    (None, false),
    (Some(PLAYLIST), false),
    (Some(PLAYLIST), true),
  ] {
    let mut b = Bench::new();
    b.list(context, controlled);
    // `b` is the list's next song and `d` one of its later ones: both play queued and in place.
    for name in ["x", "d", "b"] {
      b.queue(name);
      b.tick();
      b.pump();
      assert_eq!(b.rows().last().map(String::as_str), Some(name));
    }
    b.settle();
    assert_eq!(b.rows(), ["x", "d", "b"]);
    for _ in 0..7 {
      b.plays_through();
    }
    assert_eq!(
      b.played,
      ["x", "d", "b", "b", "c", "d", "e"],
      "{context:?} {controlled}"
    );
    assert!(b.rows().is_empty());
  }
}

#[test]
fn play_next_goes_first_in_the_order_of_the_selection() {
  let mut b = x_handed();
  b.app.queue_next_many(vec![track("n1"), track("n2")]);
  b.settle();
  assert_eq!(b.rows(), ["n1", "n2", "x"]);
  for _ in 0..4 {
    b.plays_through();
  }
  assert_eq!(b.played, ["n1", "n2", "x", "c1"]);
}

#[test]
fn one_song_queued_twice_plays_twice_and_not_a_third_time() {
  let mut b = x_handed();
  b.queue("x");
  b.settle();
  assert_eq!(b.rows(), ["x", "x"]);
  b.plays_through();
  assert_eq!(b.rows(), ["x"]);
  b.plays_through();
  assert!(b.rows().is_empty());
  b.plays_through();
  assert_eq!(b.played, ["x", "x", "c1"]);
}

#[test]
fn one_song_queued_twice_is_taken_off_by_a_next_in_its_middle() {
  let mut b = x_handed();
  b.queue("x");
  b.plays_through();
  b.later();
  b.at(60_000);
  b.settle();
  b.app.next_track();
  b.settle();
  assert!(b.rows().is_empty());
  assert_eq!(b.played, ["x", "x"]);
}

#[test]
fn a_phones_songs_join_the_end_of_the_queue_whatever_waits_in_it() {
  for own in [vec!["x"], vec!["x", "y"]] {
    let mut b = Bench::new();
    for name in &own {
      b.queue(name);
    }
    b.settle();
    // Nothing tells the app that the player's queue changed.
    b.player.group.extend([uri("p1"), uri("p2")]);
    for _ in 0..own.len() + 3 {
      b.plays_through();
    }
    let mut want = own.clone();
    want.extend(["p1", "p2", "c1"]);
    assert_eq!(b.played, want);
  }
}

#[test]
fn a_phones_song_is_taken_over_while_a_list_of_ours_plays_also_one_of_the_list() {
  for name in ["phone", "d"] {
    let mut b = Bench::new();
    b.liked();
    b.player.group.push(uri(name));
    b.plays_through();
    assert_eq!((b.now(), b.own()), ("b".into(), vec![name.to_owned()]));
    b.plays_through();
    b.plays_through();
    assert_eq!(b.played, ["b", name, "c"]);
  }
}

#[test]
fn a_refused_hand_over_is_sent_again_and_the_song_is_neither_doubled_nor_lost() {
  let mut b = Bench::new();
  b.refuse = true;
  b.queue("x");
  b.queue("y");
  b.settle();
  assert_eq!(
    b.sent,
    ["set_queue [\"x\"] 403"],
    "it waits before it asks again"
  );
  assert_eq!(b.rows(), ["x", "y"]);
  b.refuse = false;
  b.later();
  b.settle();
  assert_eq!(b.player.group, [uri("x")]);
  for _ in 0..3 {
    b.plays_through();
  }
  assert_eq!(b.played, ["x", "y", "c1"]);
}

#[test]
fn a_song_the_player_never_takes_starts_at_the_songs_end_and_the_playlist_goes_on_after_it() {
  let mut b = Bench::new();
  b.refuse = true;
  b.queue("x");
  for _ in 0..6 {
    b.settle();
    b.later();
  }
  assert_eq!(b.sent.len(), 4, "a few tries, then none: {:?}", b.sent);
  b.plays_through();
  assert_eq!(b.played, ["x"], "no wrong song is heard first");
  assert!(b.rows().is_empty());
  b.plays_through();
  b.plays_through();
  assert_eq!(b.played, ["x", "c1", "c2"]);
}

#[test]
fn a_song_a_controlled_list_cannot_hand_over_starts_at_the_songs_end() {
  let mut b = Bench::new();
  b.liked();
  b.refuse = true;
  b.queue("x");
  for _ in 0..3 {
    b.plays_through();
  }
  assert_eq!(b.played, ["x", "b", "c"]);
}

#[test]
fn a_command_soloist_refuses_says_so() {
  let mut b = Bench::new();
  b.event(Event::Error("no permission".into()));
  let shown = b.app.status_message().map(str::to_owned);
  assert!(shown.is_some_and(|text| text.contains("no permission")));
}

// ---- the start of a song ----

#[test]
fn a_song_that_plays_is_not_handed_over_again() {
  // The queue read answers before the poll, and the other way round.
  for poll_first in [false, true] {
    let mut b = x_handed();
    b.ends();
    b.echo();
    if poll_first {
      b.poll();
    }
    b.tick();
    b.pump();
    assert!(b.rows().is_empty(), "off the list as it starts");
    b.tick();
    b.pump();
    b.settle();
    assert!(
      !b.sent.iter().any(|sent| sent.contains('x')),
      "{:?}",
      b.sent
    );
    b.plays_through();
    assert_eq!(b.played, ["x", "c1"]);
  }
}

#[test]
fn a_song_skipped_before_any_poll_saw_it_does_not_come_back() {
  let mut b = x_handed();
  b.app.next_track();
  b.pump();
  b.app.next_track();
  b.pump();
  b.settle();
  assert_eq!((b.now(), b.own()), ("c1".into(), vec![]));
  assert_eq!(b.sent, ["next", "next"]);
}

#[test]
fn next_right_after_an_add_plays_the_added_song() {
  let mut b = Bench::new();
  b.queue("x");
  b.app.next_track();
  b.settle();
  assert_eq!(b.played, ["x"]);
}

#[test]
fn a_song_the_player_swaps_for_another_version_leaves_the_queue_and_plays_once() {
  let mut b = x_handed();
  b.swaps = Some((uri("x"), uri("xr")));
  b.plays_through();
  assert!(b.rows().is_empty());
  b.plays_through();
  assert_eq!(b.played, ["xr", "c1"]);
}

#[test]
fn a_swapped_song_that_was_started_by_us_leaves_the_queue_too() {
  let mut b = x_handed();
  b.swaps = Some((uri("x"), uri("xr")));
  // The player forgets its queue and goes on in the playlist: the head is started.
  b.player.group.clear();
  b.goes_on();
  b.settle();
  assert_eq!((b.now(), b.own()), ("xr".into(), vec![]));
}

#[test]
fn a_song_picked_on_a_phone_in_the_middle_of_another_is_not_taken_for_the_queued_one() {
  let mut b = x_handed();
  b.at(60_000);
  b.tick();
  b.player.now = uri("picked");
  b.starts();
  assert_eq!(b.own(), ["x"]);
}

// ---- starts ----

#[test]
fn a_queued_song_played_now_leaves_the_queue_and_the_playlist_goes_on() {
  for (forgets, behind) in [(false, false), (true, false), (false, true)] {
    let mut b = x_handed();
    b.forgets = forgets;
    if behind {
      b.queue("y");
    }
    b.play_row("x", 0);
    b.settle();
    assert_eq!(b.sent[0], "next", "the playlist is not replaced");
    let mut want = vec!["x"];
    if behind {
      assert_eq!(b.rows(), ["y"]);
      b.plays_through();
      want.push("y");
    }
    assert!(b.rows().is_empty());
    b.plays_through();
    want.push("c1");
    assert_eq!(b.played, want);
  }
}

#[test]
fn a_later_row_played_now_is_handed_first() {
  let mut b = x_handed();
  b.queue("y");
  b.queue("z");
  b.settle();
  b.play_row("y", 1);
  b.settle();
  assert_eq!((b.now(), b.rows()), ("y".into(), vec!["z".to_owned()]));
  b.plays_through();
  b.plays_through();
  assert_eq!(b.played, ["y", "z", "c1"]);
}

#[test]
fn play_now_keeps_the_running_list_which_goes_on_at_its_place() {
  for refuse in [false, true] {
    for (context, controlled) in [
      (None, false),
      (Some(PLAYLIST), false),
      (Some(PLAYLIST), true),
    ] {
      let mut b = Bench::new();
      b.list(context, controlled);
      b.refuse = refuse;
      b.queue("x");
      b.play_row("x", 0);
      b.settle();
      assert!(b.app.sorted_order().is_some());
      assert_eq!(b.now(), "x");
      assert!(b.rows().is_empty());
      b.plays_through();
      b.plays_through();
      assert_eq!(
        b.played,
        ["x", "b", "c"],
        "{refuse} {context:?} {controlled}"
      );
    }
  }
}

#[test]
fn play_now_of_a_song_the_player_refuses_starts_it_and_next_returns_to_the_playlist() {
  let mut b = Bench::new();
  b.refuse = true;
  b.queue("x");
  b.play_row("x", 0);
  b.settle();
  assert_eq!(b.now(), "x");
  b.app.next_track();
  b.settle();
  assert_eq!(b.now(), "c1");
  assert!(b.player.in_playlist);
}

#[test]
fn the_song_of_two_quick_starts_stays_and_the_queue_waits() {
  let mut b = x_handed();
  b.app.start_playback_uris(vec![uri("s1")], Some(0));
  b.app.start_playback_uris(vec![uri("s2")], Some(0));
  b.settle();
  assert_eq!((b.now(), b.own()), ("s2".into(), vec!["x".to_owned()]));
  b.plays_through();
  assert_eq!(b.played, ["s1", "s2", "x"]);
}

#[test]
fn a_start_of_the_playing_song_does_not_excuse_the_next_wrong_song() {
  let mut b = x_handed();
  b.app.start_playback_uris(vec![uri("c0")], Some(0));
  b.settle();
  // The player forgot the queued song and goes its own way.
  b.player.group.clear();
  b.goes_on();
  b.settle();
  assert_eq!(b.now(), "x");
}

// ---- what the Queue tab lists ----

#[test]
fn the_lists_next_song_never_shows_as_a_queued_row() {
  let mut b = Bench::new();
  b.liked();
  assert_eq!(b.player.group, [uri("b")]);
  assert!(b.rows().is_empty());
  b.queue("x");
  assert_eq!(b.rows(), ["x"], "at the click");
  b.pump();
  b.tick();
  assert_eq!(b.rows(), ["x"], "on its way");
  b.pump();
  b.settle();
  assert_eq!(b.rows(), ["x"]);
}

#[test]
fn the_preview_starts_with_the_song_that_comes_next_while_a_queued_one_plays() {
  let mut b = Bench::new();
  b.liked();
  b.queue("x");
  b.plays_through();
  let shown = b.app.sorted_upcoming(3).unwrap_or_default();
  let shown: Vec<&str> = shown.iter().map(|(_, t)| t.name.as_str()).collect();
  assert_eq!(shown, ["b", "c", "d"]);
}

#[test]
fn a_late_cluster_update_reaches_the_list_without_a_song_change() {
  let mut b = Bench::new();
  b.lag = true;
  b.player.group.push(uri("phone"));
  b.queue("x");
  for _ in 0..3 {
    b.tick();
    b.pump();
  }
  b.echo();
  b.later();
  for _ in 0..3 {
    b.tick();
    b.pump();
  }
  assert_eq!(b.rows(), ["x"]);
  assert_eq!(
    b.app.queue_manual_count(),
    1,
    "the read after the settle time"
  );
}

#[test]
fn clear_takes_out_what_only_spotifys_queue_holds() {
  let mut b = Bench::new();
  b.player.group.push(uri("left"));
  b.echo();
  b.app.queue = None;
  b.app.refresh_up_next();
  // The read lists it; nothing took it over yet.
  b.tick();
  b.pump();
  b.app.native_queue.clear();
  b.app.apply(Action::ClearQueue);
  assert!(b.rows().is_empty());
  b.settle();
  b.later();
  b.settle();
  assert!(b.rows().is_empty() && b.player.group.is_empty());
}

#[test]
fn a_removed_song_stays_away_when_the_removal_is_refused_first() {
  let mut b = x_handed();
  b.refuse = true;
  b.app.apply(Action::RemoveFromQueue {
    uri: uri("x"),
    position: 0,
  });
  b.settle();
  assert!(b.rows().is_empty());
  b.refuse = false;
  b.later();
  b.settle();
  b.plays_through();
  assert_eq!(b.played, ["c1"]);
}

// ---- another device ----

fn phone_plays() -> Bench {
  let mut b = Bench::new();
  b.device = "phone";
  b.event(Event::Auth {
    logged_in: true,
    is_active: false,
  });
  b.settle();
  b.later();
  b.sent.clear();
  b
}

#[test]
fn a_phone_that_plays_by_itself_keeps_its_queue() {
  let mut b = phone_plays();
  b.player.group = ["p1", "p2", "p3"].map(uri).to_vec();
  b.app.refresh_up_next();
  b.settle();
  assert_eq!(b.player.group.len(), 3);
  assert!(b.own().is_empty() && b.sent.is_empty());
  assert_eq!(b.rows(), ["p1", "p2", "p3"]);
}

#[test]
fn a_left_over_own_queue_does_not_cut_into_a_phone() {
  let mut b = phone_plays();
  b.app.native_queue = vec![track("x")];
  b.player.now = uri("c1");
  b.settle();
  assert_eq!((b.now(), b.own()), ("c1".into(), vec!["x".to_owned()]));
  assert!(b.sent.is_empty());
}

#[test]
fn a_song_added_while_a_phone_plays_goes_to_the_phones_queue_in_order() {
  let mut b = phone_plays();
  b.app.queue_next_many(vec![track("n1"), track("n2")]);
  b.settle();
  assert_eq!(b.sent, ["add_to_queue n1", "add_to_queue n2"]);
  assert_eq!(b.rows(), ["n1", "n2"]);
}

#[test]
fn a_song_queued_into_our_list_on_another_device_plays_out() {
  for context in [None, Some(PLAYLIST)] {
    let mut b = phone_plays();
    b.list(context, false);
    if context.is_some() {
      // The phone plays the playlist in the order it was sent.
      b.player.ctx = ["b", "c", "d", "e"].map(uri).to_vec();
    }
    b.queue("x");
    // No report of Soloist's: the poll alone says what plays.
    for _ in 0..3 {
      b.settle();
      b.goes_on();
      b.settle();
    }
    assert_eq!(b.played[0], "x", "{context:?}");
    assert_eq!(b.played.iter().filter(|name| *name == "x").count(), 1);
    assert!(b.app.sorted_order().is_some() && b.own().is_empty());
  }
}

#[test]
fn after_a_sleep_no_song_starts_until_soloist_names_its_place() {
  let mut b = Bench::new();
  b.liked();
  b.app.queue = None;
  b.at(60_000);
  // The machine slept: by the wall clock alone the song would be at its end.
  b.link.clock_jumped(-119_700);
  b.tick();
  b.pump();
  assert!(b.sent.is_empty(), "{:?}", b.sent);
  b.at(SONG_MS - 300);
  b.tick();
  b.pump();
  assert_eq!(b.sent, ["play b"]);
}

#[test]
fn a_song_queued_right_after_a_song_change_in_a_controlled_list_plays_once() {
  // Before the poll knows of the change, and with the cluster late.
  for lag in [false, true] {
    let mut b = Bench::new();
    b.liked();
    b.lag = lag;
    b.ends();
    assert_eq!(b.now(), "b");
    b.queue("x");
    b.tick();
    b.pump();
    b.tick();
    b.pump();
    for _ in 0..3 {
      b.plays_through();
    }
    assert_eq!(b.played, ["b", "x", "c", "d"], "lag {lag}");
    assert!(b.rows().is_empty());
  }
}

#[test]
fn nothing_is_handed_over_while_the_cluster_still_names_the_song_before_the_start() {
  let mut b = Bench::new();
  let before = b.cluster.clone();
  b.app.sorted_play(SortedStart {
    context: None,
    tracks: ["a", "b", "c"].map(track).to_vec(),
    offset: 0,
    sort: None,
    controlled: true,
  });
  b.pump();
  // Soloist reported the new song; the observer still has the old playlist.
  b.cluster = before;
  b.poll();
  for _ in 0..3 {
    b.tick();
    b.pump();
  }
  assert_eq!(b.sent, ["play a"]);
  b.settle();
  assert_eq!(b.player.group, [uri("b")]);
}

#[test]
fn a_song_twice_in_a_row_in_a_list_plays_twice_and_then_the_next() {
  for controlled in [false, true] {
    let mut b = Bench::new();
    b.app.sorted_play(SortedStart {
      context: Some(PLAYLIST.to_owned()),
      tracks: ["a", "a", "b", "c"].map(track).to_vec(),
      offset: 0,
      sort: None,
      controlled,
    });
    b.settle();
    if !controlled {
      // The player holds the list as sent.
      b.player.ctx = ["a", "b", "c"].map(uri).to_vec();
      b.echo();
      b.app.refresh_up_next();
      b.settle();
    }
    b.sent.clear();
    b.played.clear();
    for _ in 0..3 {
      b.plays_through();
    }
    assert_eq!(b.played, ["a", "b", "c"], "{controlled}");
    let started = b.sent.iter().any(|sent| sent.starts_with("play"));
    assert!(!started, "gapless: {:?}", b.sent);
  }
}

#[test]
fn a_pending_switch_starts_after_the_own_queue_also_at_the_end_of_a_list() {
  for songs in [1, 5] {
    let mut b = Bench::new();
    b.app.sorted_play(SortedStart {
      context: None,
      tracks: ["a", "b", "c", "d", "e"][..songs]
        .iter()
        .map(|name| track(name))
        .collect(),
      offset: 0,
      sort: None,
      controlled: true,
    });
    b.settle();
    b.queue("x");
    let next = "spotify:playlist:next".to_owned();
    b.app.request_context_switch(next, "Next".to_owned());
    b.played.clear();
    b.plays_through();
    b.plays_through();
    assert_eq!(b.played, ["x", "c0"], "{songs}");
    assert!(b.app.pending_context_switch().is_none());
  }
}

#[test]
fn a_transfer_in_the_window_takes_the_list_and_its_next_song_along() {
  let mut b = Bench::new();
  b.liked();
  let to = |b: &mut Bench, device: &'static str| {
    b.app
      .dispatch(IoEvent::TransferPlaybackToDevice(device.to_owned(), true));
    b.device = device;
    b.event(Event::Auth {
      logged_in: true,
      is_active: device == "soloist",
    });
    // The new device starts with the song alone.
    b.player.group.clear();
    b.settle();
    b.later();
    b.settle();
    assert!(b.app.sorted_order().is_some(), "{device}");
    assert_eq!(b.player.group, [uri("b")], "{device}");
  };
  to(&mut b, "phone");
  to(&mut b, "soloist");
}

#[test]
fn a_list_started_on_a_phone_ends_ours_and_the_phone_keeps_no_song_of_it() {
  let mut b = Bench::new();
  b.liked();
  b.device = "phone";
  b.event(Event::Auth {
    logged_in: true,
    is_active: false,
  });
  // The phone plays a song that is also in our list.
  b.player.now = uri("a");
  b.player.in_playlist = true;
  b.player.ctx = playlist_from(3);
  b.settle();
  assert!(b.app.sorted_order().is_none());
  assert!(b.player.group.is_empty(), "{:?}", b.player.group);
}

#[test]
fn a_controlled_playlist_is_named_as_what_plays_though_the_player_knows_one_song() {
  let mut b = Bench::new();
  b.list(Some(PLAYLIST), true);
  assert_eq!(
    context_shown(&b.app, Some(uri("a"))).as_deref(),
    Some(PLAYLIST)
  );
  assert_eq!(context_shown(&b.app, None).as_deref(), Some(PLAYLIST));
  let album = Some("spotify:album:x".to_owned());
  assert_eq!(context_shown(&b.app, album.clone()), album);
}

/// Every kind of list a Spotify song can play in, each started the way the window starts it.
fn playing(kind: &str) -> Bench {
  let mut b = Bench::new();
  match kind {
    "playlist" => {}
    // Liked Songs, an artist's Popular list and the search's songs: a list with no context.
    "liked" => b.liked(),
    "sorted" => b.list(Some(PLAYLIST), false),
    "controlled" => b.list(Some(PLAYLIST), true),
    "one song" => {
      b.app
        .dispatch(IoEvent::StartPlayback(None, Some(vec![uri("s")]), Some(0)));
      b.settle();
    }
    other => panic!("{other}"),
  }
  b.queue("x");
  b.queue("y");
  b.later();
  b.settle();
  b.played.clear();
  b
}

const KINDS: [&str; 5] = ["playlist", "liked", "sorted", "controlled", "one song"];

#[test]
fn a_switch_from_any_list_starts_after_the_queue_at_a_songs_end() {
  for kind in KINDS {
    let mut b = playing(kind);
    let next = "spotify:playlist:next".to_owned();
    assert!(b.app.request_context_switch(next, "Next".to_owned()));
    for _ in 0..3 {
      b.plays_through();
    }
    assert_eq!(b.played, ["x", "y", "c0"], "{kind}");
    assert!(b.app.pending_context_switch().is_none(), "{kind}");
  }
}

#[test]
fn next_goes_through_the_queue_and_then_to_the_switch_from_any_list() {
  for kind in KINDS {
    let mut b = playing(kind);
    let next = "spotify:playlist:next".to_owned();
    b.app.request_context_switch(next, "Next".to_owned());
    for _ in 0..3 {
      b.app.next_track();
      b.pump();
      b.settle();
      b.later();
      b.settle();
    }
    assert_eq!(b.played, ["x", "y", "c0"], "{kind}");
    assert!(b.app.pending_context_switch().is_none(), "{kind}");
  }
}

#[test]
fn a_cancelled_switch_leaves_the_list_as_it_was_and_a_second_one_replaces_the_first() {
  let mut b = playing("playlist");
  b.app
    .request_context_switch("spotify:playlist:next".to_owned(), "Next".to_owned());
  assert!(b.app.cancel_context_switch());
  for _ in 0..3 {
    b.plays_through();
  }
  assert_eq!(b.played, ["x", "y", "c1"]);
  b.sent.clear();
  b.app
    .request_context_switch("spotify:playlist:next".to_owned(), "Next".to_owned());
  b.app
    .request_context_switch("spotify:album:other".to_owned(), "Other".to_owned());
  b.plays_through();
  assert!(
    b.sent.iter().any(|sent| sent == "play spotify:album:other"),
    "{:?}",
    b.sent
  );
  assert!(
    !b.sent.iter().any(|sent| sent.ends_with(":next")),
    "{:?}",
    b.sent
  );
}

#[test]
fn the_queue_tab_lists_the_next_lists_songs_in_place_of_the_old_ones() {
  let mut b = playing("playlist");
  let listed = |b: &mut Bench| {
    b.app.note_display_changes();
    let view = queue_view(&b.app, &[]);
    (0..view.len())
      .filter_map(|at| view.row(at)?.uri)
      .map(|u| short(&u))
      .collect::<Vec<_>>()
  };
  let before = listed(&mut b);
  b.app.request_switch(
    "spotify:playlist:next".to_owned(),
    "Next".to_owned(),
    crate::core::app::SwitchStart::Context,
    vec![track("n1"), track("n2")],
  );
  assert_eq!(listed(&mut b), ["x", "y", "n1", "n2"]);
  b.app.cancel_context_switch();
  assert_eq!(listed(&mut b), before);
}

#[test]
fn a_switch_during_a_spotify_song_of_a_mixed_playlist_starts_before_its_local_next() {
  use crate::core::mixed_plan::Entry;
  let mut b = Bench::new();
  b.app.mixed_soloist_for_test();
  b.app.mixed_set_library(true);
  b.app.mixed_play(crate::core::app::MixedPlay {
    playlist: PLAYLIST.to_owned(),
    order: Some(vec![
      Entry::spotify(uri("c0")),
      Entry::local(
        "spotify:local:a:b:c:60".to_owned(),
        "file:///music/c.mp3".to_owned(),
      ),
      Entry::spotify(uri("c1")),
    ]),
    shown: None,
    shuffle: None,
    target: crate::core::app::MixedTarget::First,
  });
  b.settle();
  b.later();
  b.settle();
  assert!(b.app.mixed_context().is_some());
  b.app
    .request_context_switch("spotify:album:next".to_owned(), "Next".to_owned());
  b.sent.clear();
  b.ends();
  b.settle();
  assert_eq!(
    b.sent.first().map(String::as_str),
    Some("play spotify:album:next")
  );
  assert!(b.app.pending_context_switch().is_none());
}

// ---- presses that do not wait ----

#[test]
fn next_three_times_without_waiting_takes_two_queued_songs_and_then_the_playlist() {
  let mut b = x_handed();
  b.queue("y");
  b.settle();
  // Nothing comes back between the presses.
  b.app.next_track();
  b.app.next_track();
  b.app.next_track();
  b.pump();
  b.settle();
  assert_eq!((b.now(), b.own()), ("c1".into(), vec![]));
}

#[test]
fn a_hand_over_goes_out_with_play_now_and_not_at_the_next_tick() {
  let mut b = Bench::new();
  b.queue("x");
  b.queue("y");
  b.settle();
  b.later();
  b.settle();
  b.play_row("y", 1);
  // No tick in between.
  assert!(std::iter::from_fn(|| b.rx.try_recv().ok())
    .any(|event| matches!(event, IoEvent::SetUserQueue(uris) if uris == [uri("y")])));
}

#[test]
fn a_queued_song_that_is_started_by_name_is_not_handed_over_too() {
  let mut b = x_handed();
  b.app
    .dispatch(IoEvent::StartPlayback(None, Some(vec![uri("x")]), Some(0)));
  b.rx.try_iter().count();
  // The player still names the song before the start, as after a song file.
  b.event(Event::Playback(Status::Paused));
  b.app.queue_track_started(&uri("c0"), true);
  b.app.flush_user_queue();
  assert!(!b
    .rx
    .try_iter()
    .any(|event| matches!(event, IoEvent::SetUserQueue(uris) if !uris.is_empty())));
}
