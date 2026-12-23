//! A whole party on one machine: a host and its guests are real `App`s and `Network`s connected
//! over a loopback copy of the relay (`worker-relay/src/index.ts`, its rules that matter here),
//! and their Spotify players are replaced by [`Player`], which does what the engine's events ask.
//! Nothing here reaches a real relay or Spotify.

use super::sync::PlaybackAction;
use super::*;
use crate::core::action::Action;
use crate::core::app::QueueState;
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
  /// The next this many joins are refused after the upgrade, as the relay does when the old
  /// connection of a guest still counts.
  refuse: usize,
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

  /// Another relay at `url` (a local copy of the real one, `wrangler dev --local`): nothing of
  /// its wire is seen here.
  fn external(url: &str) -> Self {
    Self {
      url: url.to_string(),
      room: Arc::default(),
      cut: tokio::sync::broadcast::channel(8).0,
    }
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
    } else if room.host.is_none() || room.refuse > 0 {
      let message = if room.host.is_none() {
        "Room not found"
      } else {
        room.refuse -= 1;
        "Too many connections from your IP"
      };
      let _ = out.send(Message::Text(
        serde_json::json!({"type": "error", "message": message})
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
  repeats_one: bool,
  /// Starts that really happened: the song and the place.
  starts: Vec<(String, u64)>,
  /// Soloist resolves a context by its uri, not by the pages sent with it (see `soloist_list`).
  soloist: bool,
  /// Starts such a player dropped: the song to skip to is not in what it resolved.
  dropped: usize,
}

/// What Spotify's autoplay goes on with after a one-song context.
const AUTOPLAY: u32 = 999;

/// What Soloist makes of a list with no context, from the connect command the engine really
/// sends: the context's uri is a track, so it holds that one song (and autoplay after it), and
/// the start is dropped when its `skip_to` names nothing in there. A model, not Soloist: the
/// rule is what issue #10 and a live party's log showed.
#[cfg(feature = "spotify-session")]
fn soloist_list(uris: &[String], offset: Option<usize>) -> Option<Vec<String>> {
  let mut body = serde_json::json!({ "uris": uris });
  if let Some(offset) = offset {
    body["offset"] = serde_json::json!({ "position": offset });
  }
  let command = crate::infra::spotify::player::play_command(Some(&body)).unwrap();
  let only = command["context"]["uri"].as_str().unwrap();
  let skip_to = &command["options"]["skip_to"];
  let found = match (
    skip_to["track_uri"].as_str(),
    skip_to["track_index"].as_u64(),
  ) {
    (Some(uri), _) => uri == only,
    (None, Some(index)) => index == 0,
    (None, None) => true,
  };
  found.then(|| vec![only.to_string(), song(AUTOPLAY)])
}

/// A build with no Spotify session has no connect command to look at.
#[cfg(not(feature = "spotify-session"))]
fn soloist_list(uris: &[String], offset: Option<usize>) -> Option<Vec<String>> {
  Some(vec![uris[offset.unwrap_or(0)].clone(), song(AUTOPLAY)])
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
    if self.repeats_one {
      return;
    }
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
  /// The songs of this member's playlists by uri: what reading one answers.
  playlists: HashMap<String, Vec<String>>,
  /// The picks this member's app sent (`IoEvent::PartyPick`).
  picks: usize,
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
      playlists: HashMap::new(),
      picks: 0,
    }
  }

  async fn host(relay: &Relay, mode: sync::ControlMode) -> Self {
    let mut member = Self::new(relay);
    member.network.start_party(mode).await;
    member.connected().await;
    member
  }

  async fn join(relay: &Relay, name: &str) -> Self {
    Self::join_code(relay, "ABC123", name).await
  }

  async fn join_code(relay: &Relay, code: &str, name: &str) -> Self {
    let mut member = Self::new(relay);
    member.network.join_party(code.into(), name.into()).await;
    member.connected().await;
    member
  }

  /// The relay took the connection, or did not: the pump's rounds until then.
  async fn connected(&mut self) {
    while *self.app.lock().await.party_status() == sync::PartyStatus::Connecting {
      self.network.process_party_messages().await;
      tokio::time::sleep(Duration::from_millis(1)).await;
    }
  }

  async fn apply(&mut self, action: Action) {
    self.app.lock().await.apply(action);
  }

  /// What the poll and the pushes would write: the playing song and the upcoming list.
  async fn publish(&mut self) {
    let mut app = self.app.lock().await;
    app.party_play_on_soloist_for_test(self.player.soloist);
    let Some(uri) = self.player.now() else {
      return;
    };
    // A song file plays through the app's own player, which the bench does not model.
    if uri.starts_with("file:") {
      app.current_playback_context = None;
      return;
    }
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
    context.repeat_state = if self.player.repeats_one {
      rspotify::model::RepeatState::Track
    } else {
      rspotify::model::RepeatState::Off
    };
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
    // The driver's tick: a list the app keeps in order goes on before the song ends.
    app.sorted_tick();
    if *app.party_status() == sync::PartyStatus::Hosting && app.party_share_due() {
      app.dispatch(IoEvent::SyncPlayback);
    }
  }

  /// What this member's Queue tab lists after the playing song.
  async fn next(&self) -> Vec<String> {
    let app = self.app.lock().await;
    if app.party_host_list().is_some() {
      return app
        .party_host_rows()
        .into_iter()
        .filter_map(|t| t.uri)
        .collect();
    }
    let sync::SyncMessage::SyncState {
      party: Some(party), ..
    } = app.party_host_state()
    else {
      return Vec::new();
    };
    crate::core::party_plan::read_list(&party.next.unwrap_or_default(), 20)
  }

  async fn heading(&self) -> Option<String> {
    self.app.lock().await.party_list_label()
  }

  /// Runs what the app asked for and what the relay brought; `true` when there was anything.
  async fn step(&mut self) -> bool {
    self.publish().await;
    let events: Vec<IoEvent> = self.rx.try_iter().collect();
    let mut busy = !events.is_empty();
    for event in events {
      match event {
        IoEvent::StartPlayback(None, Some(asked), asked_offset) => {
          let file = asked[0].starts_with("file:");
          let (mut uris, mut offset) = (asked.clone(), asked_offset);
          // A list started inside its playlist plays there.
          let ordered = self
            .app
            .lock()
            .await
            .ordered_start_context(&asked)
            .is_some();
          if self.player.soloist && !file && !ordered {
            let Some(list) = soloist_list(&asked, asked_offset) else {
              self.player.dropped += 1;
              self.player.playing = false;
              continue;
            };
            (uris, offset) = (list, None);
          }
          {
            // A song file plays through the app's own player: it owns the sound until a
            // Spotify start takes it back (`Network::start_playback` in the engine).
            let mut app = self.app.lock().await;
            if file {
              app.claim_decoded_sink(crate::core::source::Source::Local);
              app.party_play_file_for_test(Some(crate::core::app::PartyNow {
                uri: Some(uris[offset.unwrap_or(0)].clone()),
                title: Some("Song".into()),
                duration_ms: Some(200_000),
                position_ms: 0,
                is_playing: true,
              }));
            } else {
              app.release_decoded_sink_claim();
              app.party_play_file_for_test(None);
            }
          }
          let start = self.app.lock().await.party_start_for(&asked);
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
        IoEvent::AddItemToQueue(uri) => self.player.queue.push(uri),
        IoEvent::PlayQueueEntry(uri, _) => {
          self.player.position_ms = 0;
          if let Some(at) = self.player.queue.iter().position(|u| *u == uri) {
            self.player.queue.drain(..=at);
            self.player.queued_now = Some(uri);
          } else if let Some(at) = self
            .player
            .list
            .iter()
            .skip(self.player.at)
            .position(|u| *u == uri)
          {
            self.player.queued_now = None;
            self.player.at += at;
          }
        }
        IoEvent::Repeat(state) => {
          self.player.repeats_one = state == rspotify::model::RepeatState::Track;
        }
        IoEvent::GetPartyTracks(ids) => {
          let named = ids.iter().map(|id| {
            if id.starts_with("spotify:") {
              track_info(id)
            } else {
              track_info(&format!("spotify:track:{id}"))
            }
          });
          self.app.lock().await.party_learn_tracks(named.collect());
        }
        IoEvent::PartyPick(mut pick) => {
          self.picks += 1;
          if pick.list.is_empty() {
            let read = pick
              .context
              .as_ref()
              .and_then(|uri| self.playlists.get(uri));
            pick.list = read.cloned().unwrap_or_default();
          }
          self
            .network
            .handle_network_event(IoEvent::PartyPick(pick))
            .await;
        }
        IoEvent::SetUserQueue(uris) => self.player.queue = uris,
        event @ (IoEvent::SyncPlayback
        | IoEvent::PartyPlaybackCommand(..)
        | IoEvent::SetPartyControlMode(_)
        | IoEvent::RejoinParty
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

thread_local! {
  /// This test talks to a relay over a real network: quiet means quiet for longer.
  static LIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Lets everything settle: every member runs until no one has anything left to do.
async fn settle(members: &mut [&mut Member]) {
  let pause = if LIVE.with(std::cell::Cell::get) {
    Duration::from_millis(60)
  } else {
    Duration::from_millis(4)
  };
  let mut quiet = 0;
  while quiet < 5 {
    let mut busy = false;
    for member in members.iter_mut() {
      busy |= member.step().await;
    }
    quiet = if busy { 0 } else { quiet + 1 };
    tokio::time::sleep(pause).await;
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
  let (host, ana, ben) = three_at(&relay, mode).await;
  (relay, host, ana, ben)
}

/// A host and two guests in a new room of `relay`, joined with the code the relay gave.
async fn three_at(relay: &Relay, mode: sync::ControlMode) -> (Member, Member, Member) {
  let mut host = Member::host(relay, mode).await;
  settle(&mut [&mut host]).await;
  let code = host
    .app
    .lock()
    .await
    .party_session()
    .map(|session| session.code.clone())
    .unwrap_or_default();
  let mut ana = Member::join_code(relay, &code, "Ana").await;
  let mut ben = Member::join_code(relay, &code, "Ben").await;
  settle(&mut [&mut host, &mut ana, &mut ben]).await;
  (host, ana, ben)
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

// ---- one list for everyone ----

/// Everyone plays on for `ms` in steps of the host's 2 s tick.
async fn all_play_on(members: &mut [&mut Member], ms: u64) {
  for _ in 0..ms / 2_000 {
    for member in members.iter_mut() {
      member.play_on(2_000);
    }
    round(members).await;
  }
}

async fn assert_one_list(members: &[&mut Member], heading_names: &str) {
  let host = members[0].next().await;
  for (at, member) in members.iter().enumerate() {
    assert_eq!(member.next().await, host);
    assert_eq!(member.player.upcoming().first(), host.first());
    // A host's own list is its plain "Next from ..." at the host.
    if at == 0 && heading_names.contains("the host") {
      continue;
    }
    let heading = member.heading().await.unwrap_or_default();
    assert!(heading.contains(heading_names), "{heading}");
  }
}

#[tokio::test]
async fn the_member_who_starts_a_playlist_provides_what_plays_next_for_everyone() {
  let (relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::SharedControl).await;
  let playlist = "spotify:playlist:5555555555555555555555";
  ana.playlists.insert(playlist.into(), songs(1..300));
  ana
    .app
    .lock()
    .await
    .set_spotify_context_name_for_test(playlist, "Road trip");
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(700..720), 0).await;
  members[1]
    .apply(Action::PlayTrackInContext {
      context: playlist.into(),
      track: song(150),
    })
    .await;
  settle(members).await;
  tokio::time::sleep(Duration::from_millis(260)).await;
  round(members).await;

  for member in members.iter() {
    assert_eq!(member.song(), Some(song(150)));
  }
  assert_eq!(members[0].next().await, songs(151..171));
  assert_one_list(members, "Next from Road trip, by Ana").await;

  // The songs roll on from one to the next, on every player, without a start.
  let starts: Vec<usize> = members.iter().map(|m| m.player.starts.len()).collect();
  all_play_on(members, 2 * SONG_MS + 10_000).await;
  for (member, starts) in members.iter().zip(starts) {
    assert_eq!(member.song(), Some(song(152)));
    assert_eq!(member.player.starts.len(), starts);
  }
  assert_one_list(members, "Next from Road trip, by Ana").await;
  // Where Ana has it from stays with her: no playlist id went out.
  assert!(!relay.room().wire.iter().any(|m| m.contains("playlist")));
  assert_eq!(relay.room().dropped, 0);

  // The host starts something of its own: it provides the list again.
  host_plays(members, songs(700..720), 3).await;
  tokio::time::sleep(Duration::from_millis(260)).await;
  round(members).await;
  assert_eq!(members[0].next().await, songs(704..720));
  assert_eq!(members[0].heading().await, None);
  assert_eq!(
    members[2].heading().await.as_deref(),
    Some("Next up, by the host")
  );
}

#[tokio::test]
async fn a_change_of_the_hosts_queue_reaches_everyones_next_song_without_a_restart() {
  let (_relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::HostOnly).await;
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..5), 0).await;
  all_play_on(members, 20_000).await;
  let starts = members[1].player.starts.len();
  members[0]
    .apply(Action::QueueTrack(track_info(&song(50))))
    .await;
  settle(members).await;
  tokio::time::sleep(Duration::from_millis(260)).await;
  settle(members).await;
  assert_eq!(members[0].next().await[..2], [song(50), song(2)]);
  assert_one_list(members, "by the host").await;
  assert!(members[1].player.position_ms >= 20_000, "the song plays on");

  all_play_on(members, SONG_MS).await;
  for member in members.iter() {
    assert_eq!(member.song(), Some(song(50)));
  }
  all_play_on(members, SONG_MS).await;
  for member in members.iter() {
    assert_eq!(member.song(), Some(song(2)));
  }
  assert_eq!(members[1].player.starts.len(), starts);
}

#[tokio::test]
async fn a_guest_some_seconds_behind_rolls_into_the_next_song_and_is_not_cut_off() {
  let (_relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::HostOnly).await;
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..5), 0).await;
  members[0].play_on(SONG_MS - 500);
  members[1].play_on(SONG_MS - 2_500);
  members[2].play_on(SONG_MS + 800);
  round(members).await;
  // Ben's player ran on first and is left alone; then the host's does.
  assert_eq!(members[2].song(), Some(song(2)));
  members[0].play_on(1_000);
  round(members).await;
  assert_eq!(members[1].song(), Some(song(1)));
  members[1].play_on(3_000);
  round(members).await;
  for member in members.iter() {
    assert_eq!(member.song(), Some(song(2)));
  }
  assert_eq!(members[1].player.starts.len(), 1);
  assert_eq!(members[2].player.starts.len(), 1);
}

#[tokio::test]
async fn the_hosts_repeat_one_and_shuffle_are_everyones() {
  let (_relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::HostOnly).await;
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..5), 0).await;
  members[0].player.repeats_one = true;
  members[0].player.shuffle = true;
  round(members).await;
  all_play_on(members, SONG_MS + 10_000).await;
  for member in members.iter() {
    assert_eq!(member.song(), Some(song(1)));
  }
  assert_eq!(members[1].player.starts.len(), 1);
  assert!(
    members[1]
      .app
      .lock()
      .await
      .party_host_list()
      .unwrap()
      .shuffle
  );
  // The guest's own player keeps the host's order: it does not shuffle by itself.
  assert!(!members[1].player.shuffle);
  members[0].player.repeats_one = false;
  round(members).await;
  all_play_on(members, SONG_MS).await;
  for member in members.iter() {
    assert_eq!(member.song(), Some(song(2)));
  }
}

#[tokio::test]
async fn a_bare_pick_of_an_older_guest_plays_as_before() {
  let (relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::SharedControl).await;
  let from = *relay
    .room()
    .members
    .iter()
    .find(|(_, (name, _))| name == "Ana")
    .unwrap()
    .0;
  let old = serde_json::json!({
    "type": "playback_command", "action": {"play_track": {"uri": song(9)}}, "from": null,
  });
  relay.room().handle(from, &old.to_string());
  let members = &mut [&mut host, &mut ana, &mut ben];
  settle(members).await;
  round(members).await;
  for member in members.iter() {
    assert_eq!(member.song(), Some(song(9)));
  }
}

#[tokio::test]
async fn hostile_lists_and_names_do_no_harm() {
  let (relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::SharedControl).await;
  let from = relay.room().host.unwrap();
  let id = |n: u32| song(n)[14..].to_string();
  let mut next: Vec<String> = (2..60).map(id).collect();
  next[0] = "file:///etc/passwd".into();
  next[1] = "\u{1b}[31m".into();
  let state = serde_json::json!({
    "type": "sync_state", "track_uri": song(1), "position_ms": 0, "is_playing": true,
    "timestamp": sync::now_ms(),
    "party": {"v": 1, "next": next, "queued": 9_999_999, "from": "a\u{0}b".repeat(100), "by": "\n",
      "repeat": "explode", "dur": 1},
  });
  relay.room().handle(from, &state.to_string());
  let members = &mut [&mut host, &mut ana, &mut ben];
  settle(members).await;
  let app = members[1].app.lock().await;
  let shared = app.party_host_list().unwrap();
  assert_eq!(shared.next.as_ref().unwrap().len(), 18);
  assert!(shared.queued <= 18);
  assert_eq!(shared.from.as_ref().unwrap().chars().count(), 100);
  assert_eq!(shared.by, None);
  drop(app);

  // A guest's: no path, no private context, no place outside the list.
  for party in [
    serde_json::json!({"v": 1, "list": ["file:///etc/passwd", song(5)], "at": 77}),
    serde_json::json!({"v": 1, "context": "spotify:playlist:5555555555555555555555"}),
    serde_json::json!({"v": 1, "context": "../../x", "at": 0}),
  ] {
    let from = *relay
      .room()
      .members
      .iter()
      .find(|(_, (name, _))| name == "Ana")
      .unwrap()
      .0;
    members[0].app.lock().await.party_forget_pick_for_test();
    let command = serde_json::json!({
      "type": "playback_command", "action": {"play_track": {"uri": song(5)}}, "party": party,
    });
    relay.room().handle(from, &command.to_string());
    settle(members).await;
    assert_eq!(members[0].player.list, [song(5)]);
  }
}

/// A list the window keeps in its shown order, under "spotagui controls playback".
async fn sorted_start(member: &mut Member, list: Vec<String>, at: usize) {
  member
    .app
    .lock()
    .await
    .sorted_play(crate::core::app::SortedStart {
      context: Some("spotify:playlist:5555555555555555555555".into()),
      tracks: list.iter().map(|uri| track_info(uri)).collect(),
      offset: at,
      sort: Some("title".into()),
      controlled: true,
    });
}

#[tokio::test]
async fn a_sorted_list_of_the_host_is_the_rooms_and_a_guests_own_never_leaks_into_the_party() {
  let relay = Relay::start().await;
  let mut host = Member::host(&relay, sync::ControlMode::HostOnly).await;
  // Ana plays a sorted list of her own under control when she joins.
  let mut ana = Member::new(&relay);
  ana.app.lock().await.native_queue = vec![track_info(&song(80))];
  sorted_start(&mut ana, vec![song(33), song(31), song(32)], 0).await;
  settle(&mut [&mut host, &mut ana]).await;
  assert_eq!(ana.song(), Some(song(33)));
  ana.network.join_party("ABC123".into(), "Ana".into()).await;
  ana.connected().await;

  // The host's sorted list: its order is what everyone has next, and the song handed to the
  // host's player is no queued row.
  sorted_start(&mut host, vec![song(3), song(1), song(2), song(4)], 0).await;
  let members = &mut [&mut host, &mut ana];
  settle(members).await;
  tokio::time::sleep(Duration::from_millis(260)).await;
  round(members).await;
  assert_eq!(members[0].next().await, [song(1), song(2), song(4)]);
  assert_one_list(members, "by the host").await;
  {
    let app = members[1].app.lock().await;
    assert_eq!(app.party_host_list().unwrap().queued, 0);
    // Ana's own list stopped keeping its order: the host's plays here.
    assert_eq!(app.sorted_order(), None);
    assert!(app.delegated_queue_uris().is_empty());
  }
  all_play_on(members, SONG_MS + 6_000).await;
  for member in members.iter() {
    assert_eq!(member.song(), Some(song(1)));
  }
  assert_eq!(members[1].player.starts.len(), 2, "her own and the host's");
  assert!(!relay
    .room()
    .wire
    .iter()
    .any(|m| m.contains(&song(33)[14..])));

  // Leaving: her own queue is back, nothing of the party's or of her old list in it.
  members[1].app.lock().await.dispatch(IoEvent::LeaveParty);
  settle(members).await;
  let app = members[1].app.lock().await;
  let own: Vec<_> = app
    .native_queue
    .iter()
    .filter_map(|t| t.uri.clone())
    .collect();
  assert_eq!(own, [song(80)]);
  assert_eq!(app.sorted_order(), None);
}

// ---- guests' requests ----

#[tokio::test]
async fn two_guests_pressing_next_for_the_same_song_skip_one_song() {
  let (relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::SharedControl).await;
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..9), 0).await;
  round(members).await;
  members[1].apply(Action::NextTrack).await;
  members[2].apply(Action::NextTrack).await;
  settle(members).await;
  round(members).await;
  for member in members.iter() {
    assert_eq!(member.song(), Some(song(2)));
  }
  let commands = relay
    .room()
    .wire
    .iter()
    .filter(|m| m.contains("next_track"))
    .count();
  assert_eq!(commands, 2, "both were sent, one counted");
  // Ana presses twice quickly: she means two songs.
  members[1].apply(Action::NextTrack).await;
  members[1].apply(Action::NextTrack).await;
  settle(members).await;
  round(members).await;
  for member in members.iter() {
    assert_eq!(member.song(), Some(song(4)));
  }
}

#[tokio::test]
async fn a_guest_queues_shuffles_and_jumps_through_the_host() {
  let (_relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::SharedControl).await;
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..9), 0).await;
  members[1]
    .apply(Action::QueueTrack(track_info(&song(60))))
    .await;
  members[1]
    .app
    .lock()
    .await
    .queue_next_many(vec![track_info(&song(61)), track_info(&song(62))]);
  settle(members).await;
  tokio::time::sleep(Duration::from_millis(260)).await;
  round(members).await;
  // Nothing went into Ana's own queue; the host's has them, named.
  assert!(members[1].app.lock().await.native_queue.is_empty());
  // The bench's player is a remote device, whose queue has no front: all three are next.
  let mut next = members[0].next().await[..3].to_vec();
  next.sort();
  assert_eq!(next, [song(60), song(61), song(62)]);
  assert_one_list(members, "by the host").await;
  let rows = members[2].app.lock().await.party_host_rows();
  assert_eq!(
    rows[0].name,
    format!("Song {}", rows[0].uri.clone().unwrap())
  );

  members[2].apply(Action::ToggleShuffle).await;
  settle(members).await;
  round(members).await;
  assert!(members[0].player.shuffle);
  assert!(
    members[1]
      .app
      .lock()
      .await
      .party_host_list()
      .unwrap()
      .shuffle
  );
  assert!(!members[1].player.shuffle);

  // Play now on the host's third row at Ben: the host jumps there, its list stays.
  members[2]
    .app
    .lock()
    .await
    .play_spotify_queue_entry(song(60), 2);
  settle(members).await;
  tokio::time::sleep(Duration::from_millis(260)).await;
  round(members).await;
  for member in members.iter() {
    assert_eq!(member.song(), Some(song(60)));
  }
}

#[tokio::test]
async fn host_controls_keeps_a_guests_queue_and_modes_at_home_and_sends_nothing() {
  let (relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::HostOnly).await;
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..9), 0).await;
  let sent = relay.room().wire.len();
  members[1]
    .apply(Action::QueueTrack(track_info(&song(60))))
    .await;
  members[1].apply(Action::ToggleShuffle).await;
  members[1].apply(Action::CycleRepeat).await;
  settle(members).await;
  assert!(relay.room().wire[sent..]
    .iter()
    .all(|m| m.contains("sync_state")));
  assert!(members[1].app.lock().await.native_queue.is_empty());
  assert!(!members[1].player.shuffle);
  assert!(!members[0].player.shuffle);
}

#[tokio::test]
async fn a_guest_that_floods_the_host_moves_it_only_so_far() {
  let (_relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::SharedControl).await;
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..60), 0).await;
  for _ in 0..40 {
    members[1]
      .app
      .lock()
      .await
      .dispatch(IoEvent::PartyPlaybackCommand(PlaybackAction::NextTrack));
  }
  settle(members).await;
  let at = members[0].player.at;
  assert!((1..=10).contains(&at), "{at}");
}

// ---- song files ----

const ENTRY: &str = "spotify:local:Band:Record:Song:200";

/// A song file of a member's music folder, with the tags `ENTRY` names.
fn song_file(member: &str) -> TrackInfo {
  let mut track =
    crate::core::test_helpers::queued_track(&format!("file:///{member}/song.mp3"), "Song");
  track.artists = vec!["Band".into()];
  track.album = "Record".into();
  track.duration_ms = 200_000;
  track
}

/// The member's music folder holds `songs`; the party matches by tags.
async fn folder(member: &Member, songs: Vec<TrackInfo>) {
  let files: HashMap<String, String> = songs
    .iter()
    .map(|song| (ENTRY.to_string(), song.uri.clone().unwrap()))
    .collect();
  member.app.lock().await.set_party_files(
    Arc::new(move |entry: &str| files.get(entry).cloned()),
    &songs,
  );
}

fn host_state(uri: &str, extra: serde_json::Value) -> String {
  let mut party = serde_json::json!({"v": 1, "title": "Song", "dur": 200_000});
  if let (Some(party), Some(extra)) = (party.as_object_mut(), extra.as_object()) {
    party.extend(extra.clone());
  }
  serde_json::json!({
    "type": "sync_state", "track_uri": uri, "position_ms": 0, "is_playing": true,
    "timestamp": sync::now_ms(), "party": party,
  })
  .to_string()
}

#[tokio::test]
async fn a_guest_plays_its_own_copy_of_the_hosts_song_file_or_says_it_has_none() {
  let (relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::HostOnly).await;
  folder(&ana, vec![song_file("ana")]).await;
  folder(&ben, Vec::new()).await;
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..3), 0).await;
  let from = relay.room().host.unwrap();
  relay
    .room()
    .handle(from, &host_state(ENTRY, serde_json::json!({})));
  settle(members).await;

  assert_eq!(members[1].player.list, ["file:///ana/song.mp3"]);
  assert!(!members[2].player.playing);
  let said = members[2]
    .app
    .lock()
    .await
    .status_message()
    .map(str::to_owned);
  assert_eq!(
    said.as_deref(),
    Some("You don't have 'Song' by Band. You're back with the next song.")
  );
  // The host goes on with a Spotify song: Ben is back.
  relay
    .room()
    .handle(from, &host_state(&song(2), serde_json::json!({})));
  settle(members).await;
  assert_eq!(members[2].song(), Some(song(2)));
}

#[tokio::test]
async fn a_guests_song_file_goes_out_as_its_tags_and_the_host_plays_its_copy_or_skips_it() {
  let (relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::SharedControl).await;
  folder(&ana, vec![song_file("ana")]).await;
  folder(&host, vec![song_file("host")]).await;
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..3), 0).await;
  members[1]
    .apply(Action::PlayUris {
      uris: vec!["file:///ana/song.mp3".into(), song(7)],
      offset: Some(0),
    })
    .await;
  settle(members).await;
  assert!(!relay.room().wire.iter().any(|m| m.contains("file:")));
  assert!(relay.room().wire.iter().any(|m| m.contains(ENTRY)));
  assert_eq!(members[0].player.list, ["file:///host/song.mp3"]);

  // A host without the song skips it for the room and says so to everyone.
  folder(&members[0], Vec::new()).await;
  members[0].app.lock().await.party_forget_pick_for_test();
  members[1]
    .apply(Action::PlayUris {
      uris: vec!["file:///ana/song.mp3".into(), song(7)],
      offset: Some(0),
    })
    .await;
  settle(members).await;
  round(members).await;
  for member in members.iter() {
    assert_eq!(member.song(), Some(song(7)));
  }
  let said = members[2]
    .app
    .lock()
    .await
    .status_message()
    .map(str::to_owned);
  assert_eq!(
    said.as_deref(),
    Some("The host doesn't have 'Song' by Band, so it was skipped")
  );
}

#[test]
fn a_playing_song_file_is_named_by_its_tags_and_never_by_its_path() {
  let (tx, _rx) = std::sync::mpsc::channel();
  let mut app = App::new(tx, UserConfig::new(), Some(SystemTime::now()));
  app.set_party_files(Arc::new(|_: &str| None), &[song_file("me")]);
  assert_eq!(
    app.party_entry_of("file:///me/song.mp3").as_deref(),
    Some(ENTRY)
  );
  assert_eq!(app.party_entry_of("file:///me/other.mp3"), None);
  assert_eq!(app.party_entry_of(&song(1)), Some(song(1)));
}

// ---- the room ----

#[tokio::test]
async fn a_guest_whose_connection_breaks_joins_again_and_keeps_its_own_queue_aside() {
  let (relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::SharedControl).await;
  ana.app.lock().await.native_queue = vec![track_info(&song(80))];
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..9), 0).await;
  round(members).await;
  assert_eq!(
    members[2].app.lock().await.party_session().unwrap().guests,
    ["Ana"]
  );

  relay.cut("Ana");
  for _ in 0..20 {
    settle(members).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
  }
  round(members).await;
  {
    let app = members[1].app.lock().await;
    assert_eq!(*app.party_status(), sync::PartyStatus::Joined);
    assert!(app.native_queue.is_empty(), "still put aside");
    assert_eq!(app.party_parked_queue().map(<[_]>::len), Some(1));
  }
  assert_eq!(relay.room().members.len(), 3);
  // She is a member again: her Next counts at the host.
  members[1].apply(Action::NextTrack).await;
  settle(members).await;
  round(members).await;
  for member in members.iter() {
    assert_eq!(member.song(), Some(song(2)));
  }
}

#[tokio::test]
async fn a_host_whose_connection_breaks_is_told_and_its_guests_get_their_queue_back() {
  let (relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::HostOnly).await;
  ana.app.lock().await.native_queue = vec![track_info(&song(80))];
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..9), 0).await;
  relay.cut("Host");
  for _ in 0..10 {
    settle(members).await;
  }
  let app = members[0].app.lock().await;
  assert!(app.party_session().is_none());
  assert_eq!(
    app.status_message(),
    Some("The connection to the party was lost. Start a new party to go on.")
  );
  drop(app);
  let app = members[1].app.lock().await;
  assert!(app.party_session().is_none());
  assert_eq!(app.native_queue.len(), 1);
}

#[tokio::test]
async fn a_host_that_stops_playing_stops_its_guests_once() {
  let (_relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::HostOnly).await;
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..9), 0).await;
  // The host goes to something no guest can follow.
  members[0].player = Player::default();
  members[0].app.lock().await.current_playback_context = None;
  members[0].seen = None;
  for _ in 0..3 {
    round(members).await;
    tokio::time::sleep(Duration::from_millis(40)).await;
  }
  assert!(!members[1].player.playing);
  assert!(!members[2].player.playing);
  // Ana plays something herself: she is not paused again.
  members[1].player.playing = true;
  round(members).await;
  assert!(members[1].player.playing);
}

#[tokio::test]
async fn a_guest_the_relay_refuses_while_it_joins_again_tries_again_and_stays_in_the_party() {
  let (relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::SharedControl).await;
  ana.app.lock().await.native_queue = vec![track_info(&song(80))];
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..9), 0).await;
  relay.room().refuse = 1;
  relay.cut("Ana");
  for _ in 0..30 {
    settle(members).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
  }
  round(members).await;
  assert_eq!(relay.room().refuse, 0, "the first try was refused");
  let app = members[1].app.lock().await;
  assert_eq!(*app.party_status(), sync::PartyStatus::Joined);
  assert!(app.party_session().is_some());
  assert!(!app.party_rejoining());
  assert!(app.api_error().is_empty(), "{:?}", app.api_error());
  assert_eq!(app.status_message(), Some("Back in the party"));
  assert_eq!(app.party_parked_queue().map(<[_]>::len), Some(1));
}

#[tokio::test]
async fn a_host_controls_guest_cannot_skip_and_its_player_is_not_moved() {
  let (_relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::HostOnly).await;
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..9), 0).await;
  members[1].apply(Action::NextTrack).await;
  settle(members).await;
  assert_eq!(members[1].song(), Some(song(1)));
  assert_eq!(members[0].song(), Some(song(1)));
  let said = members[1]
    .app
    .lock()
    .await
    .status_message()
    .map(str::to_owned);
  assert!(said.is_some_and(|said| said.contains("host")));
}

#[tokio::test]
async fn a_new_host_song_whose_list_is_not_known_yet_loads_alone() {
  let (relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::HostOnly).await;
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..9), 0).await;
  round(members).await;
  // The host's first state of song 2 does not know its list yet.
  let from = relay.room().host.unwrap();
  relay
    .room()
    .handle(from, &host_state(&song(2), serde_json::json!({})));
  settle(members).await;
  for guest in &members[1..] {
    let list = &guest.player.list;
    assert_eq!(
      list.iter().filter(|uri| **uri == song(2)).count(),
      1,
      "{list:?}"
    );
  }
}

// ---- names and pictures ----

const PIC: &str = "https://i.scdn.co/image/ab6775700000ee85";

async fn sign_in(member: &Member, id: &str, name: Option<&str>, pic: Option<&str>) {
  *member.app.lock().await.user_mut() = Some(crate::core::app::UserInfo {
    id: id.to_string(),
    display_name: name.map(str::to_string),
    country: None,
    image_url: pic.map(|pic| format!("{PIC}{pic}")),
  });
}

#[tokio::test]
async fn members_see_each_others_spotify_name_and_picture_in_everyone_controls() {
  let (relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::SharedControl).await;
  sign_in(&host, "acct-host-id", Some("Nia Okafor"), Some("host")).await;
  sign_in(&ana, "acct-ana-id", Some("Ana"), Some("ana")).await;
  // Ben has no picture and only the account id for a name.
  sign_in(&ben, "acct-ben-id", Some("acct-ben-id"), None).await;
  let members = &mut [&mut host, &mut ana, &mut ben];
  // An idle host names no members: the members list rides on a playing host's states.
  host_plays(members, songs(1..4), 0).await;
  round(members).await;

  // The host lists its guests' pictures, in the order of its guests.
  let (_, pics) = members[0].app.lock().await.party_pics();
  assert_eq!(pics, [Some(format!("{PIC}ana")), None]);
  // A guest sees the host's name and picture and the other guest's, never its own twice.
  let app = members[2].app.lock().await;
  assert_eq!(app.party_session().unwrap().host_name, "Nia Okafor");
  assert_eq!(app.party_session().unwrap().guests, ["Ana"]);
  assert_eq!(
    app.party_pics(),
    (Some(format!("{PIC}host")), vec![Some(format!("{PIC}ana"))])
  );
  drop(app);
  // The account id is shared nowhere on the wire.
  assert!(relay.room().wire.iter().all(|raw| !raw.contains("acct-")));
}

#[tokio::test]
async fn a_guests_picture_stays_with_the_host_only_while_it_is_in_the_room() {
  let (_relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::SharedControl).await;
  sign_in(&ana, "a", Some("Ana"), Some("ana")).await;
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..4), 0).await;
  round(members).await;
  assert_eq!(
    members[0].app.lock().await.party_pics().1,
    [Some(format!("{PIC}ana")), None]
  );
  members[1].app.lock().await.dispatch(IoEvent::LeaveParty);
  settle(members).await;
  round(members).await;
  let (_, pics) = members[2].app.lock().await.party_pics();
  assert!(pics.is_empty());
  assert_eq!(members[0].app.lock().await.party_pics().1, [None]);
}

#[tokio::test]
async fn in_host_controls_the_relay_passes_no_guest_message_so_only_the_hosts_profile_travels() {
  let (relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::HostOnly).await;
  sign_in(&host, "h", Some("Nia Okafor"), Some("host")).await;
  sign_in(&ana, "a", Some("Ana"), Some("ana")).await;
  let members = &mut [&mut host, &mut ana, &mut ben];
  round(members).await;
  round(members).await;
  // Nobody was asked to send a hello: the relay would have dropped it.
  assert!(relay
    .room()
    .wire
    .iter()
    .all(|raw| !raw.contains("\"hello\"")));
  assert_eq!(members[0].app.lock().await.party_pics().1, [None, None]);
  let app = members[1].app.lock().await;
  assert_eq!(app.party_pics().0, Some(format!("{PIC}host")));
  assert_eq!(app.party_session().unwrap().host_name, "Nia Okafor");
  drop(app);
  // Switching the room to Everyone controls lets the guests say who they are.
  members[0].apply(Action::TogglePartyControlMode).await;
  settle(members).await;
  round(members).await;
  round(members).await;
  assert_eq!(
    members[0].app.lock().await.party_pics().1,
    [Some(format!("{PIC}ana")), None]
  );
}

#[tokio::test]
async fn a_picture_that_is_not_a_spotify_image_never_reaches_a_window() {
  let (relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::SharedControl).await;
  // The account says an address outside the allow-list: it is not even sent.
  *ana.app.lock().await.user_mut() = Some(crate::core::app::UserInfo {
    id: "a".into(),
    display_name: Some("Ana".into()),
    country: None,
    image_url: Some("https://evil.example/pic.png".into()),
  });
  let members = &mut [&mut host, &mut ana, &mut ben];
  round(members).await;
  round(members).await;
  assert!(relay
    .room()
    .wire
    .iter()
    .all(|raw| !raw.contains("evil.example")));
  // A hostile member that sends its own hello gets nothing listed.
  let hostile = serde_json::json!({
    "type": "playback_command", "action": "hello",
    "party": {"v": 2, "pic": "https://i.scdn.co.evil.example/x"},
  });
  let id = relay
    .room()
    .members
    .iter()
    .find(|(_, (n, _))| n == "Ana")
    .map(|(id, _)| *id)
    .unwrap();
  relay.room().handle(id, &hostile.to_string());
  settle(members).await;
  round(members).await;
  assert_eq!(members[0].app.lock().await.party_pics().1, [None, None]);
}

#[tokio::test]
async fn an_older_host_without_profiles_is_followed_and_never_sent_a_hello() {
  let (relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::SharedControl).await;
  sign_in(&ana, "a", Some("Ana"), Some("ana")).await;
  {
    let mut room = relay.room();
    let old = serde_json::json!({
      "type": "sync_state", "track_uri": song(5), "position_ms": 0, "is_playing": true,
      "timestamp": sync::now_ms(), "party": {"v": 1, "members": ["Ana", "Ben"]},
    });
    let from = room.host.unwrap();
    room.handle(from, &old.to_string());
  }
  let members = &mut [&mut host, &mut ana, &mut ben];
  settle(members).await;
  assert_eq!(members[1].player.list, [song(5)]);
  assert!(relay
    .room()
    .wire
    .iter()
    .all(|raw| !raw.contains("\"hello\"")));
}

// ---- a stuck room and the queue while a song file plays (a live party, row 146) ----

/// Ana picks row 46 of a 51-song list at a Soloist host; then half a minute with no input.
async fn a_later_row_pick(members: &mut [&mut Member]) {
  for member in members.iter_mut() {
    member.player.soloist = true;
  }
  // The host plays a sorted playlist, kept in its order by the sorted session.
  members[0]
    .app
    .lock()
    .await
    .sorted_play(crate::core::app::SortedStart {
      context: Some("spotify:playlist:5555555555555555555555".into()),
      tracks: songs(1..4).iter().map(|uri| track_info(uri)).collect(),
      offset: 0,
      sort: Some("title".into()),
      controlled: false,
    });
  settle(members).await;
  round(members).await;
  for member in members.iter() {
    assert_eq!(member.song(), Some(song(1)));
  }
  members[1]
    .apply(Action::PlayUris {
      uris: songs(100..151),
      offset: Some(46),
    })
    .await;
  settle(members).await;
  round(members).await;

  assert_eq!(
    members[0].player.dropped, 0,
    "the host's player took the start"
  );
  for member in members.iter() {
    assert_eq!(member.song(), Some(song(146)));
  }
  let picks = |members: &[&mut Member]| members.iter().map(|m| m.picks).sum::<usize>();
  assert_eq!(picks(members), 1);
  let starts: Vec<usize> = members.iter().map(|m| m.player.starts.len()).collect();

  // Half a minute of the room with no input: no pick goes out, nobody starts anything again.
  for _ in 0..15 {
    if LIVE.with(std::cell::Cell::get) {
      tokio::time::sleep(Duration::from_secs(2)).await;
    }
    for member in members.iter_mut() {
      member.play_on(2_000);
    }
    round(members).await;
  }
  assert_eq!(picks(members), 1);
  let after: Vec<usize> = members.iter().map(|m| m.player.starts.len()).collect();
  assert_eq!(after, starts);
  for member in members.iter() {
    assert_eq!(member.song(), Some(song(146)));
  }

  // The guest's Next and Previous are skips, never picks; they walk the list it picked from.
  members[1].apply(Action::NextTrack).await;
  settle(members).await;
  round(members).await;
  assert_eq!(picks(members), 1);
  for member in members.iter() {
    assert_eq!(member.song(), Some(song(147)));
  }
  assert_eq!(members[2].next().await, [song(148), song(149), song(150)]);
  members[1].apply(Action::PreviousTrack).await;
  settle(members).await;
  round(members).await;
  for member in members.iter() {
    assert_eq!(member.song(), Some(song(146)));
  }

  // The song ends at the host: the list goes on, not Spotify's autoplay.
  members[0].player.position_ms = SONG_MS - 200;
  settle(members).await;
  round(members).await;
  // The picked list has no context: its next song is in every player's queue already.
  for member in members.iter_mut() {
    member.play_on(300);
  }
  round(members).await;
  assert_eq!(members[0].player.dropped, 0);
  for member in members.iter() {
    assert_eq!(member.song(), Some(song(147)));
  }
  assert_eq!(picks(members), 1);
}

#[tokio::test]
async fn a_guests_pick_from_a_later_row_plays_at_a_soloist_host_and_nothing_picks_again_by_itself()
{
  let (relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::SharedControl).await;
  a_later_row_pick(&mut [&mut host, &mut ana, &mut ben]).await;
  let wire_picks = relay
    .room()
    .wire
    .iter()
    .filter(|message| message.contains("play_track"))
    .count();
  assert_eq!(wire_picks, 1);
}

/// The host plays its own copy of `ENTRY`; Ana has it too.
async fn on_a_song_file(members: &mut [&mut Member]) {
  members[0].player.soloist = true;
  folder(&*members[0], vec![song_file("host")]).await;
  folder(&*members[1], vec![song_file("ana")]).await;
  host_plays(members, songs(1..3), 0).await;
  members[0]
    .apply(Action::PlayUris {
      uris: vec!["file:///host/song.mp3".into()],
      offset: Some(0),
    })
    .await;
  settle(members).await;
  round(members).await;
  assert_eq!(members[1].player.list, ["file:///ana/song.mp3"]);
}

/// The song file at the host ends: the queue router takes the own queue's head (the engine's
/// `advance_native_queue`) and, under Soloist, starts it as an ordinary start.
async fn host_file_ends(members: &mut [&mut Member]) {
  {
    let mut app = members[0].app.lock().await;
    let head = app.native_queue.remove(0).uri.unwrap();
    assert!(app.queue_start_on_soloist(&head, true));
  }
  settle(members).await;
  round(members).await;
}

async fn host_queue(member: &Member) -> Vec<Option<String>> {
  member
    .app
    .lock()
    .await
    .native_queue
    .iter()
    .map(|t| t.uri.clone())
    .collect()
}

async fn the_host_queues_while_its_file_plays(members: &mut [&mut Member]) {
  on_a_song_file(members).await;
  members[0]
    .apply(Action::QueueTrack(track_info(&song(20))))
    .await;
  settle(members).await;
  round(members).await;

  assert_eq!(
    host_queue(&*members[0]).await,
    [Some(song(20))],
    "in the host's own queue"
  );
  assert!(
    members[0].player.queue.is_empty(),
    "not in the paused player's queue"
  );
  assert_eq!(members[1].next().await, [song(20)]);
  assert_eq!(members[2].next().await, [song(20)]);

  host_file_ends(members).await;
  for member in members.iter() {
    assert_eq!(member.song(), Some(song(20)));
  }
}

async fn a_guest_queues_while_the_hosts_file_plays(members: &mut [&mut Member]) {
  on_a_song_file(members).await;
  members[1]
    .apply(Action::QueueTrack(track_info(&song(21))))
    .await;
  assert_eq!(
    members[1].app.lock().await.status_message(),
    Some("Sent to the host's queue")
  );
  settle(members).await;
  round(members).await;

  assert_eq!(host_queue(&*members[0]).await, [Some(song(21))]);
  assert_eq!(members[1].next().await, [song(21)]);
  assert_eq!(members[2].next().await, [song(21)]);

  host_file_ends(members).await;
  for member in members.iter() {
    assert_eq!(member.song(), Some(song(21)));
  }
}

#[tokio::test]
async fn the_hosts_add_to_queue_while_a_song_file_plays_is_shown_to_everyone_and_plays_next() {
  let (_relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::SharedControl).await;
  the_host_queues_while_its_file_plays(&mut [&mut host, &mut ana, &mut ben]).await;
}

#[tokio::test]
async fn a_guests_add_to_queue_while_the_host_plays_a_song_file_reaches_the_hosts_queue() {
  let (_relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::SharedControl).await;
  a_guest_queues_while_the_hosts_file_plays(&mut [&mut host, &mut ana, &mut ben]).await;
}

/// The same three cases against a local copy of the real relay (`worker-relay/`, run with
/// `wrangler dev --local`), never the deployed one. Run by hand:
/// `SPOTAGUI_PARTY_RELAY=ws://127.0.0.1:<port>/ws cargo test ... -- --ignored live_relay`.
/// The relay lets one address create and join 10 times an hour: this uses 3 and 6.
#[tokio::test]
#[ignore = "needs a local relay (SPOTAGUI_PARTY_RELAY)"]
async fn the_live_relay_cases_hold_against_a_local_copy_of_the_relay() {
  let Ok(url) = std::env::var("SPOTAGUI_PARTY_RELAY") else {
    return;
  };
  assert!(
    url.starts_with("ws://127.0.0.1:") || url.starts_with("ws://localhost:"),
    "a local relay only: {url}"
  );
  LIVE.with(|live| live.set(true));
  let relay = Relay::external(&url);
  let mode = sync::ControlMode::SharedControl;
  let (mut host, mut ana, mut ben) = three_at(&relay, mode.clone()).await;
  assert_eq!(
    host.app.lock().await.party_session().unwrap().guests.len(),
    2
  );
  a_later_row_pick(&mut [&mut host, &mut ana, &mut ben]).await;
  drop((host, ana, ben));
  let (mut host, mut ana, mut ben) = three_at(&relay, mode.clone()).await;
  the_host_queues_while_its_file_plays(&mut [&mut host, &mut ana, &mut ben]).await;
  drop((host, ana, ben));
  let (mut host, mut ana, mut ben) = three_at(&relay, mode.clone()).await;
  a_guest_queues_while_the_hosts_file_plays(&mut [&mut host, &mut ana, &mut ben]).await;
}

// ---- a guest's own player ----

#[tokio::test]
async fn soloist_guests_play_the_hosts_next_songs_to_their_ends_and_never_autoplay() {
  let (_relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::HostOnly).await;
  ana.player.soloist = true;
  ben.player.soloist = true;
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..9), 0).await;
  for n in 2..5 {
    all_play_on(members, SONG_MS).await;
    for member in members.iter() {
      assert_eq!(member.song(), Some(song(n)));
      assert!(member.player.playing);
    }
  }
  assert_eq!(members[1].player.starts.len(), 1, "each rolls on by itself");
  assert_eq!(members[2].player.starts.len(), 1);
}

#[tokio::test]
async fn a_guests_own_pause_in_host_controls_holds_over_song_changes_until_it_plays() {
  let (_relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::HostOnly).await;
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..9), 0).await;
  all_play_on(members, 10_000).await;
  members[1].apply(Action::TogglePlayback).await;
  settle(members).await;
  assert!(!members[1].player.playing);
  all_play_on(members, 20_000).await;
  assert!(
    !members[1].player.playing,
    "the host's states leave it paused"
  );
  members[0].apply(Action::NextTrack).await;
  settle(members).await;
  all_play_on(members, 40_000).await;
  assert!(!members[1].player.playing, "and so does its next song");
  assert_eq!(members[1].song(), Some(song(1)));
  assert_eq!(members[2].song(), Some(song(2)));

  // Play: on with the host's song, where the host is, at once.
  members[1].apply(Action::TogglePlayback).await;
  members[1].step().await;
  assert!(members[1].player.playing);
  assert_eq!(members[1].song(), Some(song(2)));
  assert!(members[1].player.position_ms >= 38_000);

  // On the same song it goes to the host's place.
  members[1].apply(Action::TogglePlayback).await;
  settle(members).await;
  all_play_on(members, 20_000).await;
  members[1].apply(Action::TogglePlayback).await;
  settle(members).await;
  round(members).await;
  assert!(members[1].player.playing);
  let apart = members[1]
    .player
    .position_ms
    .abs_diff(members[0].player.position_ms);
  assert!(apart <= 3_000, "{apart}");

  // The pause ends with the party: her play is her own player's again.
  members[1].apply(Action::TogglePlayback).await;
  settle(members).await;
  members[1].app.lock().await.dispatch(IoEvent::LeaveParty);
  settle(members).await;
  assert!(!members[1].player.playing);
  let song = members[1].song();
  members[1].apply(Action::TogglePlayback).await;
  settle(members).await;
  assert!(members[1].player.playing);
  assert_eq!(members[1].song(), song);
}

#[tokio::test]
async fn repeat_one_seeks_no_guest_at_the_songs_seam() {
  let (_relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::HostOnly).await;
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..5), 0).await;
  members[0].player.repeats_one = true;
  round(members).await;
  // Ana is two seconds behind: the host begins again, she still plays the song's end.
  members[0].player.position_ms = 1_000;
  members[1].player.position_ms = SONG_MS - 1_000;
  members[2].player.position_ms = 90_000;
  round(members).await;
  assert_eq!(members[1].player.position_ms, SONG_MS - 1_000);
  assert!(
    members[2].player.position_ms < 3_000,
    "a real gap is closed"
  );
}

// ---- guests' requests, again ----

#[tokio::test]
async fn a_guest_without_the_hosts_song_file_skips_one_song_with_one_next() {
  let (_relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::SharedControl).await;
  folder(&host, vec![song_file("host")]).await;
  folder(&ana, vec![song_file("ana")]).await;
  folder(&ben, Vec::new()).await;
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..3), 0).await;
  host_plays(
    members,
    vec!["file:///host/song.mp3".into(), song(2), song(3)],
    0,
  )
  .await;
  assert_eq!(
    members[1].player.now().as_deref(),
    Some("file:///ana/song.mp3")
  );
  round(members).await;
  // Both name the song by its tags, whatever path or no path it has at them.
  assert_eq!(
    members[1].app.lock().await.party_seen().as_deref(),
    Some(ENTRY)
  );
  assert_eq!(
    members[2].app.lock().await.party_seen().as_deref(),
    Some(ENTRY)
  );
  let mut app = members[0].app.lock().await;
  assert!(app.party_host_skip_counts(Some("Ana"), Some(ENTRY)));
  assert!(
    !app.party_host_skip_counts(Some("Ben"), Some(ENTRY)),
    "the same song from another guest: one skip"
  );
}

#[tokio::test]
async fn a_guests_shuffle_button_draws_from_the_whole_playlist() {
  let (_relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::SharedControl).await;
  let playlist = "spotify:playlist:5555555555555555555555";
  ana.playlists.insert(playlist.into(), songs(1..900));
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(950..960), 0).await;
  // What the window's Shuffle sends, in one go.
  members[1].apply(Action::SetShuffle(true)).await;
  members[1]
    .apply(Action::PlayContext {
      uri: playlist.into(),
      offset: None,
    })
    .await;
  settle(members).await;
  round(members).await;
  let late = members[0]
    .next()
    .await
    .iter()
    .filter(|uri| **uri > song(100))
    .count();
  assert!(late > 3, "{late} of 20 are after the first hundred");
  assert!(members[0].player.shuffle);
}

#[tokio::test]
async fn songs_the_hosts_player_cannot_queue_are_named_to_the_guest() {
  let (_relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::SharedControl).await;
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..5), 0).await;
  members[0].app.lock().await.native_queue =
    (100..295).map(|n| track_info(&song(n))).collect::<Vec<_>>();
  members[1]
    .app
    .lock()
    .await
    .queue_next_many((20..30).map(|n| track_info(&song(n))).collect());
  settle(members).await;
  round(members).await;
  let app = members[2].app.lock().await;
  let said = app.status_message().unwrap_or_default();
  assert!(said.contains("songs were left out"), "{said}");
}

#[tokio::test]
async fn the_hosts_own_sorted_list_is_not_named_after_the_guest_whose_list_has_its_song() {
  let (_relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::SharedControl).await;
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(700..720), 0).await;
  members[1]
    .apply(Action::PlayUris {
      uris: songs(1..9),
      offset: Some(0),
    })
    .await;
  settle(members).await;
  round(members).await;
  assert!(members[2].heading().await.unwrap().contains("Ana"));
  sorted_start(members[0], vec![song(3), song(20), song(21)], 0).await;
  settle(members).await;
  tokio::time::sleep(Duration::from_millis(260)).await;
  round(members).await;
  let heading = members[2].heading().await.unwrap();
  assert!(heading.contains("the host"), "{heading}");
}

// ---- names and song files ----

#[tokio::test]
async fn names_that_could_not_be_read_are_asked_for_again_and_episodes_too() {
  let relay = Relay::start().await;
  let mut host = Member::host(&relay, sync::ControlMode::HostOnly).await;
  let mut ana = Member::join(&relay, "Ana").await;
  settle(&mut [&mut host, &mut ana]).await;
  let episode = "spotify:episode:5555555555555555555555";
  let party: sync::PartyInfo =
    serde_json::from_value(serde_json::json!({"v": 2, "next": [song(2), episode]})).unwrap();
  let mut app = ana.app.lock().await;
  let bare = song(2)["spotify:track:".len()..].to_string();
  let missing = app.party_take_list(&party, &song(1));
  assert_eq!(missing, [bare.clone(), episode.to_string()]);
  assert!(app.party_take_list(&party, &song(1)).is_empty());
  app.party_names_failed([song(2), episode.to_string()]);
  assert!(
    app.party_take_list(&party, &song(1)).is_empty(),
    "not at once"
  );
  tokio::time::sleep(Duration::from_millis(40)).await;
  assert_eq!(
    app.party_take_list(&party, &song(1)),
    [bare, episode.to_string()],
    "the list itself did not change"
  );
}

#[test]
fn an_episode_answer_names_its_rows() {
  let rows = named_episodes(&serde_json::json!({"episodes": [
    {"uri": "spotify:episode:5555555555555555555555", "name": "Pilot", "duration_ms": 5, "show": {"name": "Pod"}},
    null,
  ]}));
  assert_eq!(rows.len(), 1);
  assert_eq!((rows[0].name.as_str(), rows[0].duration_ms), ("Pilot", 5));
  assert_eq!(rows[0].artists, ["Pod"]);
}

#[tokio::test]
async fn a_host_song_file_with_tags_too_long_to_take_pauses_the_guest_and_says_so() {
  let (relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::HostOnly).await;
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..3), 0).await;
  assert!(members[1].player.playing);
  let long = format!("spotify:local:{}:b:Song:200", "x".repeat(1_200));
  let from = relay.room().host.unwrap();
  relay
    .room()
    .handle(from, &host_state(&long, serde_json::json!({})));
  settle(members).await;
  assert!(!members[1].player.playing);
  let app = members[1].app.lock().await;
  assert!(app
    .status_message()
    .is_some_and(|said| said.starts_with("You don't have")));
}

// ---- a connection that says nothing ----

fn joined_as(relay: &Relay, name: &str) -> Option<usize> {
  let room = relay.room();
  room
    .members
    .iter()
    .find(|(_, (n, _))| n == name)
    .map(|(id, _)| *id)
}

/// Ana, who takes a silence of `ms` for a lost connection.
async fn impatient_ana(relay: &Relay, ms: u64) -> Member {
  let mut ana = Member::new(relay);
  ana.network.party_limits.silence = Duration::from_millis(ms);
  ana.network.join_party("ABC123".into(), "Ana".into()).await;
  ana.connected().await;
  ana
}

#[tokio::test]
async fn a_guest_that_hears_nothing_any_more_joins_again() {
  let relay = Relay::start().await;
  let mut host = Member::host(&relay, sync::ControlMode::HostOnly).await;
  settle(&mut [&mut host]).await;
  let mut ana = impatient_ana(&relay, 300).await;
  let members = &mut [&mut host, &mut ana];
  settle(members).await;
  let first = joined_as(&relay, "Ana").unwrap();
  // An idle host speaks too: that is enough to count on it.
  round(members).await;
  for _ in 0..20 {
    settle(members).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
  }
  let second = joined_as(&relay, "Ana").unwrap();
  assert_ne!(first, second, "a new connection");
  assert_eq!(
    *members[1].app.lock().await.party_status(),
    sync::PartyStatus::Joined
  );
  // The host itself is away: no try after the other, the relay counts them.
  for _ in 0..20 {
    settle(members).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
  }
  assert_eq!(joined_as(&relay, "Ana"), Some(second));
}

#[tokio::test]
async fn a_quiet_host_of_an_older_version_is_not_taken_for_a_lost_connection() {
  let relay = Relay::start().await;
  let mut host = Member::host(&relay, sync::ControlMode::HostOnly).await;
  settle(&mut [&mut host]).await;
  let mut ana = impatient_ana(&relay, 100).await;
  let first = joined_as(&relay, "Ana");
  let old = serde_json::json!({
    "type": "sync_state", "track_uri": song(5), "position_ms": 0, "is_playing": true,
    "timestamp": sync::now_ms(),
  });
  let from = relay.room().host.unwrap();
  relay.room().handle(from, &old.to_string());
  let members = &mut [&mut host, &mut ana];
  for _ in 0..15 {
    settle(members).await;
  }
  assert_eq!(members[1].song(), Some(song(5)));
  assert_eq!(joined_as(&relay, "Ana"), first);
}

#[tokio::test]
async fn a_relay_that_does_not_answer_holds_up_nothing_and_can_be_cancelled() {
  // It takes the connection and never says a word.
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let mut relay = Relay::external("");
  relay.url = format!("ws://{}/ws", listener.local_addr().unwrap());
  let mut ana = Member::new(&relay);
  let started = std::time::Instant::now();
  ana.network.join_party("ABC123".into(), "Ana".into()).await;
  assert_eq!(
    *ana.app.lock().await.party_status(),
    sync::PartyStatus::Connecting
  );
  ana.network.leave_party().await;
  assert!(started.elapsed() < Duration::from_secs(2));
  {
    let app = ana.app.lock().await;
    assert_eq!(*app.party_status(), sync::PartyStatus::Disconnected);
    assert!(app.party_session().is_none());
    assert!(app.api_error().is_empty());
  }

  // Left alone it gives up by itself.
  ana.network.party_limits.connect = Duration::from_millis(50);
  ana.network.start_party(sync::ControlMode::HostOnly).await;
  ana.connected().await;
  let app = ana.app.lock().await;
  assert_eq!(*app.party_status(), sync::PartyStatus::Disconnected);
  assert!(app.api_error().contains("the relay did not answer"));
}

#[tokio::test]
async fn a_phone_playing_for_a_guest_keeps_no_song_of_the_party_after_it() {
  let (_relay, mut host, mut ana, mut ben) = room_of_three(sync::ControlMode::HostOnly).await;
  let members = &mut [&mut host, &mut ana, &mut ben];
  host_plays(members, songs(1..5), 0).await;
  members[0]
    .apply(Action::QueueTrack(track_info(&song(50))))
    .await;
  settle(members).await;
  tokio::time::sleep(Duration::from_millis(260)).await;
  round(members).await;
  assert_eq!(members[1].player.queue, [song(50)]);
  members[1].app.lock().await.dispatch(IoEvent::LeaveParty);
  settle(members).await;
  assert!(members[1].player.queue.is_empty());
}
