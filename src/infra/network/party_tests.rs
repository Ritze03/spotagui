//! A whole party on one machine: a host and its guests are real `App`s and `Network`s connected
//! over a loopback copy of the relay (`worker-relay/src/index.ts`, its rules that matter here),
//! and their Spotify players are replaced by [`Player`], which does what the engine's events ask.
//! Nothing here reaches a real relay or Spotify.

use super::sync::{PartyInfo, PlaybackAction};
use super::*;
use crate::core::action::Action;
use crate::core::app::{QueueState, SPOTIFY_NOT_CONNECTED_STATUS};
use crate::core::plugin_api::{PlayableInfo, TrackInfo};
use crate::core::user_config::UserConfig;
use futures::{SinkExt, StreamExt};
use std::collections::HashMap;
use std::sync::mpsc::Receiver;
use std::time::{Duration, SystemTime};
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::Message;

/// The relay's own bound on one message, in UTF-16 units; longer ones vanish without a word.
const MAX_MESSAGE: usize = 4096;
const SONG_MS: u64 = 180_000;

/// The n-th song of the tests.
fn song(n: u32) -> String {
  format!("spotify:track:{n:0>22}")
}

fn songs(range: std::ops::Range<u32>) -> Vec<String> {
  range.map(song).collect()
}

// ---- the relay ----

#[derive(Default)]
struct Room {
  host: Option<usize>,
  shared: bool,
  members: HashMap<usize, (String, tokio::sync::mpsc::UnboundedSender<Message>)>,
  /// Every message that passed, with who sent it: what went over the wire.
  wire: Vec<String>,
  dropped: usize,
}

impl Room {
  fn send(&mut self, to: usize, value: &serde_json::Value) {
    let raw = value.to_string();
    if raw.encode_utf16().count() > MAX_MESSAGE {
      self.dropped += 1;
      return;
    }
    if let Some((_, out)) = self.members.get(&to) {
      let _ = out.send(Message::Text(raw.into()));
    }
  }

  fn others(&self, except: usize) -> Vec<usize> {
    self
      .members
      .keys()
      .copied()
      .filter(|id| *id != except)
      .collect()
  }

  fn broadcast(&mut self, except: Option<usize>, value: serde_json::Value) {
    for id in self.others(except.unwrap_or(usize::MAX)) {
      self.send(id, &value);
    }
  }

  fn handle(&mut self, from: usize, raw: &str) {
    if raw.encode_utf16().count() > MAX_MESSAGE {
      self.dropped += 1;
      return;
    }
    let Ok(mut message) = serde_json::from_str::<serde_json::Value>(raw) else {
      return;
    };
    let is_host = self.host == Some(from);
    self.wire.push(raw.to_string());
    match message["type"].as_str() {
      Some("sync_state") if is_host => self.broadcast(Some(from), message),
      Some("playback_command") if !is_host && self.shared => {
        message["from"] = self.members[&from].0.clone().into();
        if let Some(host) = self.host {
          self.send(host, &message);
        }
      }
      Some("set_control_mode") if is_host => {
        self.shared = message["control_mode"] == "shared_control";
        let mode = if self.shared {
          "shared_control"
        } else {
          "host_only"
        };
        self.broadcast(
          None,
          serde_json::json!({"type": "set_control_mode", "control_mode": mode}),
        );
      }
      _ => {}
    }
  }

  fn leave(&mut self, id: usize) {
    let Some((name, _)) = self.members.remove(&id) else {
      return;
    };
    if self.host == Some(id) {
      self.broadcast(None, serde_json::json!({"type": "room_closed"}));
      self.host = None;
      self.members.clear();
    } else {
      self.broadcast(
        None,
        serde_json::json!({"type": "guest_left", "name": name}),
      );
    }
  }
}

struct Relay {
  url: String,
  room: Arc<std::sync::Mutex<Room>>,
  cut: tokio::sync::broadcast::Sender<usize>,
}

impl Relay {
  async fn start() -> Self {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let room = Arc::new(std::sync::Mutex::new(Room::default()));
    let (cut, _) = tokio::sync::broadcast::channel(8);
    let (shared, cutter) = (Arc::clone(&room), cut.clone());
    tokio::spawn(async move {
      let mut next_id = 0;
      while let Ok((stream, _)) = listener.accept().await {
        next_id += 1;
        tokio::spawn(serve(
          stream,
          next_id,
          Arc::clone(&shared),
          cutter.subscribe(),
        ));
      }
    });
    Self { url, room, cut }
  }

  fn room(&self) -> std::sync::MutexGuard<'_, Room> {
    self.room.lock().unwrap()
  }

  /// The socket of the member `name` dies without a goodbye.
  fn cut(&self, name: &str) {
    let id = self
      .room()
      .members
      .iter()
      .find(|(_, (n, _))| n == name)
      .map(|(id, _)| *id)
      .unwrap();
    self.cut.send(id).unwrap();
  }
}

async fn serve(
  stream: tokio::net::TcpStream,
  id: usize,
  room: Arc<std::sync::Mutex<Room>>,
  mut cut: tokio::sync::broadcast::Receiver<usize>,
) {
  let mut query = HashMap::new();
  #[allow(clippy::result_large_err)]
  let read_query = |request: &Request, response: Response| {
    query = url::form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes())
      .into_owned()
      .collect::<HashMap<String, String>>();
    Ok(response)
  };
  let Ok(socket) = tokio_tungstenite::accept_hdr_async(stream, read_query).await else {
    return;
  };
  let (mut write, mut read) = socket.split();
  let (out, mut outgoing) = tokio::sync::mpsc::unbounded_channel::<Message>();
  {
    let mut room = room.lock().unwrap();
    if query["action"] == "create" {
      room.host = Some(id);
      room.shared = query["control_mode"] == "shared_control";
      let mode = query["control_mode"].clone();
      room.members.insert(id, ("Host".to_string(), out));
      room.send(
        id,
        &serde_json::json!({"type": "room_created", "code": "ABC123", "control_mode": mode}),
      );
    } else if room.host.is_none() {
      let _ = out.send(Message::Text(
        serde_json::json!({"type": "error", "message": "Room not found"})
          .to_string()
          .into(),
      ));
      drop(out);
    } else {
      let name = query["name"].clone();
      room.members.insert(id, (name.clone(), out));
      let mode = if room.shared {
        "shared_control"
      } else {
        "host_only"
      };
      room.send(
        id,
        &serde_json::json!({"type": "joined_room", "host_name": "Host", "control_mode": mode}),
      );
      room.broadcast(
        Some(id),
        serde_json::json!({"type": "guest_joined", "name": name}),
      );
    }
  }
  loop {
    tokio::select! {
      message = outgoing.recv() => match message {
        Some(message) => {
          if write.send(message).await.is_err() {
            break;
          }
        }
        None => {
          let _ = write.close().await;
          break;
        }
      },
      message = read.next() => match message {
        Some(Ok(Message::Text(text))) => room.lock().unwrap().handle(id, &text),
        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
        Some(Ok(_)) => {}
      },
      Ok(who) = cut.recv() => {
        if who == id {
          break;
        }
      }
    }
  }
  room.lock().unwrap().leave(id);
}

// ---- a member ----

/// What a Spotify player does with the engine's events: one list, a place in it, and a queue
/// group that plays before the list goes on.
#[derive(Default)]
struct Player {
  list: Vec<String>,
  at: usize,
  queue: Vec<String>,
  /// What plays when it is not `list[at]` (a queued song).
  queued_now: Option<String>,
  position_ms: u64,
  playing: bool,
  shuffle: bool,
  /// Songs this account's player reports under another uri.
  relinked: HashMap<String, String>,
  /// Starts that really happened: the song and the place.
  starts: Vec<(String, u64)>,
}

impl Player {
  fn now(&self) -> Option<String> {
    let uri = self
      .queued_now
      .as_ref()
      .or_else(|| self.list.get(self.at))?;
    Some(self.relinked.get(uri).unwrap_or(uri).clone())
  }

  fn next(&mut self) {
    self.position_ms = 0;
    self.queued_now = None;
    if !self.queue.is_empty() {
      self.queued_now = Some(self.queue.remove(0));
      return;
    }
    if self.at + 1 < self.list.len() {
      self.at += 1;
    } else {
      self.playing = false;
    }
  }

  fn upcoming(&self) -> Vec<String> {
    let rest = self.list.iter().skip(self.at + 1);
    self.queue.iter().chain(rest).cloned().collect()
  }
}

struct Member {
  app: Arc<Mutex<App>>,
  network: Network,
  rx: Receiver<IoEvent>,
  player: Player,
  /// What the driver last saw playing.
  seen: Option<String>,
}

impl Member {
  fn new(relay: &Relay) -> Self {
    let (io_tx, rx) = std::sync::mpsc::channel();
    let mut config = UserConfig::new();
    config.behavior.relay_server_url = relay.url.clone();
    let mut app = App::new(io_tx, config, Some(SystemTime::now()));
    app.enable_queue_delegation();
    let app = Arc::new(Mutex::new(app));
    let mut network = Network::new(None, &app);
    network.spotify = Some(SpotifyLogin::new());
    Self {
      app,
      network,
      rx,
      player: Player::default(),
      seen: None,
    }
  }

  async fn host(relay: &Relay, mode: sync::ControlMode) -> Self {
    let mut member = Self::new(relay);
    member.network.start_party(mode).await;
    member
  }

  async fn join(relay: &Relay, name: &str) -> Self {
    let mut member = Self::new(relay);
    member
      .network
      .join_party("ABC123".into(), name.into())
      .await;
    member
  }

  async fn apply(&mut self, action: Action) {
    self.app.lock().await.apply(action);
  }

  /// What the poll and the pushes would write: the playing song and the upcoming list.
  async fn publish(&mut self) {
    let mut app = self.app.lock().await;
    let Some(uri) = self.player.now() else {
      return;
    };
    let id = uri.rsplit(':').next().unwrap();
    let mut context = crate::core::test_helpers::playing_with_art(id, "");
    if let Some(rspotify::model::PlayableItem::Track(track)) = context.item.as_mut() {
      // A relinked song keeps its title; a different song has its own.
      let original = self
        .player
        .relinked
        .iter()
        .find(|(_, to)| **to == uri)
        .map_or(uri.as_str(), |(from, _)| from.as_str());
      track.name = format!("Song {}", original.rsplit(':').next().unwrap());
    }
    context.is_playing = self.player.playing;
    context.shuffle_state = self.player.shuffle;
    app.current_playback_context = Some(context);
    app.song_progress_ms = self.player.position_ms.into();
    let named = |uri: &String| PlayableInfo::Track(track_info(uri));
    app.queue = Some(QueueState {
      currently_playing: Some(named(&uri)),
      queue: self.player.upcoming().iter().take(20).map(named).collect(),
    });
    app.set_queue_manual_count(self.player.queue.len());
    if self.seen.as_ref() != Some(&uri) {
      let was_playing = self.seen.is_some();
      app.queue_track_started(&uri, was_playing);
      self.seen = Some(uri);
    }
    app.flush_user_queue();
  }

  /// Runs what the app asked for and what the relay brought; `true` when there was anything.
  async fn step(&mut self) -> bool {
    self.publish().await;
    let events: Vec<IoEvent> = self.rx.try_iter().collect();
    let mut busy = !events.is_empty();
    for event in events {
      match event {
        IoEvent::StartPlayback(None, Some(uris), offset) => {
          let start = self.app.lock().await.party_start_for(&uris);
          self.player.at = offset.unwrap_or(0);
          self.player.list = uris;
          self.player.queued_now = None;
          self.player.position_ms = start.map_or(0, |s| s.position_ms.into());
          self.player.playing = !start.is_some_and(|s| s.paused);
          let place = self.player.position_ms;
          let uri = self.player.list[self.player.at].clone();
          self.player.starts.push((uri, place));
        }
        IoEvent::StartPlayback(None, None, None) => self.player.playing = true,
        IoEvent::PausePlayback => self.player.playing = false,
        IoEvent::Seek(ms) => self.player.position_ms = ms.into(),
        IoEvent::NextTrack => self.player.next(),
        IoEvent::PreviousTrack | IoEvent::ForcePreviousTrack => {
          self.player.at = self.player.at.saturating_sub(1);
          self.player.position_ms = 0;
        }
        IoEvent::Shuffle(on) => self.player.shuffle = on,
        IoEvent::SetUserQueue(uris) => self.player.queue = uris,
        event @ (IoEvent::SyncPlayback
        | IoEvent::PartyPlaybackCommand(..)
        | IoEvent::SetPartyControlMode(_)
        | IoEvent::LeaveParty) => self.network.handle_network_event(event).await,
        _ => {}
      }
      self.publish().await;
    }
    let waiting = self
      .network
      .party_incoming_rx
      .as_ref()
      .is_some_and(|rx| !rx.is_empty());
    if waiting {
      busy = true;
      self.network.process_party_messages().await;
    }
    busy
  }

  /// The player plays on for `ms`, into the next song when this one ends.
  fn play_on(&mut self, ms: u64) {
    if !self.player.playing {
      return;
    }
    self.player.position_ms += ms;
    if self.player.position_ms >= SONG_MS {
      let over = self.player.position_ms - SONG_MS;
      self.player.next();
      self.player.position_ms = over;
    }
  }

  fn song(&self) -> Option<String> {
    self.player.now()
  }
}

fn track_info(uri: &str) -> TrackInfo {
  crate::core::test_helpers::queued_track(uri, &format!("Song {uri}"))
}

/// Lets everything settle: every member runs until no one has anything left to do.
async fn settle(members: &mut [&mut Member]) {
  let mut quiet = 0;
  while quiet < 5 {
    let mut busy = false;
    for member in members.iter_mut() {
      busy |= member.step().await;
    }
    quiet = if busy { 0 } else { quiet + 1 };
    tokio::time::sleep(Duration::from_millis(4)).await;
  }
}

/// One round of the 2 s tick: the host publishes, everyone handles it.
async fn round(members: &mut [&mut Member]) {
  members[0].app.lock().await.dispatch(IoEvent::SyncPlayback);
  settle(members).await;
}

/// The host plays `uris` from `offset`.
async fn host_plays(members: &mut [&mut Member], uris: Vec<String>, offset: usize) {
  members[0]
    .apply(Action::PlayUris {
      uris,
      offset: Some(offset),
    })
    .await;
  settle(members).await;
  round(members).await;
}

async fn room_of_three(mode: sync::ControlMode) -> (Relay, Member, Member, Member) {
  let relay = Relay::start().await;
  let mut host = Member::host(&relay, mode).await;
  settle(&mut [&mut host]).await;
  let mut ana = Member::join(&relay, "Ana").await;
  let mut ben = Member::join(&relay, "Ben").await;
  settle(&mut [&mut host, &mut ana, &mut ben]).await;
  (relay, host, ana, ben)
}

// ---- following ----

#[tokio::test]
async fn both_guests_start_the_hosts_song_at_the_hosts_place() {
  let relay = Relay::start().await;
  let mut host = Member::host(&relay, sync::ControlMode::HostOnly).await;
  let mut ana = Member::join(&relay, "Ana").await;
  let members = &mut [&mut host, &mut ana];
  host_plays(members, songs(1..4), 0).await;
  members[0].play_on(61_000);
  members[1].play_on(61_000);
  // Ben joins in the middle of the song: it starts at the place and not at 0.
  let mut ben = Member::join(&relay, "Ben").await;
  let members = &mut [&mut host, &mut ana, &mut ben];
  round(members).await;

  assert_eq!(members[1].song(), Some(song(1)));
  let ana_at = members[1].player.position_ms;
  assert!((61_000..63_000).contains(&ana_at), "{ana_at}");
  let (uri, place) = members[2].player.starts.last().cloned().unwrap();
  assert_eq!(uri, song(1));
  assert!((61_000..63_000).contains(&place), "{place}");
}

#[tokio::test]
async fn a_pause_at_a_song_change_leaves_everyone_paused_on_the_new_song() {
  let (_relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::HostOnly).await;
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..4), 0).await;
  members[0].apply(Action::NextTrack).await;
  members[0].apply(Action::TogglePlayback).await;
  settle(members).await;
  round(members).await;
  round(members).await;

  for member in members.iter() {
    assert_eq!(member.song(), Some(song(2)));
    assert!(!member.player.playing);
  }
}

#[tokio::test]
async fn a_guest_whose_account_relinks_the_song_starts_it_once() {
  let (_relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::HostOnly).await;
  ana.player.relinked.insert(song(1), song(900));
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..4), 0).await;
  for _ in 0..6 {
    for member in members.iter_mut() {
      member.play_on(2_000);
    }
    round(members).await;
  }
  assert_eq!(members[1].song(), Some(song(900)));
  assert_eq!(members[1].player.starts.len(), 1);
  assert_eq!(members[2].player.starts.len(), 1);
}

#[tokio::test]
async fn an_idle_host_still_speaks_and_an_old_guest_ignores_it() {
  let (relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::SharedControl).await;
  let members = &mut [&mut host, &mut ana, &mut ben];
  round(members).await;
  let sent = relay.room().wire.last().cloned().unwrap();
  let sent: serde_json::Value = serde_json::from_str(&sent).unwrap();
  assert_eq!(
    (sent["type"].as_str(), sent["track_uri"].as_str()),
    (Some("sync_state"), Some(sync::NO_SONG))
  );
  // What an older guest does with it: the uri is no song, so nothing.
  assert!(ids::playable_id(sync::NO_SONG).is_none());
  assert!(members[1].player.starts.is_empty());
  // The host is there, so a guest's pick goes to it and not to the guest's own player.
  members[1]
    .apply(Action::PlayUris {
      uris: vec![song(7)],
      offset: None,
    })
    .await;
  settle(members).await;
  round(members).await;
  for member in members.iter() {
    assert_eq!(member.song(), Some(song(7)));
  }
}

#[tokio::test]
async fn a_host_of_an_older_version_is_followed_as_before() {
  let (relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::HostOnly).await;
  {
    let mut room = relay.room();
    let old = serde_json::json!({
      "type": "sync_state", "track_uri": song(5), "position_ms": 0, "is_playing": true,
      "timestamp": sync::now_ms(),
    });
    let from = room.host.unwrap();
    room.handle(from, &old.to_string());
  }
  let members = &mut [&mut host, &mut ana, &mut ben];
  settle(members).await;
  assert_eq!(members[1].player.list, [song(5)]);
  assert_eq!(members[2].player.list, [song(5)]);
}

#[tokio::test]
async fn a_guest_that_leaves_has_its_own_queue_again_and_the_song_plays_on() {
  let (_relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::HostOnly).await;
  ana.app.lock().await.native_queue = vec![track_info(&song(50))];
  ana.player.shuffle = true;
  ana.player.list = songs(60..70);
  ana.player.playing = true;
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..4), 0).await;
  assert!(members[1].app.lock().await.native_queue.is_empty());
  assert!(!members[1].player.shuffle);

  members[1].app.lock().await.dispatch(IoEvent::LeaveParty);
  settle(members).await;
  let app = members[1].app.lock().await;
  assert_eq!(app.native_queue.len(), 1);
  assert!(app.party_session().is_none());
  drop(app);
  assert!(members[1].player.shuffle);
  assert!(members[1].player.playing);
  assert_eq!(members[1].song(), Some(song(1)));
}

#[tokio::test]
async fn the_relay_closing_the_room_ends_the_party_for_every_guest() {
  let (_relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::HostOnly).await;
  host.app.lock().await.dispatch(IoEvent::LeaveParty);
  settle(&mut [&mut host, &mut ana, &mut ben]).await;
  for guest in [&ana, &ben] {
    assert!(guest.app.lock().await.party_session().is_none());
    assert!(guest.network.party_incoming_rx.is_none());
  }
}
