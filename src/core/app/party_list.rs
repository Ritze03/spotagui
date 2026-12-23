//! The list a party shares. Why it exists, in the user's words: "that member should provide the
//! next from ... synced properly in between all of the individual users". The host is the hub: a
//! guest's pick brings its whole list to the host, the host's player plays it, and the host says
//! with every state what plays next, from which list and who started it. Everyone shows exactly
//! that, so the host's Queue tab and the guests' cannot disagree.

use super::*;
use crate::core::action::RepeatSetting;
use crate::core::party_plan::{self, Loaded};
use crate::infra::network::sync::{PartyInfo, PartyPick, SyncMessage};
use rspotify::model::enums::RepeatState;
use std::collections::HashMap;

/// A change of what the host shares goes out at once, but not more often than this.
const SHARE_PACE: Duration = Duration::from_millis(250);
/// A guest this close to the end of its song rolls into the host's next one by itself (ms).
const ROLL_LEFT_MS: u64 = 4000;
/// ... and is started there after this long when it did not.
const ROLL_PATIENCE: Duration = Duration::from_secs(5);
/// Names that could not be read are asked for again after this long.
#[cfg(not(test))]
const NAMES_RETRY: Duration = Duration::from_secs(10);
#[cfg(test)]
const NAMES_RETRY: Duration = Duration::from_millis(30);

/// The host's list as a guest shows and plays it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct HostList {
  /// `None` while the host does not know it.
  pub next: Option<Vec<String>>,
  /// The host's song `next` comes after. Why: right after a song change the host's first state
  /// may not know the new list yet, and the old one would load the new song twice.
  pub song: Option<String>,
  pub queued: usize,
  pub from: Option<String>,
  pub by: Option<String>,
  pub shuffle: bool,
  pub repeat: Option<RepeatSetting>,
}

/// Who started the list that plays at the host, when a guest did.
struct Provider {
  name: Option<String>,
  by: Option<String>,
  songs: HashSet<String>,
  context: Option<String>,
}

/// The list side of [`super::party::PartyFollowState`].
#[derive(Default)]
pub(super) struct ListState {
  /// Guest: what the host shared last.
  host: Option<HostList>,
  /// Guest: what its player was given.
  loaded: Loaded,
  repeats_one: bool,
  rolling_since: Option<Instant>,
  /// Guest: the songs of the host's list by uri, and the ones already asked for.
  tracks: HashMap<String, TrackInfo>,
  asked: HashSet<String>,
  names_again_at: Option<Instant>,
  /// Guest: the host's song it is on, or silent for, by the uri the host shares.
  pub(super) heard: Option<String>,
  /// Host: the guest whose list plays.
  provider: Option<Provider>,
  /// Host: a song of a guest it skipped, and when.
  pub(super) note: Option<(String, Instant)>,
  /// Host: what went out last.
  sent: Option<(String, bool, PartyInfo)>,
  looked_at: Option<Instant>,
}

impl App {
  // ---- the host ----

  /// What plays here after the song `now`: the own queue, then the list's continuation, as uris
  /// other members can use, and how many of them were queued by hand. `None` while the fetched
  /// queue still belongs to another song.
  fn party_upcoming(&self, now: &str) -> Option<(Vec<String>, usize)> {
    // A song file plays with no mixed playlist around it: Spotify's queue belongs to the paused
    // player, and what follows the file is the own queue. Why: the host's own adds and a guest's
    // queued songs showed nowhere while a file played (the queue state names the paused song).
    if self.active_decoded_source() && self.mixed_context().is_none() {
      let mut next: Vec<String> = self
        .native_queue
        .iter()
        .filter_map(|track| self.party_entry_of_track(track))
        .filter_map(|uri| party_plan::wire_uri(&uri))
        .collect();
      next.truncate(party_plan::NEXT_MAX);
      let queued = next.len();
      return Some((next, queued));
    }
    let state = self.queue.as_ref()?;
    let uri_of = |item: &PlayableInfo| match item {
      PlayableInfo::Track(track) => track.uri.clone().unwrap_or_default(),
      PlayableInfo::Episode(episode) => episode.uri.clone().unwrap_or_default(),
    };
    if state
      .currently_playing
      .as_ref()
      .is_some_and(|item| uri_of(item) != now)
    {
      return None;
    }
    let listed: Vec<String> = state.queue.iter().map(uri_of).collect();
    let (by_hand, rest) = listed.split_at(self.queue_manual_count().min(listed.len()));
    // What spotagui handed over is also in Spotify's queue: it counts once.
    let mirrored = crate::core::queue_plan::mirrored_manual(&self.handed_queue_uris(), by_hand);
    let mut next: Vec<String> = self
      .native_queue
      .iter()
      .filter_map(|track| self.party_entry_of_track(track))
      .collect();
    next.extend(
      by_hand
        .iter()
        .zip(mirrored)
        .filter(|(_, mirrored)| !mirrored)
        .map(|(uri, _)| uri.clone()),
    );
    let mut next: Vec<String> = next
      .iter()
      .filter_map(|uri| party_plan::wire_uri(uri))
      .collect();
    let queued = next.len().min(party_plan::NEXT_MAX);
    // The continuation as the Queue tab shows it: a mixed playlist's with its song files, a
    // sorted list's own order, else the player's list.
    if let Some(mixed) = self.mixed_upcoming(rest) {
      next.extend(mixed.iter().filter_map(|item| match item {
        MixedNext::Spotify(at) => party_plan::wire_uri(rest.get(*at)?),
        MixedNext::Local { uri, .. } => party_plan::wire_uri(uri),
        MixedNext::Named { track, .. } => party_plan::wire_uri(track.uri.as_deref()?),
      }));
    } else if let Some(sorted) = self.sorted_upcoming(party_plan::NEXT_MAX) {
      next.extend(
        sorted
          .iter()
          .filter_map(|(_, track)| party_plan::wire_uri(track.uri.as_deref()?)),
      );
    } else {
      next.extend(rest.iter().filter_map(|uri| party_plan::wire_uri(uri)));
    }
    next.truncate(party_plan::NEXT_MAX);
    Some((next, queued))
  }

  /// Adds what the host shares about its list to a state.
  pub(super) fn party_share(&self, info: &mut PartyInfo, now: &str) {
    let snapshot = crate::infra::media_metadata::current_playback_snapshot(self);
    if let Some((next, queued)) = self.party_upcoming(now) {
      info.next = Some(next);
      info.queued = queued;
    }
    let provider = self.party_seek.list.provider.as_ref();
    info.by = provider.and_then(|provider| provider.by.clone());
    info.from = provider
      .and_then(|provider| provider.name.clone())
      .or_else(|| {
        let name = self.mixed_context().map_or_else(
          || self.playback_context_name(snapshot.as_ref()),
          |uri| self.party_context_name(uri),
        )?;
        Some(clean_text(&name))
      })
      .filter(|name| !name.is_empty());
    info.note = self.party_note();
    info.members = self.party_session().map(|session| {
      session
        .guests
        .iter()
        .take(8)
        .map(|name| clean_text(name))
        .collect()
    });
    self.party_share_profile(info);
    info.shuffle = snapshot.as_ref().map(|snapshot| snapshot.shuffle);
    info.repeat = snapshot.as_ref().map(|snapshot| {
      match snapshot.repeat {
        Some(RepeatState::Track) => "track",
        Some(RepeatState::Context) => "context",
        _ => "off",
      }
      .to_string()
    });
  }

  /// Whether what the host shares changed since it was sent (the song, play and pause, the list,
  /// its modes), so it goes out now and not with the next 2 s state.
  pub(crate) fn party_share_due(&mut self) -> bool {
    let list = &mut self.party_seek.list;
    if list.looked_at.is_some_and(|at| at.elapsed() < SHARE_PACE) {
      return false;
    }
    list.looked_at = Some(Instant::now());
    let state = self.party_host_state();
    if let SyncMessage::SyncState { track_uri, .. } = &state {
      self.party_host_song_is(Some(track_uri));
    }
    let now = shared_part(&state);
    now.is_some() && now != self.party_seek.list.sent
  }

  pub(crate) fn party_note_shared(&mut self, state: &SyncMessage) {
    self.party_seek.list.sent = shared_part(state);
  }

  /// A guest's pick plays here from now on: its list is the one everyone is on.
  pub(super) fn party_set_provider(
    &mut self,
    name: Option<String>,
    by: Option<String>,
    songs: &[String],
    context: Option<String>,
  ) {
    self.party_seek.list.provider = Some(Provider {
      name: name.map(|n| clean_text(&n)).filter(|n| !n.is_empty()),
      by: by.map(|by| clean_text(&by)).filter(|by| !by.is_empty()),
      songs: songs.iter().cloned().collect(),
      context,
    });
    self.display_revisions.bump(DisplayDomain::Queue);
  }

  /// Another list starts at the host: it is no longer the guest's. A start that stays inside the
  /// guest's list (a queue correction, its next song) keeps it.
  pub(super) fn party_note_start(&mut self, event: &IoEvent) {
    let Some(provider) = &self.party_seek.list.provider else {
      return;
    };
    let kept = match event {
      IoEvent::StartPlayback(None, None, _) => true,
      IoEvent::StartPlayback(Some(context), ..) => provider.context.as_ref() == Some(context),
      IoEvent::StartPlayback(None, Some(uris), _) => {
        // The first one may be a song of the own queue.
        uris.iter().skip(1).all(|uri| provider.songs.contains(uri))
          && (uris.len() > 1 || uris.iter().all(|uri| provider.songs.contains(uri)))
      }
      _ => true,
    };
    if !kept {
      self.party_seek.list.provider = None;
      self.display_revisions.bump(DisplayDomain::Queue);
    }
  }

  /// The host starts a list of its own.
  ///
  /// Why not left to [`Self::party_note_start`]: a list kept in order starts with one song, and
  /// that one is easily in the guest's list too, which then named the host's list for good.
  pub(super) fn party_forget_provider(&mut self) {
    if self.party_seek.list.provider.take().is_some() {
      self.display_revisions.bump(DisplayDomain::Queue);
    }
  }

  #[cfg(test)]
  pub(crate) fn party_forget_pick_for_test(&mut self) {
    self.party_seek.picked = None;
  }

  #[cfg(test)]
  pub(crate) fn set_spotify_context_name_for_test(&mut self, uri: &str, name: &str) {
    self.spotify_context_name = Some((uri.to_string(), name.to_string()));
  }

  // ---- a guest ----

  /// The host shared its list. Returns the songs whose names are not known here: tracks by id,
  /// episodes by uri.
  pub(crate) fn party_take_list(&mut self, info: &PartyInfo, song: &str) -> Vec<String> {
    if info.v == 0 {
      return Vec::new();
    }
    let next = info
      .next
      .as_ref()
      .map(|next| party_plan::read_list(next, party_plan::NEXT_MAX));
    let text = |text: &Option<String>| {
      text
        .as_deref()
        .map(clean_text)
        .filter(|text| !text.is_empty())
    };
    let host = HostList {
      queued: info.queued.min(next.as_ref().map_or(0, Vec::len)),
      from: text(&info.from),
      by: text(&info.by),
      shuffle: info.shuffle.unwrap_or(false),
      repeat: match info.repeat.as_deref() {
        Some("track") => Some(RepeatSetting::Track),
        Some("context") => Some(RepeatSetting::Context),
        _ => Some(RepeatSetting::Off),
      },
      // The same song: what was shown stays until the host knows its list again. Another song:
      // the old list is not this one's.
      next: next.or_else(|| {
        let shown = self.party_seek.list.host.as_ref()?;
        (shown.song.as_deref() == Some(song))
          .then(|| shown.next.clone())
          .flatten()
      }),
      song: Some(song.to_string()),
    };
    let asked = &mut self.party_seek.commands.asked_shuffle;
    if asked.is_some_and(|(on, _)| on == host.shuffle) {
      *asked = None;
    }
    let waits = self
      .party_seek
      .list
      .names_again_at
      .is_some_and(|at| at > Instant::now());
    let mut missing = Vec::new();
    for uri in host.next.iter().flatten() {
      if self.party_seek.list.tracks.contains_key(uri) {
        continue;
      }
      let known = self
        .recent_played_track(uri)
        .or_else(|| self.loaded_track(uri));
      let list = &mut self.party_seek.list;
      if let Some(track) = known {
        list.tracks.insert(uri.clone(), track);
      } else if !waits && party_plan::is_spotify(uri) && list.asked.insert(uri.clone()) {
        let id = uri.strip_prefix("spotify:track:").unwrap_or(uri);
        missing.push(id.to_string());
      }
    }
    if self.party_seek.list.host.as_ref() == Some(&host) {
      return missing;
    }
    self.party_seek.list.host = Some(host);
    self.display_revisions.bump(DisplayDomain::Queue);
    self.display_revisions.bump(DisplayDomain::Playback);
    missing
  }

  /// The names of `uris` could not be read: a guest asks again in a while.
  pub(crate) fn party_names_failed(&mut self, uris: impl IntoIterator<Item = String>) {
    let list = &mut self.party_seek.list;
    for uri in uris {
      list.asked.remove(&uri);
    }
    list.names_again_at = Some(Instant::now() + NAMES_RETRY);
  }

  /// The names of the host's songs arrived.
  pub(crate) fn party_learn_tracks(&mut self, tracks: Vec<TrackInfo>) {
    if matches!(&self.party_session, Some(s) if s.role == PartyRole::Host) {
      // A guest's songs in the host's queue and in the list it picked get their names.
      self.sorted_learn_tracks(&tracks);
      for track in tracks {
        for queued in self.native_queue.iter_mut() {
          if queued.uri == track.uri && queued.id.is_none() {
            *queued = track.clone();
          }
        }
      }
      return;
    }
    if self.party_session.is_none() {
      // Smart DJ's order, started by uri alone.
      self.sorted_learn_tracks(&tracks);
      return;
    }
    let list = &mut self.party_seek.list;
    for track in tracks {
      if let Some(uri) = track.uri.clone() {
        list.tracks.insert(uri, track);
      }
    }
    self.display_revisions.bump(DisplayDomain::Queue);
  }

  /// The host's list while this guest follows it: what the Queue tab and the shuffle and repeat
  /// buttons show instead of this player's own.
  pub(crate) fn party_host_list(&self) -> Option<&HostList> {
    let host = self.party_seek.list.host.as_ref()?;
    self.party_follows_host().then_some(host)
  }

  /// The rows of the host's list. A song not named yet says so; a song file is named by its tags.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub(crate) fn party_host_rows(&self) -> Vec<TrackInfo> {
    let Some(next) = self.party_host_list().and_then(|host| host.next.as_ref()) else {
      return Vec::new();
    };
    next
      .iter()
      .map(|uri| match self.party_seek.list.tracks.get(uri) {
        Some(track) => track.clone(),
        None => unnamed_track(uri),
      })
      .collect()
  }

  /// The heading over the list's continuation in a party ("Next from Road trip, by Ana"); `None`
  /// outside one, and at a host whose own list plays.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub(crate) fn party_list_label(&self) -> Option<String> {
    let (from, by) = match self.party_session()?.role {
      PartyRole::Guest => {
        let host = self.party_host_list()?;
        let by = host.by.clone().unwrap_or_else(|| "the host".to_string());
        (host.from.clone(), by)
      }
      PartyRole::Host => {
        let provider = self.party_seek.list.provider.as_ref()?;
        (provider.name.clone(), provider.by.clone()?)
      }
    };
    Some(match from {
      Some(from) => format!("Next from {from}, by {by}"),
      None => format!("Next up, by {by}"),
    })
  }

  /// What a guest's player is given with the host's song `uri`: the song and the host's next ones,
  /// up to the first that Spotify's player cannot play. From there the host's states lead.
  /// Soloist gets the song alone, and the host's next one through its queue
  /// ([`Self::party_keep_next`]). Why: it plays only the first song of a list with no context, so
  /// the others counted as loaded and were never handed over, and every song ended in Spotify's
  /// autoplay or in silence.
  pub(crate) fn party_list_to_load(&mut self, uri: &str) -> Vec<String> {
    let mut list = vec![uri.to_string()];
    let host = self.party_seek.list.host.as_ref();
    // A song file plays alone: the host's next state brings the song after it.
    // Only the list that belongs to this song: without one, the song alone.
    if let Some(next) = host
      .filter(|_| !self.party_player_takes_one_song())
      .filter(|host| host.song.as_deref() == Some(uri))
      .and_then(|host| host.next.as_ref())
      .filter(|_| party_plan::is_spotify(uri))
    {
      list.extend(
        next
          .iter()
          .take_while(|uri| party_plan::is_spotify(uri))
          .cloned(),
      );
    }
    let state = &mut self.party_seek.list;
    state.loaded = Loaded::start(list.clone());
    // The start turns repeat off; `party_keep_next` turns it on again when the host has it on.
    state.repeats_one = false;
    state.rolling_since = None;
    // The host's song is on its way here, not on yet.
    state.heard = None;
    list
  }

  #[cfg(test)]
  pub(crate) fn party_play_on_soloist_for_test(&mut self, on: bool) {
    self.party_soloist_for_test = on;
  }

  /// This member's player is Soloist, whatever plays before it.
  fn party_player_takes_one_song(&self) -> bool {
    #[cfg(test)]
    if self.party_soloist_for_test {
      return true;
    }
    #[cfg(feature = "soloist")]
    {
      self.soloist_engine_selected() && !self.another_device_is_active()
    }
    #[cfg(not(feature = "soloist"))]
    {
      false
    }
  }

  /// Whether the host repeats its song.
  pub(super) fn party_host_repeats_one(&self) -> bool {
    let host = self.party_seek.list.host.as_ref();
    host.is_some_and(|host| host.repeat == Some(RepeatSetting::Track))
  }

  /// Whether this guest is about to roll into the host's song by itself: the host got there
  /// first, the guest's player has it next, and its own song has seconds left. Why: starting it
  /// would cut the end of the song and lose the gapless change the player makes anyway.
  pub(crate) fn party_rolls_on(&mut self, host: &PartyNow, guest: &PartyNow) -> bool {
    let last = self.party_seek.on_song().map(str::to_owned);
    let left = guest
      .duration_ms
      .map(|duration| duration.saturating_sub(guest.position_ms));
    let list = &mut self.party_seek.list;
    let due = host.is_playing
      && guest.is_playing
      && last.is_some()
      && last != host.uri
      && guest.uri != host.uri
      && host.uri.as_deref() == list.loaded.next()
      && left.is_some_and(|left| left <= ROLL_LEFT_MS);
    if !due {
      list.rolling_since = None;
      return false;
    }
    list
      .rolling_since
      .get_or_insert_with(Instant::now)
      .elapsed()
      < ROLL_PATIENCE
  }

  /// This guest plays the host's song: makes its player's next song and its repeat the host's,
  /// without touching the song that plays ([`Loaded`]).
  pub(crate) fn party_keep_next(&mut self, host_uri: &str) {
    let Some(host) = self.party_seek.list.host.as_ref() else {
      return;
    };
    let repeats_one = host.repeat == Some(RepeatSetting::Track);
    let next = host.next.as_ref().map(|next| next.first().cloned());
    let takes_queue = self.queue_delegating();
    let list = &mut self.party_seek.list;
    list.heard = list.host.as_ref().and_then(|host| host.song.clone());
    list.loaded.playing(host_uri);
    let push = match next {
      Some(next) if takes_queue => list.loaded.correct(next.as_deref()),
      _ => None,
    };
    let repeat = (list.repeats_one != repeats_one).then_some(if repeats_one {
      RepeatState::Track
    } else {
      RepeatState::Off
    });
    list.repeats_one = repeats_one;
    if let Some(uris) = push {
      log::debug!("[party] guest's next song becomes {uris:?}");
      self.dispatch(IoEvent::SetUserQueue(uris));
    }
    if let Some(repeat) = repeat {
      self.dispatch(IoEvent::Repeat(repeat));
    }
  }

  /// The song a guest's player still holds in its queue for the party, and whether it repeats:
  /// what has to go when the party ends.
  pub(super) fn party_leftovers(&self) -> (Option<String>, bool) {
    let list = &self.party_seek.list;
    (list.loaded.pushed().map(str::to_owned), list.repeats_one)
  }

  // ---- picks ----

  /// The name a list goes out under: the playlist's, Liked Songs, or what the engine last heard.
  pub(super) fn party_context_name(&self, uri: &str) -> Option<String> {
    if uri.ends_with(":collection") {
      return Some("Liked Songs".to_string());
    }
    let playlist = self
      .all_playlists()
      .iter()
      .find(|playlist| playlist.uri == uri)
      .map(|playlist| playlist.name.clone());
    playlist.or_else(|| {
      let (context, name) = self.spotify_context_name.as_ref()?;
      (context == uri).then(|| name.clone())
    })
  }

  /// A guest's pick in a party: `true` when it was taken over (sent to the host with its list in
  /// shared control, or refused with a status in host-controls), `false` to play it here (no
  /// party, hosting, or the party yields to local playback).
  pub(crate) fn party_guest_pick(&mut self, mut pick: PartyPick) -> bool {
    if !self.party_relays() {
      return self.refuse_host_controls_guest();
    }
    // A song file goes as its tags, never as a path.
    pick.uri = pick.uri.and_then(|uri| self.party_entry_of(&uri));
    pick.list = pick
      .list
      .iter()
      .map(|uri| self.party_entry_of(uri).unwrap_or_default())
      .collect();
    if pick.name.is_none() {
      pick.name = pick
        .context
        .as_deref()
        .and_then(|uri| self.party_context_name(uri));
    }
    log::debug!(
      "[party] guest picks {:?} from a list of {}",
      pick.uri,
      pick.list.len()
    );
    self.dispatch(IoEvent::PartyPick(Box::new(pick)));
    true
  }
}

/// The part of a state that is news when it changes: everything but the clock.
fn shared_part(state: &SyncMessage) -> Option<(String, bool, PartyInfo)> {
  match state {
    SyncMessage::SyncState {
      track_uri,
      is_playing,
      party: Some(party),
      ..
    } => Some((track_uri.clone(), *is_playing, (**party).clone())),
    _ => None,
  }
}

/// A row for a song nothing is known of but its uri.
pub(crate) fn unnamed_track(uri: &str) -> TrackInfo {
  let tags = crate::core::local_entry::parse_uri(uri);
  let named = |text: &str| clean_text(text);
  TrackInfo {
    generated_name: None,
    uri: Some(uri.to_string()),
    name: tags
      .as_ref()
      .map_or_else(|| "Loading\u{2026}".to_string(), |tags| named(&tags.title)),
    artists: tags
      .as_ref()
      .map(|tags| named(&tags.artist))
      .filter(|artist| !artist.is_empty())
      .into_iter()
      .collect(),
    album: tags
      .as_ref()
      .map_or_else(String::new, |tags| named(&tags.album)),
    duration_ms: tags
      .as_ref()
      .map_or(0, |tags| tags.seconds.saturating_mul(1000)),
    id: None,
    album_id: None,
    artist_refs: Vec::new(),
    is_playable: true,
    is_local: tags.is_some(),
    track_number: 0,
    explicit: false,
    image_url: None,
    release_date: None,
  }
}
