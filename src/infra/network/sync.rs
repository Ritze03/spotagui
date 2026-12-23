use futures::{SinkExt, StreamExt};
use log::{info, warn};
use serde::{Deserialize, Serialize};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio_tungstenite::{connect_async, tungstenite::Message};

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlMode {
  #[default]
  HostOnly,
  SharedControl,
}

impl ControlMode {
  /// The mode a relay message names; any unknown name is host-only.
  pub fn from_wire(mode: &str) -> Self {
    match mode {
      "shared_control" => ControlMode::SharedControl,
      _ => ControlMode::HostOnly,
    }
  }
}

impl std::fmt::Display for ControlMode {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      ControlMode::HostOnly => write!(f, "Host Only"),
      ControlMode::SharedControl => write!(f, "Shared Control"),
    }
  }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackAction {
  Play,
  Pause,
  NextTrack,
  PrevTrack,
  /// Step back a track even past the first seconds, which a plain previous restarts.
  ForcePrevTrack,
  Seek {
    position_ms: u64,
  },
  PlayTrack {
    uri: String,
  },
  /// Songs for the host's queue (tracks as bare ids), at its front or its end. Sent only to a
  /// host that speaks the `party` object: an older one cannot read the message at all.
  QueueTracks {
    tracks: Vec<String>,
    front: bool,
  },
  SetShuffle {
    on: bool,
  },
  /// `off`, `track` or `context`.
  SetRepeat {
    mode: String,
  },
  /// A guest tells the host who it is (its picture, in the `party` object) once it is allowed
  /// to speak: in Everyone controls, the only mode the relay passes a guest's message in. Changes
  /// nothing at the host's player. Sent only to a host whose state carries `v` 2 or more: an
  /// older one cannot read the message at all.
  Hello,
}

/// The song of a host that plays nothing a guest can follow. Why not an empty string: an older
/// guest takes that for a track id and starts it; this is no id in any version.
pub const NO_SONG: &str = "-";

/// What newer versions add to [`SyncMessage::SyncState`] (the host's side) and
/// [`SyncMessage::PlaybackCommand`] (a guest's side): one optional object, so a version that does
/// not know it ignores it and one that does treats a broken one as absent. It comes from other
/// people: every reader bounds it (`core/party_plan.rs`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PartyInfo {
  /// The sender speaks this object (1).
  pub v: u8,
  /// The playing song's title and length: how a guest knows the same song under another uri.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub title: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub dur: Option<u64>,
  // ---- from the host ----
  /// What plays after it at the host, at most 20: tracks as bare ids, song files as their tags.
  /// Absent while the host does not know it (a list that just started).
  #[serde(skip_serializing_if = "Option::is_none")]
  pub next: Option<Vec<String>>,
  /// How many of `next` were queued by hand; the rest is the list's own continuation.
  #[serde(skip_serializing_if = "is_zero")]
  pub queued: usize,
  /// The name of the list that plays, and who started it (absent: the host).
  #[serde(skip_serializing_if = "Option::is_none")]
  pub from: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub by: Option<String>,
  /// The host's modes; `repeat` is `off`, `track` or `context`.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub shuffle: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub repeat: Option<String>,
  /// The guests the host sees, so every guest sees all of them (at most 8).
  #[serde(skip_serializing_if = "Option::is_none")]
  pub members: Option<Vec<String>>,
  /// The picture address of each of `members`, in the same order, `""` for none. A list of its
  /// own and not part of `members`, so a guest that does not know it still reads the names.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub pics: Option<Vec<String>>,
  /// The sender's own Spotify profile: the host's display name (`who`) and picture address, or a
  /// guest's picture in its `hello`. Only what `party_plan::shareable_name` and `read_pic` let
  /// through is sent, and the same checks run again where it is read.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub who: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub pic: Option<String>,
  /// Something everyone should read: a guest's song file the host does not have was skipped.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub note: Option<String>,
  // ---- from a guest that picked a song ----
  /// The list the song was picked from (the part around it), and the song's place in it.
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub list: Vec<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub at: Option<usize>,
  /// The album, artist or show it was picked from, instead of `list`. Never a playlist: its id
  /// can be private, so a playlist always travels as `list`.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub context: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub name: Option<String>,
  /// The host's song on the sender's screen when it sent a command: a skip is meant for it.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub seen: Option<String>,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero(n: &usize) -> bool {
  *n == 0
}

/// The relay drops a message over 4096 UTF-16 units without a word, and adds a name to a guest's:
/// what this version sends stays below.
const MAX_MESSAGE: usize = 3500;

/// The message as it goes out: a list too long for the relay loses the songs farthest from the
/// one that plays or was picked.
fn to_wire(msg: &SyncMessage) -> Result<String, String> {
  let write = |msg: &SyncMessage| serde_json::to_string(msg).map_err(|e| e.to_string());
  let fits = |json: &str| json.encode_utf16().count() <= MAX_MESSAGE;
  let mut json = write(msg)?;
  if fits(&json) {
    return Ok(json);
  }
  let mut msg = msg.clone();
  while !fits(&json) {
    let (SyncMessage::SyncState {
      party: Some(party), ..
    }
    | SyncMessage::PlaybackCommand {
      party: Some(party), ..
    }) = &mut msg
    else {
      break;
    };
    // Names win over pictures: the pictures go first, the last member's first.
    if let Some(pics) = &mut party.pics {
      match pics.iter_mut().rev().find(|pic| !pic.is_empty()) {
        Some(pic) => pic.clear(),
        None => party.pics = None,
      }
    } else if party.pic.is_some() {
      party.pic = None;
    } else if let Some(next) = party.next.as_mut().filter(|next| !next.is_empty()) {
      next.pop();
    } else if party.list.len() > 1 {
      let at = party.at.unwrap_or(0);
      if party.list.len() - 1 > at {
        party.list.pop();
      } else {
        party.list.remove(0);
        party.at = Some(at - 1);
      }
    } else {
      break;
    }
    json = write(&msg)?;
  }
  Ok(json)
}

/// A song a guest picked, with the list it belongs to: what goes to the host.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PartyPick {
  /// The song; `None` for a whole list started from its Play button.
  pub uri: Option<String>,
  /// The list it was picked from, whole; empty when only `context` is known.
  pub list: Vec<String>,
  /// The song's place in `list`.
  pub at: Option<usize>,
  /// The playlist, album, artist or show it was picked from. A playlist's is only used here, to
  /// read its songs.
  pub context: Option<String>,
  pub name: Option<String>,
}

/// The `party` object, or `None` when it is missing or not what this version expects: a message
/// must never be lost because of it.
fn lenient_party<'de, D: serde::Deserializer<'de>>(
  deserializer: D,
) -> Result<Option<Box<PartyInfo>>, D::Error> {
  let value = serde_json::Value::deserialize(deserializer)?;
  Ok(serde_json::from_value(value).ok())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SyncMessage {
  RoomCreated {
    code: String,
    control_mode: String,
  },
  JoinedRoom {
    host_name: String,
    /// Absent from a relay deployed before a late joiner learned the mode.
    #[serde(default)]
    control_mode: Option<String>,
  },
  GuestJoined {
    name: String,
  },
  GuestLeft {
    name: String,
  },
  SyncState {
    /// [`NO_SONG`] when the host plays nothing a guest can follow.
    track_uri: String,
    position_ms: u64,
    is_playing: bool,
    timestamp: u64,
    #[serde(
      default,
      deserialize_with = "lenient_party",
      skip_serializing_if = "Option::is_none"
    )]
    party: Option<Box<PartyInfo>>,
    /// When the socket read it, set by [`run_socket`]: the pump may only get to it
    /// seconds later, and that wait is not the network's.
    #[serde(skip)]
    received: Option<std::time::Instant>,
  },
  PlaybackCommand {
    action: PlaybackAction,
    from: Option<String>,
    #[serde(
      default,
      deserialize_with = "lenient_party",
      skip_serializing_if = "Option::is_none"
    )]
    party: Option<Box<PartyInfo>>,
  },
  SetControlMode {
    control_mode: String,
  },
  SetName {
    name: String,
  },
  Heartbeat,
  Error {
    message: String,
  },
  RoomClosed,
  /// From the socket task, never on the wire: the relay took the connection.
  #[serde(skip)]
  Connected,
  /// From the socket task, never on the wire: the relay could not be reached.
  #[serde(skip)]
  ConnectFailed {
    message: String,
  },
}

#[derive(Clone, Debug, PartialEq)]
pub enum PartyRole {
  Host,
  Guest,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub enum PartyStatus {
  #[default]
  Disconnected,
  Connecting,
  Hosting,
  Joined,
}

impl std::fmt::Display for PartyStatus {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      PartyStatus::Disconnected => write!(f, "Disconnected"),
      PartyStatus::Connecting => write!(f, "Connecting…"),
      PartyStatus::Hosting => write!(f, "Hosting"),
      PartyStatus::Joined => write!(f, "Joined"),
    }
  }
}

#[derive(Clone, Debug)]
pub struct PartySession {
  pub role: PartyRole,
  pub code: String,
  pub guests: Vec<String>,
  pub control_mode: ControlMode,
  pub host_name: String,
  /// When a guest last got a host state it follows; the host sends one every 2 s.
  pub host_state_at: Option<std::time::Instant>,
}

/// The way out to the relay: [`run_socket`] writes what it is given. Dropping it says goodbye.
pub struct PartyConnection {
  out: UnboundedSender<String>,
}

impl PartyConnection {
  pub fn send(&self, msg: &SyncMessage) -> Result<(), String> {
    let json = to_wire(msg)?;
    self.out.send(json).map_err(|e| e.to_string())
  }
}

/// How long the relay's socket may take for things.
#[derive(Clone, Copy, Debug)]
pub struct SocketLimits {
  /// Until the relay took the connection, and for one write.
  pub connect: Duration,
  /// A guest that heard nothing for this long has lost the connection. Why: a network that goes
  /// away without a goodbye (another Wi-Fi, a VPN, sleep) reports nothing to a socket that only
  /// reads, so the guest sat in a dead party for good. A host speaks every 2 s.
  pub silence: Duration,
}

impl Default for SocketLimits {
  fn default() -> Self {
    Self {
      connect: Duration::from_secs(10),
      silence: Duration::from_secs(15),
    }
  }
}

pub fn now_ms() -> u64 {
  SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .unwrap_or_default()
    .as_millis() as u64
}

/// Opens a socket to the relay in a task of its own and returns at once: the first message is
/// [`SyncMessage::Connected`] or [`SyncMessage::ConnectFailed`]. Dropping both ends stops it, also
/// while it connects. Why not awaited here: the callers run on the pump, where a relay that does
/// not answer held up every play, pause and even the Cancel.
pub fn open_party_socket(
  relay_url: &str,
  action: &str,
  params: &[(&str, &str)],
  limits: SocketLimits,
) -> (PartyConnection, UnboundedReceiver<SyncMessage>) {
  let (out, outgoing) = unbounded_channel();
  let (incoming, incoming_rx) = unbounded_channel();
  match url::Url::parse(relay_url) {
    Ok(mut url) => {
      url.query_pairs_mut().append_pair("action", action);
      for (k, v) in params {
        url.query_pairs_mut().append_pair(k, v);
      }
      info!("Connecting to party relay: action={action}");
      tokio::spawn(run_socket(
        url,
        action == "join",
        outgoing,
        incoming,
        limits,
      ));
    }
    Err(e) => {
      let _ = incoming.send(SyncMessage::ConnectFailed {
        message: format!("Invalid relay URL: {e}"),
      });
    }
  }
  (PartyConnection { out }, incoming_rx)
}

pub fn parse_sync_message(text: &str) -> Option<SyncMessage> {
  match serde_json::from_str::<SyncMessage>(text) {
    Ok(msg) => Some(msg),
    Err(e) => {
      warn!("Failed to parse sync message: {} — raw: {}", e, text);
      None
    }
  }
}

/// What the socket task says when the connection broke without the relay saying why: a guest
/// joins again with the same code ([`Network::rejoin_party`](super::Network)).
pub const CONNECTION_LOST: &str = "Connection lost";

/// Whether silence after `msg` means a lost connection. Only a host that speaks the `party`
/// object is known to talk every 2 s, also when it plays nothing: an older one may be quiet for
/// as long as it likes. After the relay's welcome nothing is expected until the host spoke, so a
/// host whose own machine is away costs its guests one try and not one after the other (the relay
/// counts them).
fn expects_more(msg: &SyncMessage, before: bool) -> bool {
  match msg {
    SyncMessage::JoinedRoom { .. } => false,
    SyncMessage::SyncState { party, .. } => party.as_ref().is_some_and(|party| party.v > 0),
    _ => before,
  }
}

async fn run_socket(
  url: url::Url,
  guest: bool,
  mut outgoing: UnboundedReceiver<String>,
  incoming: UnboundedSender<SyncMessage>,
  limits: SocketLimits,
) {
  let connected = tokio::select! {
    connected = tokio::time::timeout(limits.connect, connect_async(url.as_str())) => connected,
    // Left or cancelled meanwhile.
    () = incoming.closed() => return,
  };
  let socket = match connected {
    Ok(Ok((socket, _))) => socket,
    failed => {
      let message = match failed {
        Ok(Err(e)) => format!("WebSocket connection failed: {e}"),
        _ => "the relay did not answer".to_string(),
      };
      let _ = incoming.send(SyncMessage::ConnectFailed { message });
      return;
    }
  };
  let _ = incoming.send(SyncMessage::Connected);
  let (mut write, mut read) = socket.split();
  let mut heard = tokio::time::Instant::now();
  let mut expects = guest;
  let lost = loop {
    tokio::select! {
      json = outgoing.recv() => {
        let Some(json) = json else {
          let _ = tokio::time::timeout(Duration::from_secs(1), write.close()).await;
          return;
        };
        match tokio::time::timeout(limits.connect, write.send(Message::Text(json.into()))).await {
          Ok(Ok(())) => {}
          Ok(Err(e)) => break e.to_string(),
          Err(_) => break "the relay takes nothing".to_string(),
        }
      }
      frame = read.next() => {
        heard = tokio::time::Instant::now();
        match frame {
          Some(Ok(Message::Text(text))) => {
            if let Some(mut msg) = parse_sync_message(&text) {
              if let SyncMessage::SyncState { received, .. } = &mut msg {
                *received = Some(std::time::Instant::now());
              }
              expects = guest && expects_more(&msg, expects);
              // Nobody listens any more: `outgoing` ends too and says goodbye.
              let _ = incoming.send(msg);
            }
          }
          Some(Ok(Message::Close(_))) => {
            let _ = incoming.send(SyncMessage::RoomClosed);
            return;
          }
          Some(Ok(_)) => {}
          Some(Err(e)) => break e.to_string(),
          // The socket ended without a close frame: the connection broke.
          None => break "the connection ended".to_string(),
        }
      }
      () = tokio::time::sleep_until(heard + limits.silence), if expects => {
        break "nothing heard any more".to_string();
      }
    }
  };
  warn!("the party's connection is lost: {lost}");
  let _ = incoming.send(SyncMessage::Error {
    message: format!("{CONNECTION_LOST}: {lost}"),
  });
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn joined_room_carries_the_room_control_mode() {
    let msg = parse_sync_message(
      r#"{"type":"joined_room","host_name":"H","control_mode":"shared_control"}"#,
    );
    assert!(matches!(
      msg,
      Some(SyncMessage::JoinedRoom { control_mode: Some(mode), .. }) if mode == "shared_control"
    ));
  }

  #[test]
  fn a_state_from_an_older_host_parses_without_the_party_object() {
    let msg = parse_sync_message(
      r#"{"type":"sync_state","track_uri":"spotify:track:x","position_ms":5,"is_playing":true,"timestamp":9}"#,
    );
    assert!(matches!(
      msg,
      Some(SyncMessage::SyncState {
        party: None,
        position_ms: 5,
        ..
      })
    ));
  }

  #[test]
  fn a_broken_party_object_does_not_lose_the_message() {
    for party in [r#""x""#, "null", r#"{"v":"one"}"#, r#"{"dur":-3}"#] {
      let msg = parse_sync_message(&format!(
        r#"{{"type":"sync_state","track_uri":"u","position_ms":0,"is_playing":true,"timestamp":0,"party":{party}}}"#,
      ));
      assert!(
        matches!(msg, Some(SyncMessage::SyncState { party: None, .. })),
        "{party}"
      );
    }
    // Fields this version does not know are skipped, the known ones are kept.
    let msg = parse_sync_message(
      r#"{"type":"playback_command","action":"pause","from":"A","party":{"v":7,"later":{"x":1}}}"#,
    );
    assert!(matches!(
      msg,
      Some(SyncMessage::PlaybackCommand { party: Some(party), .. }) if party.v == 7
    ));
  }

  #[test]
  fn a_long_list_is_cut_to_what_the_relay_lets_through_and_keeps_the_picked_song() {
    let local = |n: usize| format!("spotify:local:Band:{}:Song {n}:1", "x".repeat(60));
    let list: Vec<String> = (0..100).map(local).collect();
    for at in [0, 50, 99] {
      let json = to_wire(&SyncMessage::PlaybackCommand {
        action: PlaybackAction::PlayTrack { uri: local(at) },
        from: None,
        party: Some(Box::new(PartyInfo {
          v: 1,
          list: list.clone(),
          at: Some(at),
          ..PartyInfo::default()
        })),
      })
      .unwrap();
      assert!(json.encode_utf16().count() <= MAX_MESSAGE);
      let Some(SyncMessage::PlaybackCommand {
        party: Some(party), ..
      }) = parse_sync_message(&json)
      else {
        panic!("{json}");
      };
      assert_eq!(party.list[party.at.unwrap()], local(at));
      assert!(party.list.len() > 20);
    }
  }

  #[test]
  fn joined_room_from_an_older_relay_still_parses() {
    let msg = parse_sync_message(r#"{"type":"joined_room","host_name":"H"}"#);
    assert!(matches!(
      msg,
      Some(SyncMessage::JoinedRoom {
        control_mode: None,
        ..
      })
    ));
  }

  fn state(party: PartyInfo) -> SyncMessage {
    SyncMessage::SyncState {
      track_uri: "spotify:track:0000000000000000000001".into(),
      position_ms: 0,
      is_playing: true,
      timestamp: 1,
      party: Some(Box::new(party)),
      received: None,
    }
  }

  fn long_pic(n: usize) -> String {
    format!(
      "https://platform-lookaside.fbsbx.com/platform/profilepic/?asid={n}&{}",
      "x".repeat(200)
    )
  }

  #[test]
  fn names_and_pictures_survive_the_wire_and_an_older_reader_still_gets_the_names() {
    let json = to_wire(&state(PartyInfo {
      v: 2,
      who: Some("Nia".into()),
      pic: Some("https://i.scdn.co/image/h".into()),
      members: Some(vec!["Ana".into(), "Ben".into()]),
      pics: Some(vec!["https://i.scdn.co/image/a".into(), String::new()]),
      ..PartyInfo::default()
    }))
    .unwrap();
    let Some(SyncMessage::SyncState {
      party: Some(party), ..
    }) = parse_sync_message(&json)
    else {
      panic!("{json}");
    };
    assert_eq!(party.who.as_deref(), Some("Nia"));
    assert_eq!(party.pic.as_deref(), Some("https://i.scdn.co/image/h"));
    assert_eq!(party.members, Some(vec!["Ana".into(), "Ben".into()]));
    assert_eq!(party.pics.as_ref().map(Vec::len), Some(2));
    // What a reader of the old shape sees: the same names as a plain list of strings.
    let old: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(old["party"]["members"], serde_json::json!(["Ana", "Ben"]));
  }

  #[test]
  fn a_state_without_the_new_fields_has_none_and_sends_none() {
    let json = to_wire(&state(PartyInfo {
      v: 1,
      members: Some(vec!["Ana".into()]),
      ..PartyInfo::default()
    }))
    .unwrap();
    assert!(!json.contains("pic") && !json.contains("who"));
    let old = r#"{"type":"sync_state","track_uri":"u","position_ms":0,"is_playing":true,"timestamp":0,"party":{"v":1,"members":["Ana"]}}"#;
    let Some(SyncMessage::SyncState {
      party: Some(party), ..
    }) = parse_sync_message(old)
    else {
      panic!();
    };
    assert_eq!((party.pic, party.pics, party.who), (None, None, None));
    assert_eq!(party.members, Some(vec!["Ana".into()]));
  }

  #[test]
  fn a_hello_is_a_command_with_a_picture_and_no_other_meaning() {
    let json = to_wire(&SyncMessage::PlaybackCommand {
      action: PlaybackAction::Hello,
      from: None,
      party: Some(Box::new(PartyInfo {
        v: 2,
        pic: Some("https://i.scdn.co/image/g".into()),
        ..PartyInfo::default()
      })),
    })
    .unwrap();
    assert!(json.contains(r#""action":"hello""#));
    let Some(SyncMessage::PlaybackCommand {
      action,
      party: Some(party),
      ..
    }) = parse_sync_message(&json)
    else {
      panic!("{json}");
    };
    assert_eq!(action, PlaybackAction::Hello);
    assert_eq!(party.pic.as_deref(), Some("https://i.scdn.co/image/g"));
  }

  #[test]
  fn eight_long_pictures_do_not_push_a_state_over_the_relays_limit_and_names_win() {
    let members: Vec<String> = (0..8)
      .map(|n| format!("Member {n} {}", "n".repeat(60)))
      .collect();
    let next: Vec<String> = (0..20).map(|n| format!("{n:0>22}")).collect();
    let info = PartyInfo {
      v: 2,
      who: Some("Nia".into()),
      pic: Some(long_pic(99)),
      members: Some(members.clone()),
      pics: Some((0..8).map(long_pic).collect()),
      next: Some(next.clone()),
      ..PartyInfo::default()
    };
    // Both together would be far over the limit.
    assert!(
      serde_json::to_string(&state(info.clone()))
        .unwrap()
        .encode_utf16()
        .count()
        > MAX_MESSAGE
    );
    let json = to_wire(&state(info)).unwrap();
    assert!(json.encode_utf16().count() <= MAX_MESSAGE);
    let Some(SyncMessage::SyncState {
      party: Some(party), ..
    }) = parse_sync_message(&json)
    else {
      panic!("{json}");
    };
    // The names and the whole next list stay; pictures went first.
    assert_eq!(party.members, Some(members));
    assert_eq!(party.next, Some(next));
    let kept = party
      .pics
      .map_or(0, |pics| pics.iter().filter(|p| !p.is_empty()).count());
    assert!(kept < 8);
    assert!(kept > 0 || party.pic.is_none());
  }
}
