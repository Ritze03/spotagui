//! The simulated Spotify: a Web API server on loopback (the request funnel is pointed at it with
//! `requests::fake`) and a Soloist on the far end of a `SoloistLink`. Both act on one player that
//! runs on the wall clock, so songs end by themselves. The cluster (what `GET me/player` and the
//! queue read say) follows the player after a lag, as Spotify's does.
//!
//! A model, not Spotify: that `set_queue` can be refused, that the player skips local entries of a
//! playlist and that Previous past 3 s restarts are its assumptions.

use crate::core::app::App;
use crate::infra::soloist::link::QueuedCommand;
use crate::infra::soloist::protocol::{Command, Event, PositionAnchor, Repeat, Status};
use crate::infra::soloist::SoloistLink;
use rspotify::model::{PlayableItem, RepeatState};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

/// The length of every Spotify song.
pub const SONG_MS: u64 = 180_000;
/// Soloist is a process on this machine: its own report and its socket take this long.
const LOCAL_MS: u64 = 20;
/// Previous past this restarts the song, before it goes back (as Spotify's player does).
const RESTART_AFTER_MS: u64 = 3_000;
pub const DEVICE: &str = "soloist";

/// How Spotify answers in one run.
#[derive(Clone, Copy, Debug)]
pub struct Profile {
  pub name: &'static str,
  /// Every Web API answer.
  pub answer_ms: u64,
  /// How far the cluster is behind the player.
  pub lag_ms: u64,
  /// Queue edits are refused (403).
  pub refuse: bool,
  /// An older cluster state arrives after a newer one.
  pub disorder: bool,
}

const fn profile(name: &'static str, answer_ms: u64) -> Profile {
  Profile {
    name,
    answer_ms,
    lag_ms: 0,
    refuse: false,
    disorder: false,
  }
}

pub const PROFILES: [Profile; 6] = [
  profile("fast", 50),
  profile("slow", 500),
  profile("veryslow", 3_000),
  Profile {
    refuse: true,
    ..profile("refused", 50)
  },
  Profile {
    lag_ms: 1_500,
    ..profile("late", 50)
  },
  Profile {
    disorder: true,
    ..profile("disorder", 50)
  },
];

/// The uri of the Spotify song `name`.
pub fn track_uri(name: &str) -> String {
  format!("spotify:track:{name:0>22}")
}

/// A playlist of the simulated account. A local row carries its `spotify:local:` entry.
pub struct Playlist {
  pub id: String,
  pub rows: Vec<Row>,
}

#[derive(Clone)]
pub struct Row {
  pub title: String,
  pub local_uri: Option<String>,
}

impl Row {
  fn uri(&self) -> String {
    self
      .local_uri
      .clone()
      .unwrap_or_else(|| track_uri(&self.title))
  }
}

#[derive(Clone)]
struct Player {
  now: String,
  context: Option<String>,
  /// The context's Spotify songs, in the order they play. The player skips local entries.
  list: Vec<String>,
  /// The place in `list` the context has reached; a queued song leaves it.
  at: Option<usize>,
  /// The user queue (provider `queue`).
  group: Vec<String>,
  playing: bool,
  pos_ms: u64,
  since: Instant,
  shuffle: bool,
  repeat: Repeat,
}

impl Player {
  fn position(&self) -> u64 {
    let run = if self.playing {
      self.since.elapsed().as_millis() as u64
    } else {
      0
    };
    (self.pos_ms + run).min(SONG_MS)
  }

  fn set_playing(&mut self, playing: bool) {
    self.pos_ms = self.position();
    self.since = Instant::now();
    self.playing = playing;
  }

  fn seek(&mut self, ms: u64) {
    self.pos_ms = ms.min(SONG_MS);
    self.since = Instant::now();
  }

  fn start(&mut self, uri: String) {
    self.now = uri;
    self.playing = true;
    self.seek(0);
  }

  /// The next song: the user queue first, then the context.
  fn next(&mut self) {
    if !self.group.is_empty() {
      let uri = self.group.remove(0);
      return self.start(uri);
    }
    let at = self.at.map_or(0, |at| at + 1);
    match self.list.get(at).cloned() {
      Some(uri) => {
        self.at = Some(at);
        self.start(uri);
      }
      None if self.repeat == Repeat::Context && !self.list.is_empty() => {
        self.at = Some(0);
        let uri = self.list[0].clone();
        self.start(uri);
      }
      None => {
        self.set_playing(false);
        self.seek(0);
      }
    }
  }

  fn previous(&mut self) {
    let back = self.at.and_then(|at| at.checked_sub(1));
    match back {
      Some(at) if self.position() <= RESTART_AFTER_MS => {
        self.at = Some(at);
        let uri = self.list[at].clone();
        self.start(uri);
      }
      _ => self.seek(0),
    }
  }
}

pub struct World {
  playlists: Vec<Playlist>,
  player: Player,
  cluster: Player,
  profile: Profile,
  /// The profile holds from the first step on: loading the pages under test is not measured.
  measuring: bool,
  /// Reports Soloist still has to send, in order.
  reports: UnboundedSender<(Instant, Vec<Event>)>,
}

pub type Shared = Arc<Mutex<World>>;

/// What the simulated player sounds like now: the song, whether it runs, and its place.
pub fn heard(world: &Shared) -> (String, bool, u64) {
  let world = world.lock().unwrap();
  let player = &world.player;
  (player.now.clone(), player.playing, player.position())
}

/// From here on Spotify answers as the run's profile says.
pub fn start_measuring(world: &Shared) {
  world.lock().unwrap().measuring = true;
}

/// The player's shuffle and repeat.
pub fn modes(world: &Shared) -> (bool, Repeat) {
  let world = world.lock().unwrap();
  (world.player.shuffle, world.player.repeat)
}

impl World {
  /// A resumed session: the song `Idle` is loaded and paused on Soloist.
  pub fn new(
    playlists: Vec<Playlist>,
    profile: Profile,
  ) -> (Shared, UnboundedReceiver<(Instant, Vec<Event>)>) {
    let player = Player {
      now: track_uri("Idle"),
      context: None,
      list: Vec::new(),
      at: None,
      group: Vec::new(),
      playing: false,
      pos_ms: 0,
      since: Instant::now(),
      shuffle: false,
      repeat: Repeat::Off,
    };
    let (reports, rx) = unbounded_channel();
    let world = World {
      playlists,
      cluster: player.clone(),
      player,
      profile,
      measuring: false,
      reports,
    };
    (Arc::new(Mutex::new(world)), rx)
  }

  fn answers(&self) -> Profile {
    if self.measuring {
      self.profile
    } else {
      PROFILES[0]
    }
  }

  fn title(&self, uri: &str) -> String {
    let id = uri.rsplit(':').next().unwrap_or(uri);
    id.trim_start_matches('0').to_owned()
  }

  fn track(&self, uri: &str) -> Value {
    let id = uri.rsplit(':').next().unwrap_or(uri);
    let track = crate::core::test_helpers::full_track(id, &self.title(uri));
    serde_json::to_value(PlayableItem::Track(track)).unwrap()
  }

  /// Soloist says what it plays, as after any change.
  fn announce(&self) {
    let player = &self.player;
    let status = if player.playing {
      Status::Playing
    } else {
      Status::Paused
    };
    let events = vec![
      Event::Track {
        uri: Some(player.now.clone()),
        is_episode: false,
      },
      Event::Playback(status),
      Event::Context(player.context.clone()),
      Event::Options {
        shuffle: Some(player.shuffle),
        repeat: Some(player.repeat),
      },
      Event::Position(PositionAnchor {
        position_ms: player.position(),
        timestamp_ms: chrono::Utc::now().timestamp_millis(),
        speed: if player.playing { 1.0 } else { 0.0 },
      }),
    ];
    let due = Instant::now() + Duration::from_millis(LOCAL_MS);
    let _ = self.reports.send((due, events));
  }
}

/// Changes the player, then lets Soloist report it and, after the lag, the cluster follow.
fn change(world: &Shared, act: impl FnOnce(&mut Player)) {
  let (older, newer, lag, disorder) = {
    let mut world = world.lock().unwrap();
    let older = world.cluster.clone();
    act(&mut world.player);
    world.announce();
    let profile = world.answers();
    let lag = Duration::from_millis(LOCAL_MS + profile.lag_ms);
    (older, world.player.clone(), lag, profile.disorder)
  };
  let world = Arc::clone(world);
  tokio::spawn(async move {
    tokio::time::sleep(lag).await;
    world.lock().unwrap().cluster = newer.clone();
    if disorder {
      tokio::time::sleep(Duration::from_millis(200)).await;
      world.lock().unwrap().cluster = older;
      tokio::time::sleep(Duration::from_millis(400)).await;
      world.lock().unwrap().cluster = newer;
    }
  });
}

/// Starts the server, the Soloist on `link` and the clock that ends songs. Returns the server's
/// base address.
pub async fn run(
  world: Shared,
  app: Arc<tokio::sync::Mutex<App>>,
  link: Arc<SoloistLink>,
  mut commands: UnboundedReceiver<QueuedCommand>,
  mut reports: UnboundedReceiver<(Instant, Vec<Event>)>,
  listener: std::net::TcpListener,
) {
  let listener = tokio::net::TcpListener::from_std(listener).unwrap();
  let server = Arc::clone(&world);
  tokio::spawn(async move {
    while let Ok((stream, _)) = listener.accept().await {
      tokio::spawn(serve(stream, Arc::clone(&server)));
    }
  });
  let socket = Arc::clone(&world);
  tokio::spawn(async move {
    while let Some(queued) = commands.recv().await {
      tokio::time::sleep(Duration::from_millis(LOCAL_MS)).await;
      command(&socket, queued.command);
    }
  });
  let clock = Arc::clone(&world);
  tokio::spawn(async move {
    loop {
      tokio::time::sleep(Duration::from_millis(5)).await;
      let ended = {
        let world = clock.lock().unwrap();
        world.player.playing && world.player.position() >= SONG_MS
      };
      if ended {
        trace(&clock, format_args!("the song ended"));
        change(&clock, |player| {
          if player.repeat == Repeat::Track {
            player.seek(0);
          } else {
            player.next();
          }
        });
      }
    }
  });
  app.lock().await.apply_soloist_event(
    &link,
    &Event::Auth {
      logged_in: true,
      is_active: true,
    },
  );
  world.lock().unwrap().announce();
  tokio::spawn(async move {
    while let Some((due, events)) = reports.recv().await {
      tokio::time::sleep_until(tokio::time::Instant::from_std(due)).await;
      let mut app = app.lock().await;
      for event in events {
        app.apply_soloist_event(&link, &event);
      }
    }
  });
}

/// `SPOTAGUI_PLAYTEST_TRACE` prints what reaches the simulation and when.
fn trace(world: &Shared, what: std::fmt::Arguments) {
  if std::env::var_os("SPOTAGUI_PLAYTEST_TRACE").is_some() {
    let (uri, playing, position) = heard(world);
    let at = chrono::Utc::now().format("%M:%S%.3f");
    eprintln!("[sim {at}] {what} | {uri} {playing} {position}");
  }
}

fn command(world: &Shared, command: Command) {
  trace(world, format_args!("socket {command:?}"));
  change(world, |player| match command {
    Command::Play => player.set_playing(true),
    Command::Pause => player.set_playing(false),
    Command::SkipNext => player.next(),
    Command::SkipPrev => player.previous(),
    Command::Seek(ms) => player.seek(ms),
    Command::SetShuffle(on) => shuffle(player, on),
    Command::SetRepeatContext(on) => {
      if on {
        player.repeat = Repeat::Context;
      } else if player.repeat == Repeat::Context {
        player.repeat = Repeat::Off;
      }
    }
    Command::SetRepeatTrack(on) => {
      if on {
        player.repeat = Repeat::Track;
      } else if player.repeat == Repeat::Track {
        player.repeat = Repeat::Off;
      }
    }
    Command::SetVolume(_) | Command::Activate | Command::Deactivate => {}
  });
}

/// A fixed "random" order: what is left of the context turns around.
fn shuffle(player: &mut Player, on: bool) {
  if player.shuffle != on {
    let from = player.at.map_or(0, |at| at + 1).min(player.list.len());
    player.list[from..].reverse();
    player.shuffle = on;
  }
}

async fn serve(mut stream: tokio::net::TcpStream, world: Shared) {
  let mut data = Vec::new();
  let mut chunk = [0u8; 4096];
  let (head, body) = loop {
    let Ok(n) = stream.read(&mut chunk).await else {
      return;
    };
    data.extend_from_slice(&chunk[..n]);
    if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
      let head = String::from_utf8_lossy(&data[..end]).into_owned();
      let length = head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
      if data.len() >= end + 4 + length {
        break (head, data[end + 4..end + 4 + length].to_vec());
      }
    }
    if n == 0 {
      return;
    }
  };
  let mut first = head.split_whitespace();
  let (Some(method), Some(target)) = (first.next(), first.next()) else {
    return;
  };
  let url = reqwest::Url::parse(&format!("http://sim{target}")).unwrap();
  let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
  let delay = world.lock().unwrap().answers().answer_ms;
  tokio::time::sleep(Duration::from_millis(delay)).await;
  let (status, answer) = route(&world, method, &url, &body);
  trace(&world, format_args!("{method} {target} {body} -> {status}"));
  let text = if answer.is_null() {
    String::new()
  } else {
    answer.to_string()
  };
  let reply = format!(
    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
    text.len()
  );
  let _ = stream.write_all(reply.as_bytes()).await;
}

fn strings(value: &Value) -> Vec<String> {
  value
    .as_array()
    .map(|list| {
      list
        .iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
    })
    .unwrap_or_default()
}

fn route(world: &Shared, method: &str, url: &reqwest::Url, body: &Value) -> (u16, Value) {
  let query = |name: &str| {
    url
      .query_pairs()
      .find(|(key, _)| key == name)
      .map(|(_, value)| value.into_owned())
  };
  let path = url.path().trim_start_matches('/');
  let refuse = world.lock().unwrap().answers().refuse;
  let ok = (200, Value::Null);
  match (method, path) {
    ("GET", "me/player") => (200, state(&world.lock().unwrap())),
    ("GET", "me/player/queue") => {
      let world = world.lock().unwrap();
      let cluster = &world.cluster;
      let from = cluster.at.map_or(0, |at| at + 1).min(cluster.list.len());
      let queue: Vec<Value> = cluster
        .group
        .iter()
        .chain(&cluster.list[from..])
        .take(20)
        .map(|uri| world.track(uri))
        .collect();
      (
        200,
        json!({
          "currently_playing": world.track(&cluster.now),
          "queue": queue,
          "manual_count": cluster.group.len(),
        }),
      )
    }
    ("PUT" | "POST" | "DELETE", p) if p.starts_with("me/player/queue") && refuse => (
      403,
      json!({ "error": { "status": 403, "message": "Restriction violated" } }),
    ),
    ("PUT", "me/player/queue") => {
      let uris = strings(&body["uris"]);
      if let Some(known) = body.get("known").filter(|known| known.is_array()) {
        let known = strings(known);
        let world = world.lock().unwrap();
        if world.cluster.group.iter().any(|uri| !known.contains(uri)) {
          return (200, json!({ "foreign": true }));
        }
      }
      change(world, |player| player.group = uris);
      (200, json!({}))
    }
    ("POST", "me/player/queue") => {
      if let Some(uri) = query("uri") {
        change(world, |player| player.group.push(uri));
      }
      ok
    }
    ("PUT", "me/player/play") => {
      play(world, body);
      ok
    }
    ("PUT", "me/player/pause") => {
      change(world, |player| player.set_playing(false));
      ok
    }
    ("POST", "me/player/next") => {
      change(world, Player::next);
      ok
    }
    ("POST", "me/player/previous") => {
      change(world, Player::previous);
      ok
    }
    ("PUT", "me/player/seek") => {
      if let Some(ms) = query("position_ms").and_then(|v| v.parse().ok()) {
        change(world, |player| player.seek(ms));
      }
      ok
    }
    ("PUT", "me/player/shuffle") => {
      let on = query("state").as_deref() == Some("true");
      change(world, |player| shuffle(player, on));
      ok
    }
    ("PUT", "me/player/repeat") => {
      let repeat = match query("state").as_deref() {
        Some("context") => Repeat::Context,
        Some("track") => Repeat::Track,
        _ => Repeat::Off,
      };
      change(world, |player| player.repeat = repeat);
      ok
    }
    ("PUT", "me/player/volume") => ok,
    ("GET", p) if p.starts_with("playlists/") && p.ends_with("/items") => {
      let id = p.split('/').nth(1).unwrap_or_default();
      let offset = query("offset").and_then(|v| v.parse().ok()).unwrap_or(0);
      items(
        &world.lock().unwrap(),
        id,
        offset,
        query("uris_only").is_some(),
      )
    }
    _ => (
      404,
      json!({ "error": { "status": 404, "message": "not simulated" } }),
    ),
  }
}

/// `GET me/player`, from the cluster.
fn state(world: &World) -> Value {
  let cluster = &world.cluster;
  let mut context = crate::core::test_helpers::playing_with_art(
    cluster.now.rsplit(':').next().unwrap_or_default(),
    "",
  );
  context.device.id = Some(DEVICE.to_owned());
  context.device.name = "spotagui".to_owned();
  context.is_playing = cluster.playing;
  context.shuffle_state = cluster.shuffle;
  context.repeat_state = match cluster.repeat {
    Repeat::Off => RepeatState::Off,
    Repeat::Context => RepeatState::Context,
    Repeat::Track => RepeatState::Track,
  };
  context.progress = Some(chrono::Duration::milliseconds(cluster.position() as i64));
  context.context = cluster
    .context
    .as_ref()
    .map(|uri| rspotify::model::context::Context {
      uri: uri.clone(),
      href: String::new(),
      external_urls: Default::default(),
      _type: rspotify::model::Type::Playlist,
    });
  if let Some(PlayableItem::Track(track)) = context.item.as_mut() {
    track.name = world.title(&cluster.now);
    track.album.images.clear();
  }
  serde_json::to_value(context).unwrap()
}

/// `PUT me/player/play`: a context from an offset, or a list of songs.
fn play(world: &Shared, body: &Value) {
  let context = body["context_uri"].as_str().map(str::to_owned);
  let uris = strings(&body["uris"]);
  let offset_uri = body["offset"]["uri"].as_str().map(str::to_owned);
  let position = body["offset"]["position"].as_u64().map(|n| n as usize);
  let start_ms = body["position_ms"].as_u64().unwrap_or(0);
  if context.is_none() && uris.is_empty() {
    return change(world, |player| player.set_playing(true));
  }
  let rows: Vec<String> = {
    let world = world.lock().unwrap();
    let id = context.as_deref().and_then(|c| c.rsplit(':').next());
    world
      .playlists
      .iter()
      .find(|playlist| Some(playlist.id.as_str()) == id)
      .map(|playlist| playlist.rows.iter().map(Row::uri).collect())
      .unwrap_or_default()
  };
  change(world, |player| {
    let songs = |list: &[String]| -> Vec<String> {
      list
        .iter()
        .filter(|uri| !crate::core::local_entry::is_local_uri(uri))
        .cloned()
        .collect()
    };
    let (list, first) = if uris.is_empty() {
      let list = songs(&rows);
      // The first Spotify song at or after the asked place.
      let from = offset_uri
        .as_ref()
        .and_then(|uri| rows.iter().position(|row| row == uri))
        .or(position)
        .unwrap_or(0);
      let first = songs(&rows[from.min(rows.len())..]).first().cloned();
      (list, first)
    } else {
      let at = offset_uri
        .as_ref()
        .and_then(|uri| uris.iter().position(|u| u == uri))
        .or(position)
        .unwrap_or(0);
      let list = if context.is_some() && uris.len() == 1 {
        songs(&rows)
      } else {
        uris.clone()
      };
      (list, uris.get(at).cloned())
    };
    let Some(first) = first else {
      return;
    };
    player.at = list.iter().position(|uri| *uri == first);
    player.list = list;
    player.context = context.clone();
    player.shuffle = false;
    player.start(first);
    player.seek(start_ms);
  });
}

fn items(world: &World, id: &str, offset: usize, uris_only: bool) -> (u16, Value) {
  let Some(playlist) = world.playlists.iter().find(|playlist| playlist.id == id) else {
    return (404, Value::Null);
  };
  if uris_only {
    let uris: Vec<String> = playlist.rows.iter().map(Row::uri).collect();
    return (200, json!({ "uris": uris }));
  }
  let items: Vec<Value> = playlist
    .rows
    .iter()
    .skip(offset)
    .map(|row| {
      let mut track = world.track(&track_uri(&row.title));
      if let Some(local) = &row.local_uri {
        track["id"] = Value::Null;
        track["is_local"] = json!(true);
        track["href"] = json!(local);
        track["name"] = json!(row.title);
        track["artists"][0]["name"] = json!(super::ARTIST);
        track["album"]["name"] = json!(super::ALBUM);
        track["duration_ms"] = json!(super::LOCAL_MS);
      }
      json!({ "added_at": null, "added_by": null, "is_local": row.local_uri.is_some(), "item": track })
    })
    .collect();
  (
    200,
    json!({
      "href": "", "items": items, "limit": 100, "offset": offset, "total": playlist.rows.len(),
      "next": null, "previous": null,
    }),
  )
}
