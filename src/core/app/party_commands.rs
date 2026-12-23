//! What a guest asks the host for besides a pick, and how the host answers: skips, the queue,
//! shuffle and repeat. Everything from a guest is a request; the host's player decides, so the
//! room cannot disagree. See `superdoc/features/pages/party-sync.md`.

use super::*;
use crate::core::action::{Action, RepeatSetting};
use crate::core::party_plan::{self, Limiter, Skip};
use crate::infra::network::sync::PartyPick;

/// A request of a guest that is not a pick.
pub(crate) enum GuestAsk {
  /// Songs for the host's queue, at its front or its end.
  Queue { uris: Vec<String>, front: bool },
  /// Shuffle on or off; `None` flips the host's.
  Shuffle(Option<bool>),
  /// A repeat mode; `None` goes on to the next one from the host's.
  Repeat(Option<RepeatSetting>),
}

/// What the host keeps about guests' requests.
#[derive(Default)]
pub(super) struct CommandState {
  limiter: Limiter,
  skip: Skip,
  /// Guest: the shuffle it asked the host for, until the host's state says the same.
  pub(super) asked_shuffle: Option<(bool, Instant)>,
}

/// The host answered a shuffle request by then, one way or the other.
const SHUFFLE_ASKED: Duration = Duration::from_secs(5);

impl App {
  /// Whether the room shuffles, for a guest's pick: what this guest asked for a moment ago, else
  /// what the host said last. Why: the window's Shuffle button asks for shuffle and starts the
  /// list in one go, before the host could answer, so the list went out as its first 100 songs.
  pub(crate) fn party_room_shuffles(&self) -> bool {
    let asked = self
      .party_seek
      .commands
      .asked_shuffle
      .filter(|(_, at)| at.elapsed() < SHUFFLE_ASKED);
    match (asked, self.party_host_list()) {
      (Some((on, _)), Some(_)) => on,
      (_, host) => host.is_some_and(|host| host.shuffle),
    }
  }

  /// A guest that follows its host (Everyone controls or not).
  pub(crate) fn party_guest_follows(&self) -> bool {
    self
      .party_session()
      .is_some_and(|session| session.role == PartyRole::Guest)
      && self.party_follows_host()
  }

  /// A guest's queue edit, shuffle or repeat in a party: `true` when it was taken over (sent to
  /// the host in Everyone controls, refused with a status in Host controls or by an older host),
  /// `false` outside a party, where it acts here as always.
  pub(crate) fn party_guest_ask(&mut self, ask: GuestAsk) -> bool {
    if !self.party_guest_follows() {
      return false;
    }
    if !self.party_relays() {
      return self.refuse_host_controls_guest();
    }
    if self.party_seek.host_v == 0 {
      self.set_status_message("The host's app is too old for this".to_string(), 4);
      return true;
    }
    let host = self.party_host_list().cloned().unwrap_or_default();
    let action = match ask {
      GuestAsk::Queue { uris, front } => {
        let tracks = party_plan::queue_add(
          uris
            .iter()
            .filter_map(|uri| party_plan::wire_uri(&self.party_entry_of(uri)?)),
        );
        if tracks.is_empty() {
          self.set_status_message("The party cannot play that".to_string(), 4);
          return true;
        }
        let count = tracks.len();
        self.set_status_message(
          if count < uris.len() {
            format!("{count} of {} songs sent to the host's queue", uris.len())
          } else if count == 1 {
            "Sent to the host's queue".to_string()
          } else {
            format!("{count} songs sent to the host's queue")
          },
          3,
        );
        PlaybackAction::QueueTracks { tracks, front }
      }
      GuestAsk::Shuffle(on) => {
        let on = on.unwrap_or(!host.shuffle);
        self.party_seek.commands.asked_shuffle = Some((on, Instant::now()));
        PlaybackAction::SetShuffle { on }
      }
      GuestAsk::Repeat(mode) => {
        let mode = mode.unwrap_or(match host.repeat {
          Some(RepeatSetting::Context) => RepeatSetting::Track,
          Some(RepeatSetting::Track) => RepeatSetting::Off,
          _ => RepeatSetting::Context,
        });
        PlaybackAction::SetRepeat {
          mode: match mode {
            RepeatSetting::Off => "off",
            RepeatSetting::Track => "track",
            RepeatSetting::Context => "context",
          }
          .to_string(),
        }
      }
    };
    self.dispatch(IoEvent::PartyPlaybackCommand(action));
    true
  }

  /// A guest's tool that only works on its own list (Smart DJ, Then: a context): refused while it
  /// follows the host. Returns whether it was refused.
  pub(crate) fn party_guest_refuses(&mut self, what: &str) -> bool {
    if !self.party_guest_follows() {
      return false;
    }
    self.set_status_message(format!("{what} waits until you leave the party"), 4);
    true
  }

  /// "Play now" on a row of the host's list at a guest: the host jumps there.
  pub(crate) fn party_guest_jump(&mut self, uri: &str) -> bool {
    self.party_guest_follows()
      && self.party_guest_pick(PartyPick {
        uri: Some(uri.to_string()),
        ..PartyPick::default()
      })
  }

  /// The song the guest's screen shows as the host's: what a skip is meant for. By the name the
  /// host shares it under. Why: a song file has another path at everyone, and a guest without it
  /// is still on the song before, so its Next was taken for a late one, or for one more.
  pub(crate) fn party_seen(&self) -> Option<String> {
    let heard = self.party_seek.list.heard.as_deref();
    party_plan::wire_uri(heard.or(self.party_seek.on_song())?)
  }

  // ---- the host ----

  /// Whether a guest's request may run: at most a few per member in a few seconds, seeks
  /// counted apart (a drag sends many). Why: a member's client that repeats a request without
  /// end must not keep the host's player busy.
  pub(crate) fn party_host_admits(&mut self, from: Option<&str>, seek: bool) -> bool {
    let admitted =
      self
        .party_seek
        .commands
        .limiter
        .admit(from.unwrap_or_default(), seek, Instant::now());
    if !admitted {
      log::info!("[party] host drops a request of {from:?}: too many");
    }
    admitted
  }

  /// A guest's skip that reached the host: whether it counts. Why: two members pressing Next for
  /// the same song must skip one song, not two; the guest says which song it saw.
  pub(crate) fn party_host_skip_counts(&mut self, from: Option<&str>, seen: Option<&str>) -> bool {
    let now = self.party_now().uri.and_then(|uri| {
      if uri.starts_with("file:") {
        self.party_playing_entry(&uri)
      } else {
        Some(uri)
      }
    });
    let seen = seen.and_then(party_plan::read_uri);
    let counts = self.party_seek.commands.skip.counts(
      from.unwrap_or_default(),
      seen.as_deref(),
      now.as_deref(),
      Instant::now(),
    );
    if !counts {
      log::info!("[party] host drops a skip of {from:?} for {seen:?}: the song already changed");
    }
    counts
  }

  /// The host's song changed (from the tick): a skip for the old one is late from now on.
  pub(super) fn party_host_song_is(&mut self, uri: Option<&str>) {
    self.party_seek.commands.skip.song_is(uri, Instant::now());
  }

  /// A guest's songs for the host's queue. They show by name once they are read.
  pub(crate) fn party_host_queue(&mut self, tracks_in: &[String], front: bool) {
    let room = party_plan::GUEST_QUEUE_MAX.saturating_sub(self.native_queue.len());
    // A song file is queued as the host's own copy, named by its tags; one it lacks is left
    // out, and said.
    let mut tracks = Vec::new();
    for uri in party_plan::read_list(tracks_in, party_plan::LIST_MAX) {
      if party_plan::is_spotify(&uri) {
        tracks.push(
          self
            .recent_played_track(&uri)
            .or_else(|| self.loaded_track(&uri))
            .unwrap_or_else(|| super::party_list::unnamed_track(&uri)),
        );
      } else if let Some(file) = self.party_file_of(&uri) {
        let mut track = super::party_list::unnamed_track(&uri);
        track.uri = Some(file);
        tracks.push(track);
      } else {
        self.party_host_lacks(&uri);
      }
    }
    let left_out = tracks.len().saturating_sub(room);
    tracks.truncate(room);
    if left_out > 0 {
      self.party_host_says(format!(
        "The host's queue is full: {left_out} songs were left out"
      ));
    }
    if tracks.is_empty() {
      return;
    }
    let unnamed: Vec<String> = tracks
      .iter()
      .filter(|track| track.id.is_none())
      .filter_map(|track| {
        Some(
          track
            .uri
            .as_deref()?
            .strip_prefix("spotify:track:")?
            .to_string(),
        )
      })
      .collect();
    log::info!("[party] host queues {} songs of a guest", tracks.len());
    let (asked, title) = (tracks.len(), clean_text(&tracks[0].name));
    let queued = if front {
      self.queue_next_many(tracks)
    } else {
      tracks
        .into_iter()
        .filter(|track| self.add_track_to_native_queue(track.clone()))
        .count()
    };
    // The guest read "Sent to the host's queue": it is told when the host's player takes it not.
    match asked - queued {
      0 => {}
      1 if asked == 1 => {
        self.party_host_says(format!("The host's player cannot queue '{title}'"));
      }
      refused => self.party_host_says(format!(
        "The host's player cannot queue {refused} of a guest's songs"
      )),
    }
    if !unnamed.is_empty() {
      self.dispatch_without_spinner(IoEvent::GetPartyTracks(unnamed));
    }
  }

  /// Plays `uri` from where the host's upcoming list holds it: its own queue, Spotify's queue
  /// or a sorted list. `false` when it is not in it.
  pub(super) fn party_jump_to(&mut self, uri: &str) -> bool {
    if let Some(at) = self
      .native_queue
      .iter()
      .position(|track| track.uri.as_deref() == Some(uri))
    {
      log::info!("[party] host jumps to its queue's song {at}");
      self.play_queue_item(uri, at);
      return true;
    }
    if let Some(row) = self
      .sorted_upcoming(party_plan::NEXT_MAX)
      .and_then(|next| {
        next
          .into_iter()
          .find(|(_, t)| t.uri.as_deref() == Some(uri))
      })
      .map(|(row, _)| row)
    {
      return self.sorted_play_entry(row, uri);
    }
    let at = self.queue.as_ref().and_then(|state| {
      state.queue.iter().position(|item| match item {
        PlayableInfo::Track(track) => track.uri.as_deref() == Some(uri),
        PlayableInfo::Episode(episode) => episode.uri.as_deref() == Some(uri),
      })
    });
    match at {
      Some(at) => self.play_spotify_queue_entry(uri.to_string(), at),
      None => false,
    }
  }

  /// A guest's shuffle or repeat that reached the host.
  pub(crate) fn party_host_mode(&mut self, action: &PlaybackAction) {
    match action {
      PlaybackAction::SetShuffle { on } => {
        self.apply(Action::SetShuffle(*on));
      }
      PlaybackAction::SetRepeat { mode } => {
        let setting = match mode.as_str() {
          "track" => RepeatSetting::Track,
          "context" => RepeatSetting::Context,
          _ => RepeatSetting::Off,
        };
        self.apply(Action::SetRepeat(setting));
      }
      _ => {}
    }
  }
}
