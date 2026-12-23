//! A list the window plays in the order it shows (a sorted or filtered playlist or album, the
//! Liked Songs, an artist's top tracks): the App keeps that exact order and makes sure each next
//! song is the one the window listed next.
//!
//! Why: the player does not keep a list in our order by itself. Soloist resolves a playlist or
//! album context by its uri and orders it by its own rules (the `sorting.criteria` hint, Spotify's
//! collation and tie-breaks, the whole playlist rather than the rows loaded), so the pages we
//! send in our order are not what it plays next: a Time sort (no criteria spelling known) went on
//! in the playlist's own order, a Date added sort broke ties (songs added together) its own way.
//! librespot plays our list, but only a 100-song window of it. Two places computing one order
//! drift; here there is one: the window's `table::order`, handed over as it is.
//!
//! How: the start hands the player the whole list in our order (as before), so a player that
//! follows it plays on gaplessly. Shortly before each song ends the session compares the next
//! song the player itself reports (`App::queue`, refreshed on every change) with the next of our
//! order; only when they differ (or the player's next is unknown) it starts ours, before the end,
//! so the wrong song is never heard. Next and Previous step through our order. A wrong song
//! that still starts at a natural end (the boundary was missed) is replaced at once.
//!
//! Controlled (the window's experimental "spotagui controls playback", `SortedStart.controlled`):
//! the player gets only the song that plays, with no context, and the one next song through the
//! own queue's hand-over (`delegated_queue_uris` -> `sorted_handed_next`); shuffle is our own
//! draw (`order`). Why: the user wanted a mode where the player never decides the order at all.
//!
//! A list with no context (Liked Songs, an artist's top tracks, the search page's songs) is
//! always run this way in the window, setting or not. Why: Soloist resolves such a start as a
//! one-song context (the song names it), so its shuffle has nothing to pick from and whatever
//! follows is not the list.
use super::*;

/// How long before a song's end the boundary acts, on top of one tick (as the mixed session).
const LEAD_MS: u64 = 150;
/// A track change this close to the end of the song before it is a natural end.
const NATURAL_END_MS: u64 = 1_500;
/// How long a start of ours may take to show before tracks are judged again.
const START_PATIENCE: Duration = Duration::from_secs(10);
/// How many upcoming songs the Queue tab lists from the order.
#[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
pub const PREVIEW_MAX: usize = 50;

/// A window start of a list in the order it shows.
#[derive(Debug, Clone, PartialEq)]
pub struct SortedStart {
  /// The playlist or album the list came from; `None` for a list with no context of its own
  /// (Liked Songs, an artist's top tracks, the search page's songs). With the own queue's
  /// hand-over on (the window) such a list is always controlled.
  pub context: Option<String>,
  /// The rows that play, in the order shown; each has a Spotify track uri.
  pub tracks: Vec<TrackInfo>,
  /// The row the start begins at.
  pub offset: usize,
  /// The table's sort as Spotify's `sorting.criteria` (a hint for the player only).
  pub sort: Option<String>,
  /// "spotagui controls playback" (experimental, Preferences): the player is handed only the
  /// song that plays and the one next song the session chose, never the list or its context.
  /// What the setting asks for; a list with no `context` is run so without it.
  pub controlled: bool,
}

/// The player's repeat state, as the session needs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Repeat {
  #[default]
  Off,
  One,
  All,
}

#[derive(Debug)]
struct Session {
  context: Option<String>,
  sort: Option<String>,
  /// The list as the window showed it.
  tracks: std::sync::Arc<Vec<TrackInfo>>,
  /// The play order: rows of `tracks`. The shown order, except a shuffle drawn under control.
  order: std::sync::Arc<Vec<usize>>,
  /// The place in `order` of the song that plays (the last list song while a queued one plays).
  index: usize,
  last_uri: Option<String>,
  last_remaining: Option<u64>,
  /// Counts the songs seen; a boundary acts once per song.
  seq: u64,
  acted_seq: Option<u64>,
  /// A start of ours that has not shown yet: the uri it aims at, the uri that played before it,
  /// and when it was sent.
  expect: Option<(String, Option<String>, Instant)>,
  /// A song of the own queue plays: the list's place stays.
  on_queued: bool,
  shuffle: bool,
  repeat: Repeat,
  /// The player gets one song at a time: see [`SortedStart::controlled`].
  controlled: bool,
}

/// Everything the sorted session keeps on `App` (private to this file).
#[derive(Debug, Default)]
pub(super) struct SortedState {
  session: Option<Session>,
  /// The session's own start is being dispatched: it does not end the session.
  own_dispatch: bool,
  /// What the Queue tab's preview was last built from: a change bumps the Queue display.
  preview: Option<(usize, usize, bool, Repeat, bool)>,
  /// The controlled shuffle's random state (0: not seeded yet).
  seed: u64,
}

/// What one tick reads about playback, as plain values.
#[derive(Debug, Clone, Default)]
struct Observation {
  /// Spotify's player (Soloist, librespot or a remote device) owns the sound.
  spotify: bool,
  uri: Option<String>,
  remaining_ms: Option<u64>,
  playing: bool,
  shuffle: bool,
  repeat: Repeat,
  lead_ms: u64,
  /// The next song the player itself reports for the song that plays; `None` when unknown.
  player_next: Option<Option<String>>,
}

/// The place after `index`: the next row, the first again under repeat all, else none.
fn next_index(len: usize, index: usize, repeat_all: bool) -> Option<usize> {
  if index + 1 < len {
    Some(index + 1)
  } else if repeat_all && len > 0 {
    Some(0)
  } else {
    None
  }
}

/// The place before `index`: the row above, the last under repeat all, else none.
fn previous_index(len: usize, index: usize, repeat_all: bool) -> Option<usize> {
  if index > 0 {
    Some(index - 1)
  } else if repeat_all && len > 0 {
    Some(len - 1)
  } else {
    None
  }
}

fn uri_of(track: &TrackInfo) -> &str {
  track.uri.as_deref().unwrap_or_default()
}

/// The next song the player reports for `current`: `Some(next)` (`None` inside when its list is
/// empty) when the queue read belongs to the song that plays, `None` when it is older (unknown).
/// The entries queued by hand (`manual`) come first and are skipped: the own queue is judged on
/// its own.
pub(crate) fn player_next_of(
  queue: Option<&QueueState>,
  manual: usize,
  current: &str,
) -> Option<Option<String>> {
  let queue = queue?;
  let playing = match queue.currently_playing.as_ref()? {
    PlayableInfo::Track(track) => track.uri.clone(),
    PlayableInfo::Episode(episode) => episode.uri.clone(),
  };
  if playing.as_deref() != Some(current) {
    return None;
  }
  let next = queue.queue.get(manual).and_then(|item| match item {
    PlayableInfo::Track(track) => track.uri.clone(),
    PlayableInfo::Episode(episode) => episode.uri.clone(),
  });
  Some(next)
}

/// Whether the player goes on to `expected` by itself: only when it says so for the song that
/// plays. Unknown counts as no, so the right song is started rather than hoped for.
pub(crate) fn player_follows(player_next: Option<Option<String>>, expected: &str) -> bool {
  matches!(player_next, Some(Some(next)) if next == expected)
}

fn repeat_of(state: Option<rspotify::model::enums::RepeatState>) -> Repeat {
  match state {
    Some(rspotify::model::enums::RepeatState::Track) => Repeat::One,
    Some(rspotify::model::enums::RepeatState::Context) => Repeat::All,
    _ => Repeat::Off,
  }
}

/// A small random source for the controlled mode's shuffle (no dependency; seeded from the clock,
/// fixed in tests).
fn next_random(state: &mut u64) -> u64 {
  let mut x = (*state).max(1);
  x ^= x << 13;
  x ^= x >> 7;
  x ^= x << 17;
  *state = x;
  x
}

/// `rows` in a random order (Fisher-Yates).
fn shuffled_rows(mut rows: Vec<usize>, state: &mut u64) -> Vec<usize> {
  for at in (1..rows.len()).rev() {
    let pick = (next_random(state) % (at as u64 + 1)) as usize;
    rows.swap(at, pick);
  }
  rows
}

impl Session {
  fn len(&self) -> usize {
    self.order.len()
  }

  /// The row of the list at place `pos` of the play order.
  fn row_at(&self, pos: usize) -> usize {
    self.order[pos]
  }

  fn uri_at(&self, pos: usize) -> &str {
    uri_of(&self.tracks[self.order[pos]])
  }

  /// Where `uri` is in the play order: the first place from `from` on, else the first before it
  /// (a list may hold a song twice).
  fn find_near(&self, uri: &str, from: usize) -> Option<usize> {
    let from = from.min(self.len());
    (from..self.len())
      .chain(0..from)
      .find(|&pos| self.uri_at(pos) == uri)
  }

  fn repeat_all(&self) -> bool {
    self.repeat == Repeat::All
  }

  /// The place that plays after the song at `index`, by the play order and the repeat state.
  fn next_pos(&self) -> Option<usize> {
    next_index(self.len(), self.index, self.repeat_all())
  }
}

impl App {
  /// Starts a list in the order the window shows it (see the module docs). A guest of a party
  /// sends its pick to the host instead, as `Action::PlayUris` does.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn sorted_play(&mut self, start: SortedStart) {
    let tracks: Vec<TrackInfo> = start
      .tracks
      .into_iter()
      .filter(|track| {
        track.uri.as_deref().is_some_and(|uri| {
          uri.starts_with("spotify:track:") || uri.starts_with("spotify:episode:")
        })
      })
      .collect();
    let Some(target) = tracks.get(start.offset).or(tracks.first()) else {
      return;
    };
    // The host gets the list in this order, never the playlist's id.
    let pick = crate::infra::network::sync::PartyPick {
      uri: target.uri.clone(),
      list: tracks
        .iter()
        .filter_map(|track| track.uri.clone())
        .collect(),
      at: Some(start.offset.min(tracks.len() - 1)),
      context: None,
      name: start
        .context
        .as_deref()
        .and_then(|uri| self.party_context_name(uri)),
    };
    if self.party_guest_pick(pick) {
      return;
    }
    let at = start.offset.min(tracks.len() - 1);
    // A list with no context is ours to run (module docs). Only with the own queue's hand-over,
    // which carries the next song: the terminal frontend keeps the plain list start.
    let controlled = start.controlled || (start.context.is_none() && self.queue_delegation);
    log::info!(
      "[sorted] start: row {at} of {}{}",
      tracks.len(),
      if controlled {
        ", spotagui controls playback"
      } else {
        ""
      }
    );
    let snapshot = crate::infra::media_metadata::raw_playback_snapshot(self);
    let order: Vec<usize> = (0..tracks.len()).collect();
    self.sorted.session = Some(Session {
      context: start.context,
      sort: start.sort,
      tracks: std::sync::Arc::new(tracks),
      order: std::sync::Arc::new(order),
      index: at,
      last_uri: None,
      last_remaining: None,
      seq: 0,
      acted_seq: None,
      expect: None,
      on_queued: false,
      shuffle: snapshot.as_ref().is_some_and(|s| s.shuffle),
      repeat: repeat_of(snapshot.as_ref().and_then(|s| s.repeat)),
      controlled,
    });
    // Under control a shuffle is ours: the list is drawn now, the started row first.
    let mut first = at;
    if controlled && self.sorted.session.as_ref().is_some_and(|s| s.shuffle) {
      self.sorted_reshuffle(true);
      first = 0;
    }
    self.sorted_start_at(first, false);
  }

  /// Plays the songs `uris` in this order from place `at` on (Smart DJ's order), every next song
  /// chosen by the session. The upcoming rows show by name once they are read.
  ///
  /// Why not `PlayUris`: Soloist plays only the first song of a list with no context.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn sorted_play_uris(&mut self, uris: &[String], at: usize) {
    self.sorted_play(SortedStart {
      context: None,
      tracks: uris
        .iter()
        .map(|uri| super::party_list::unnamed_track(uri))
        .collect(),
      offset: at,
      sort: None,
      controlled: true,
    });
    self.sorted_name_upcoming();
  }

  /// Asks for the names of the next rows when one of the first ten still has none. Called once per
  /// song, so a long order costs one request (50 songs) every forty songs and none up front.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn sorted_name_upcoming(&mut self) {
    let next = self.sorted_upcoming(PREVIEW_MAX).unwrap_or_default();
    if next.iter().take(10).all(|(_, track)| track.id.is_some()) {
      return;
    }
    let ids: Vec<String> = next
      .iter()
      .filter(|(_, track)| track.id.is_none())
      .filter_map(|(_, track)| {
        Some(
          track
            .uri
            .as_deref()?
            .strip_prefix("spotify:track:")?
            .to_owned(),
        )
      })
      .collect();
    if !ids.is_empty() {
      self.dispatch_without_spinner(IoEvent::GetPartyTracks(ids));
    }
  }

  /// Names for rows that were started by uri alone (a party guest's list at the host).
  pub(super) fn sorted_learn_tracks(&mut self, named: &[TrackInfo]) {
    let Some(session) = self.sorted.session.as_mut() else {
      return;
    };
    let mut learned = false;
    for row in std::sync::Arc::make_mut(&mut session.tracks) {
      if row.id.is_some() {
        continue;
      }
      if let Some(track) = named.iter().find(|track| track.uri == row.uri) {
        *row = track.clone();
        learned = true;
      }
    }
    if learned {
      self.display_revisions.bump(DisplayDomain::Queue);
    }
  }

  /// The list the window started plays, in the order it plays (for the tests).
  #[allow(dead_code)]
  pub fn sorted_order(&self) -> Option<Vec<String>> {
    let session = self.sorted.session.as_ref()?;
    Some(
      (0..session.len())
        .map(|pos| session.uri_at(pos).to_owned())
        .collect(),
    )
  }

  /// "spotagui controls playback" was switched: a running list goes on in the new mode from its
  /// next song. Off: nothing is handed any more (the push empties the player's queue) and the
  /// next song is started the normal way, as the whole list; a shuffle drawn by us is dropped.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn sorted_set_controlled(&mut self, on: bool) {
    let delegation = self.queue_delegation;
    let Some(session) = self.sorted.session.as_mut() else {
      return;
    };
    // A list with no context stays controlled whatever the setting says (module docs).
    let on = on || (session.context.is_none() && delegation);
    if session.controlled == on {
      return;
    }
    session.controlled = on;
    log::info!("[sorted] spotagui controls playback: {on}");
    if session.shuffle {
      self.sorted_reshuffle(on);
    }
    self.queue_push_pending = true;
    self.sorted_note_preview();
  }

  /// Under control with shuffle on, the play order is a random draw with the song that plays
  /// first; otherwise it is the list as shown, at the song that plays.
  fn sorted_reshuffle(&mut self, on: bool) {
    if self.sorted.seed == 0 {
      self.sorted.seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |d| d.as_nanos() as u64);
    }
    let mut seed = self.sorted.seed;
    let Some(session) = self.sorted.session.as_mut() else {
      return;
    };
    let row = session.row_at(session.index.min(session.len() - 1));
    if on {
      let rest: Vec<usize> = (0..session.tracks.len()).filter(|&r| r != row).collect();
      let mut order = vec![row];
      order.extend(shuffled_rows(rest, &mut seed));
      session.order = std::sync::Arc::new(order);
      session.index = 0;
    } else {
      session.order = std::sync::Arc::new((0..session.tracks.len()).collect());
      session.index = row;
    }
    self.sorted.seed = seed;
  }

  /// The song a controlled list hands the player as its one next song (through the own queue's
  /// hand-over, `delegated_queue_uris`): the next of the play order. `None` when no list is under
  /// control, under repeat one (the player plays the song again) or at the end of the list.
  pub(crate) fn sorted_handed_next(&self) -> Option<String> {
    let session = self.sorted.session.as_ref()?;
    if !session.controlled || session.repeat == Repeat::One {
      return None;
    }
    let next = session.next_pos()?;
    Some(session.uri_at(next).to_owned())
  }

  /// Whether a list plays in the window's order.
  pub(super) fn sorted_runs(&self) -> bool {
    self.sorted.session.is_some()
  }

  /// Whether the running list holds `uri`.
  pub(super) fn sorted_holds(&self, uri: &str) -> bool {
    self
      .sorted
      .session
      .as_ref()
      .is_some_and(|session| session.tracks.iter().any(|track| uri_of(track) == uri))
  }

  /// A song of the own queue started: the list keeps its place while it plays, also when the
  /// list holds that song.
  ///
  /// Why: the song leaves the own queue before the list looks at what plays, so without this it
  /// was a wrong song to the list, which replaced it or ended.
  pub(super) fn sorted_note_queued_start(&mut self, uri: &str) {
    let Some(session) = self.sorted.session.as_mut() else {
      return;
    };
    session.on_queued = true;
    session.last_uri = Some(uri.to_owned());
    session.last_remaining = None;
    session.seq += 1;
    if session
      .expect
      .as_ref()
      .is_some_and(|(target, ..)| target == uri)
    {
      session.expect = None;
    }
  }

  /// The own queue starts `head` itself: until it shows, the list judges nothing.
  pub(super) fn sorted_note_queue_start(&mut self, head: &str) {
    if let Some(session) = self.sorted.session.as_mut() {
      session.expect = Some((head.to_owned(), session.last_uri.clone(), Instant::now()));
    }
  }

  /// The playing song ended and started again as the list's next (the song stands twice in a row,
  /// or a queued one was the list's next too): the list takes it as a new song.
  pub(super) fn sorted_note_song_again(&mut self) {
    if let Some(session) = self.sorted.session.as_mut() {
      session.last_uri = Some(String::new());
    }
  }

  /// Starts place `at` of the play order. Normally the whole list goes to the player in our
  /// order (a player that follows it needs nothing more), aimed at that row; under control only
  /// that song goes, and its next one follows through the queue hand-over.
  fn sorted_start_at(&mut self, at: usize, keep_switch: bool) {
    // A new session has seen no song yet: the one that plays now is the song before the start,
    // so it is waited out, not judged.
    let playing = self.soloist_reported_uri().or_else(|| {
      crate::infra::media_metadata::raw_playback_snapshot(self).and_then(|s| s.item_uri)
    });
    let Some(session) = self.sorted.session.as_mut() else {
      return;
    };
    if at >= session.len() {
      return;
    }
    let uri = session.uri_at(at).to_owned();
    let row = session.row_at(at);
    let from = session.last_uri.clone().or(playing);
    session.index = at;
    session.last_uri = Some(uri.clone());
    session.last_remaining = None;
    session.seq += 1;
    session.acted_seq = None;
    session.on_queued = false;
    session.expect = Some((uri.clone(), from, Instant::now()));
    let controlled = session.controlled;
    let uris: Vec<String> = session
      .tracks
      .iter()
      .map(|t| uri_of(t).to_owned())
      .collect();
    let context = session.context.clone();
    let sort = session.sort.clone();
    // Our own start: it does not end the session, and one at a boundary leaves a pending
    // context switch alone (the user's start drops it as any start does).
    let switch = keep_switch.then(|| self.context_switch.take()).flatten();
    self.sorted.own_dispatch = true;
    if controlled {
      // One song, no context the player could order or go on in by itself.
      self.start_playback_uris(vec![uri], Some(0));
      // The new play may drop the player's queue: hand the next song again once it shows.
      self.queue_group_is_unknown();
    } else {
      match context {
        Some(context) => self.start_playback_uris_in_context(context, uris, Some(row), sort),
        None => self.start_playback_uris(uris, Some(row)),
      }
    }
    self.sorted.own_dispatch = false;
    if keep_switch {
      self.context_switch = switch;
    }
    self.sorted_note_preview();
  }

  pub(super) fn sorted_end(&mut self, why: &str) {
    if let Some(session) = self.sorted.session.take() {
      log::info!("[sorted] the session ends: {why}");
      if session.controlled {
        // The handed next song is no longer ours: the push takes it out of the player's queue.
        self.queue_push_pending = true;
      }
      self.sorted_note_preview();
    }
  }

  /// A start that is not the session's own ends it (called from `dispatch`).
  pub(super) fn sorted_note_dispatch(&mut self, event: &IoEvent) {
    if self.sorted.session.is_none() || self.sorted.own_dispatch {
      return;
    }
    let why = match event {
      IoEvent::StartPlayback(context, uris, _) if context.is_some() || uris.is_some() => {
        "another start"
      }
      IoEvent::TransferPlaybackToDevice(..) => "device change",
      _ => return,
    };
    self.sorted_end(why);
  }

  /// Runs on every tick: watches the song that plays and keeps the order.
  pub fn sorted_tick(&mut self) {
    if self.sorted.session.is_none() {
      return;
    }
    // A party guest's player plays the host's list: an order of its own must not correct it.
    if self.party_parked_queue().is_some() {
      self.sorted_end("a party guest follows its host");
      return;
    }
    let obs = self.sorted_observe();
    self.sorted_apply(&obs, Instant::now());
    self.sorted_note_preview();
  }

  fn sorted_observe(&self) -> Observation {
    let snapshot = crate::infra::media_metadata::raw_playback_snapshot(self);
    let spotify = matches!(
      self.playback_owner(),
      PlaybackOwner::Spotify | PlaybackOwner::NativeSpotify
    );
    let Some(s) = snapshot.filter(|_| spotify) else {
      return Observation::default();
    };
    // Soloist's push names a new song before the poll does; the poll brings the duration.
    let live = self.soloist_reported_uri();
    let consistent = live.is_none() || live == s.item_uri;
    let uri = live.or(s.item_uri.clone());
    let position = self.soloist_position_ms().unwrap_or(s.progress_ms as u64);
    let duration = s.metadata.duration_ms as u64;
    let remaining_ms = (duration > 0 && consistent).then(|| duration.saturating_sub(position));
    // Under control the player's next is the handed song, the first of its queue group.
    let controlled = self.sorted.session.as_ref().is_some_and(|s| s.controlled);
    let skip = if controlled && self.native_queue.is_empty() {
      0
    } else {
      self.queue_manual_count()
    };
    let player_next = uri
      .as_deref()
      .and_then(|current| player_next_of(self.queue.as_ref(), skip, current));
    Observation {
      spotify: true,
      uri,
      remaining_ms,
      playing: s.is_playing,
      shuffle: s.shuffle,
      repeat: repeat_of(s.repeat),
      lead_ms: LEAD_MS + self.user_config.behavior.tick_rate_milliseconds,
      player_next,
    }
  }

  fn sorted_apply(&mut self, obs: &Observation, now: Instant) {
    if !obs.spotify {
      // A queued song of another source, or nothing: the list's place stays.
      return;
    }
    let queued_head = self
      .native_queue
      .first()
      .and_then(|track| track.uri.clone());
    let handed_before = self.sorted_handed_next();
    self.sorted_watch(obs, now, queued_head);
    // The song after the one that plays changed (a step, a shuffle, a repeat change): the
    // player is handed the new one.
    if self.sorted_handed_next() != handed_before {
      self.queue_push_pending = true;
    }
  }

  fn sorted_watch(&mut self, obs: &Observation, now: Instant, queued_head: Option<String>) {
    let Some(session) = self.sorted.session.as_mut() else {
      return;
    };
    session.repeat = obs.repeat;
    if obs.shuffle != session.shuffle {
      session.shuffle = obs.shuffle;
      log::info!(
        "[sorted] shuffle {}",
        if obs.shuffle { "on" } else { "off" }
      );
      // While a start has not shown, the reported song may be the one before it.
      if let Some(at) = obs
        .uri
        .as_deref()
        .filter(|_| session.expect.is_none())
        .and_then(|uri| session.find_near(uri, session.index))
      {
        session.index = at;
      }
      if session.controlled {
        // Our own shuffle: a new draw from the song that plays, or the list again.
        self.sorted_reshuffle(obs.shuffle);
      }
    }
    let Some(session) = self.sorted.session.as_mut() else {
      return;
    };
    if let Some((target, from, at)) = session.expect.clone() {
      match obs.uri.as_deref() {
        Some(uri) if uri == target => session.expect = None,
        // The song before the start, or nothing yet: wait for the start to show.
        None => {}
        Some(uri) if from.as_deref() == Some(uri) => {}
        Some(uri) => {
          // Another song: a place of the list (the player's own doing) is followed; a song the
          // list does not hold is the target as the player relinked it.
          if let Some(found) = session.find_near(uri, session.index) {
            session.index = found;
          }
          session.last_uri = Some(uri.to_owned());
          session.expect = None;
        }
      }
      if session.expect.is_some() {
        if now.saturating_duration_since(at) < START_PATIENCE {
          return;
        }
        log::info!("[sorted] the start did not show: judging songs again");
        session.expect = None;
      }
    }
    // A shuffle of the player's own (normal mode): it decides, the session only watches.
    if session.shuffle && !session.controlled {
      if let Some(uri) = obs.uri.as_deref() {
        if session.last_uri.as_deref() != Some(uri) {
          match session.find_near(uri, session.index) {
            Some(at) => session.index = at,
            None if queued_head.as_deref() == Some(uri) => {}
            None => {
              self.sorted_end("a song outside the list plays");
              return;
            }
          }
          session.last_uri = Some(uri.to_owned());
        }
      }
      return;
    }
    let Some(uri) = obs.uri.clone() else {
      return;
    };
    if session.last_uri.as_deref() != Some(uri.as_str()) {
      session.seq += 1;
      let first = session.last_uri.is_none();
      let natural = session
        .last_remaining
        .is_some_and(|remaining| remaining <= NATURAL_END_MS.max(obs.lead_ms));
      session.last_uri = Some(uri.clone());
      session.last_remaining = None;
      if queued_head.as_deref() == Some(uri.as_str()) {
        session.on_queued = true;
        return;
      }
      // After a queued song the list goes on from its own place, not after it.
      let expected = if first {
        Some(session.index)
      } else {
        session.next_pos()
      };
      session.on_queued = false;
      let expected_uri = expected.map(|at| session.uri_at(at).to_owned());
      if expected_uri.as_deref() == Some(uri.as_str()) {
        session.index = expected.unwrap_or(session.index);
      } else if let (true, Some(next), false) = (natural, expected, self.context_switch.is_some()) {
        // The player went on to a song that is not next in the list (the boundary was missed):
        // the right one starts at once.
        log::info!("[sorted] fallback: the player went on to another song than the list's next");
        self.sorted_start_at(next, true);
        return;
      } else if let Some(found) = session.find_near(&uri, session.index) {
        // A song of the list picked on purpose (a phone, the player's own queue view).
        session.index = found;
      } else {
        self.sorted_end("a song outside the list plays");
        return;
      }
    }
    let sound = self.soloist_position_is_sound();
    let Some(session) = self.sorted.session.as_mut() else {
      return;
    };
    session.last_remaining = obs.remaining_ms;
    if !sound
      || !crate::core::mixed_plan::boundary_due(obs.remaining_ms, obs.lead_ms, obs.playing)
      || session.acted_seq == Some(session.seq)
    {
      return;
    }
    session.acted_seq = Some(session.seq);
    // Repeat one plays the song again; the own queue and a pending context switch go first.
    if session.repeat == Repeat::One
      || !self.native_queue.is_empty()
      || self.context_switch.is_some()
    {
      return;
    }
    let Some(next) = session.next_pos() else {
      return;
    };
    let expected = session.uri_at(next).to_owned();
    if player_follows(obs.player_next.clone(), &expected) {
      return;
    }
    log::info!(
      "[sorted] boundary: the player's next is {:?}, the list's is place {next}: starting it",
      obs.player_next
    );
    self.sorted_start_at(next, true);
  }

  /// Next and Previous while a session runs (shuffle off, or any shuffle under control): the
  /// list's neighbour starts, never the player's. Returns whether the key was handled.
  pub(crate) fn sorted_transport(&mut self, key: MixedTransport) -> bool {
    let position = self
      .song_progress_ms
      .max(u128::from(self.soloist_position_ms().unwrap_or(0)));
    let queue_first = !self.native_queue.is_empty();
    let Some(session) = self.sorted.session.as_ref() else {
      return false;
    };
    if session.shuffle && !session.controlled {
      return false;
    }
    let len = session.len();
    let all = session.repeat_all();
    let target = match key {
      // The own queue goes first: the usual transport plays its head.
      MixedTransport::Next if queue_first => return false,
      MixedTransport::Next => next_index(len, session.index, all),
      // Past 3 seconds Previous restarts the song, which the player does by itself.
      MixedTransport::Previous if position >= 3_000 => return false,
      MixedTransport::Previous | MixedTransport::ForcePrevious => {
        if session.on_queued {
          Some(session.index)
        } else {
          previous_index(len, session.index, all)
        }
      }
    };
    match target {
      Some(at) => {
        log::info!("[sorted] {key:?} pressed: place {at} of the list");
        self.song_progress_ms = 0;
        self.sorted_start_at(at, false);
        true
      }
      None => false,
    }
  }

  /// What plays after the song that plays, from the list ("Next from ..." in the Queue tab):
  /// the rows (their place in the shown list) in the order they will play. While a queued song
  /// plays, too: the list's place is its last played song. `None` when the
  /// player's own list is the truth (no session, the player's shuffle, repeat one).
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn sorted_upcoming(&self, max: usize) -> Option<Vec<(usize, TrackInfo)>> {
    let session = self.sorted.session.as_ref()?;
    if (session.shuffle && !session.controlled) || session.repeat == Repeat::One {
      return None;
    }
    let mut out = Vec::new();
    let mut at = session.index;
    while out.len() < max {
      match next_index(session.len(), at, session.repeat_all()) {
        Some(next) if next != session.index => {
          let row = session.row_at(next);
          out.push((row, session.tracks[row].clone()));
          at = next;
        }
        _ => break,
      }
    }
    Some(out)
  }

  /// Play now on a row of the Queue tab's preview: the list starts at that row. `entry` (the
  /// row in the shown list) is a hint; the uri is looked up when the list no longer holds it
  /// there. Returns whether a start was made.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn sorted_play_entry(&mut self, entry: usize, uri: &str) -> bool {
    if self.party_guest_jump(uri) {
      return true;
    }
    let Some(session) = self.sorted.session.as_ref() else {
      return false;
    };
    let at = session
      .order
      .iter()
      .position(|&row| row == entry)
      .filter(|&pos| session.uri_at(pos) == uri)
      .or_else(|| session.find_near(uri, session.index));
    match at {
      Some(at) => {
        self.sorted_start_at(at, false);
        true
      }
      None => false,
    }
  }

  fn sorted_note_preview(&mut self) {
    let key = self.sorted.session.as_ref().map(|s| {
      (
        std::sync::Arc::as_ptr(&s.order) as usize,
        s.index,
        s.shuffle,
        s.repeat,
        s.on_queued,
      )
    });
    if key != self.sorted.preview {
      self.sorted.preview = key;
      self.display_revisions.bump(DisplayDomain::Queue);
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::app::test_support::*;
  use std::sync::mpsc::Receiver;

  fn track(name: &str) -> TrackInfo {
    queue_track(Some(&uri(name)), name)
  }

  fn uri(name: &str) -> String {
    format!("spotify:track:{name}")
  }

  fn list(names: &[&str]) -> Vec<TrackInfo> {
    names.iter().map(|name| track(name)).collect()
  }

  fn app() -> (App, Receiver<IoEvent>) {
    let (mut app, rx) = session_free_app();
    app.spotify_connected = true;
    (app, rx)
  }

  fn started(names: &[&str], at: usize) -> (App, Receiver<IoEvent>) {
    let (mut app, rx) = app();
    app.sorted_play(SortedStart {
      context: Some("spotify:playlist:p".to_owned()),
      tracks: list(names),
      offset: at,
      sort: Some("added_at DESC".to_owned()),
      controlled: false,
    });
    (app, rx)
  }

  /// The uris and the offset of the start the session sent.
  fn sent(rx: &Receiver<IoEvent>) -> Option<(Vec<String>, Option<usize>)> {
    let mut last = None;
    while let Ok(event) = rx.try_recv() {
      if let IoEvent::StartPlayback(None, Some(uris), offset) = event {
        last = Some((uris.clone(), offset));
      }
    }
    last
  }

  fn obs(name: &str, remaining: u64, next: Option<Option<&str>>) -> Observation {
    Observation {
      spotify: true,
      uri: Some(uri(name)),
      remaining_ms: Some(remaining),
      playing: true,
      shuffle: false,
      repeat: Repeat::Off,
      lead_ms: 400,
      player_next: next.map(|next| next.map(uri)),
    }
  }

  fn see(app: &mut App, observation: Observation) {
    app.sorted_apply(&observation, Instant::now());
  }

  #[test]
  fn a_start_hands_the_player_the_whole_list_in_the_shown_order_from_the_row() {
    let (app, rx) = started(&["c", "a", "b"], 1);
    assert_eq!(
      sent(&rx),
      Some((vec![uri("c"), uri("a"), uri("b")], Some(1)))
    );
    assert_eq!(
      app.ordered_start_context(&[uri("c"), uri("a"), uri("b")]),
      Some((
        "spotify:playlist:p".to_owned(),
        Some("added_at DESC".to_owned())
      ))
    );
  }

  #[test]
  fn a_player_that_follows_the_list_is_left_alone_at_the_boundary() {
    let (mut app, rx) = started(&["c", "a", "b"], 0);
    sent(&rx);
    see(&mut app, obs("c", 60_000, Some(Some("a"))));
    see(&mut app, obs("c", 300, Some(Some("a"))));
    assert_eq!(
      sent(&rx),
      None,
      "nothing is started when the player's next is the list's"
    );
    see(&mut app, obs("a", 200_000, Some(Some("b"))));
    assert_eq!(app.sorted.session.as_ref().map(|s| s.index), Some(1));
  }

  #[test]
  fn a_player_whose_next_differs_gets_the_lists_next_before_the_song_ends() {
    // Soloist resolved the playlist in its own order: after "c" it would play "b".
    let (mut app, rx) = started(&["c", "a", "b"], 0);
    sent(&rx);
    see(&mut app, obs("c", 60_000, Some(Some("b"))));
    assert_eq!(sent(&rx), None);
    see(&mut app, obs("c", 300, Some(Some("b"))));
    assert_eq!(
      sent(&rx),
      Some((vec![uri("c"), uri("a"), uri("b")], Some(1))),
      "the list's next starts before the end, so the player's own pick is never heard"
    );
    // The start shows: the session is at row 1 and the boundary acts once per song.
    see(&mut app, obs("a", 200_000, None));
    assert_eq!(app.sorted.session.as_ref().map(|s| s.index), Some(1));
  }

  #[test]
  fn an_unknown_player_next_starts_the_lists_next_and_the_end_of_the_list_starts_nothing() {
    let (mut app, rx) = started(&["c", "a"], 0);
    sent(&rx);
    see(&mut app, obs("c", 60_000, None));
    see(&mut app, obs("c", 300, None));
    assert_eq!(sent(&rx).map(|(_, offset)| offset), Some(Some(1)));
    see(&mut app, obs("a", 60_000, None));
    see(&mut app, obs("a", 300, Some(None)));
    assert_eq!(
      sent(&rx),
      None,
      "repeat off: the list ends with its last row"
    );
  }

  #[test]
  fn a_missed_boundary_replaces_the_wrong_song_at_once() {
    let (mut app, rx) = started(&["c", "a", "b"], 0);
    sent(&rx);
    see(&mut app, obs("c", 60_000, Some(Some("a"))));
    see(&mut app, obs("c", 1_000, Some(Some("a"))));
    // The player told "a" but went to "b" at the natural end.
    see(&mut app, obs("b", 200_000, None));
    assert_eq!(sent(&rx).map(|(_, offset)| offset), Some(Some(1)));
  }

  #[test]
  fn next_and_previous_step_through_the_list_not_the_player() {
    let (mut app, rx) = started(&["c", "a", "b"], 1);
    sent(&rx);
    see(&mut app, obs("a", 60_000, Some(Some("x"))));
    assert!(app.sorted_transport(MixedTransport::Next));
    assert_eq!(sent(&rx).map(|(_, offset)| offset), Some(Some(2)));
    // A quick second press counts from the row the first one aimed at.
    assert!(app.sorted_transport(MixedTransport::ForcePrevious));
    assert_eq!(sent(&rx).map(|(_, offset)| offset), Some(Some(1)));
    app.song_progress_ms = 0;
    assert!(app.sorted_transport(MixedTransport::Previous));
    assert_eq!(sent(&rx).map(|(_, offset)| offset), Some(Some(0)));
    // At the first row Previous is the player's restart.
    assert!(!app.sorted_transport(MixedTransport::Previous));
    // Past 3 s Previous restarts the song: the player's own.
    app.song_progress_ms = 5_000;
    assert!(!app.sorted_transport(MixedTransport::Previous));
  }

  #[test]
  fn with_shuffle_on_the_player_decides_and_shuffle_off_goes_on_in_the_list_from_the_song() {
    let (mut app, rx) = started(&["c", "a", "b", "d"], 0);
    sent(&rx);
    let mut shuffled = obs("b", 60_000, Some(Some("c")));
    shuffled.shuffle = true;
    see(&mut app, shuffled.clone());
    shuffled.remaining_ms = Some(300);
    see(&mut app, shuffled);
    assert_eq!(sent(&rx), None, "a shuffle is never corrected");
    assert!(!app.sorted_transport(MixedTransport::Next));
    assert!(app.sorted_upcoming(PREVIEW_MAX).is_none());
    // Shuffle off: the list goes on after "b", which is row 2.
    see(&mut app, obs("b", 300, Some(Some("c"))));
    assert_eq!(sent(&rx).map(|(_, offset)| offset), Some(Some(3)));
  }

  #[test]
  fn repeat_all_wraps_to_the_first_row_and_repeat_one_starts_nothing() {
    let (mut app, rx) = started(&["c", "a"], 1);
    sent(&rx);
    let mut last = obs("a", 60_000, Some(None));
    last.repeat = Repeat::All;
    see(&mut app, last.clone());
    last.remaining_ms = Some(300);
    see(&mut app, last);
    assert_eq!(sent(&rx).map(|(_, offset)| offset), Some(Some(0)));
    let (mut app, rx) = started(&["c", "a"], 0);
    sent(&rx);
    let mut one = obs("c", 300, Some(Some("c")));
    one.repeat = Repeat::One;
    see(&mut app, one);
    assert_eq!(sent(&rx), None);
  }

  #[test]
  fn the_own_queue_plays_first_and_the_list_goes_on_from_its_place_after_it() {
    let (mut app, rx) = started(&["c", "a", "b"], 0);
    sent(&rx);
    app.native_queue.push(track("q"));
    see(&mut app, obs("c", 60_000, Some(Some("q"))));
    see(&mut app, obs("c", 300, Some(Some("q"))));
    assert_eq!(sent(&rx), None, "the queued song is next");
    see(&mut app, obs("q", 60_000, Some(Some("b"))));
    app.native_queue.clear();
    let preview = app.sorted_upcoming(PREVIEW_MAX).expect("a preview");
    assert_eq!(
      preview.iter().map(|(at, _)| *at).collect::<Vec<_>>(),
      [1, 2]
    );
    see(&mut app, obs("q", 300, Some(Some("b"))));
    assert_eq!(sent(&rx).map(|(_, offset)| offset), Some(Some(1)));
  }

  #[test]
  fn another_start_ends_the_session_and_its_own_starts_do_not() {
    let (mut app, rx) = started(&["c", "a"], 0);
    sent(&rx);
    assert!(app.sorted_transport(MixedTransport::Next));
    assert!(app.sorted.session.is_some());
    app.start_playback_context("spotify:playlist:p".to_owned(), None);
    assert!(app.sorted.session.is_none());
  }

  #[test]
  fn a_song_outside_the_list_ends_the_session() {
    let (mut app, rx) = started(&["c", "a"], 0);
    sent(&rx);
    see(&mut app, obs("c", 60_000, None));
    see(&mut app, obs("z", 60_000, None));
    assert!(app.sorted.session.is_none());
  }

  #[test]
  fn the_preview_lists_the_rows_after_the_song_in_the_shown_order() {
    let (app, _rx) = started(&["c", "a", "b"], 0);
    let preview = app.sorted_upcoming(PREVIEW_MAX).expect("a preview");
    let names: Vec<&str> = preview.iter().map(|(_, t)| t.name.as_str()).collect();
    assert_eq!(names, ["a", "b"]);
  }

  #[test]
  fn a_preview_row_starts_the_list_at_its_place_and_a_moved_one_by_its_uri() {
    let (mut app, rx) = started(&["c", "a", "b"], 0);
    sent(&rx);
    assert!(app.sorted_play_entry(2, &uri("b")));
    assert_eq!(sent(&rx).map(|(_, offset)| offset), Some(Some(2)));
    assert!(app.sorted_play_entry(0, &uri("a")));
    assert_eq!(sent(&rx).map(|(_, offset)| offset), Some(Some(1)));
    assert!(!app.sorted_play_entry(0, &uri("zz")));
  }

  #[test]
  fn the_players_next_counts_only_for_the_song_that_plays() {
    let playing = |name: &str| Some(PlayableInfo::Track(track(name)));
    let queue = QueueState {
      currently_playing: playing("c"),
      queue: vec![
        PlayableInfo::Track(track("q")),
        PlayableInfo::Track(track("a")),
      ],
    };
    assert_eq!(
      player_next_of(Some(&queue), 1, &uri("c")),
      Some(Some(uri("a")))
    );
    assert_eq!(
      player_next_of(Some(&queue), 0, &uri("c")),
      Some(Some(uri("q")))
    );
    assert_eq!(
      player_next_of(Some(&queue), 0, &uri("a")),
      None,
      "an older read"
    );
    assert_eq!(player_next_of(None, 0, &uri("c")), None);
    assert!(player_follows(Some(Some(uri("a"))), &uri("a")));
    assert!(!player_follows(None, &uri("a")));
    assert!(!player_follows(Some(None), &uri("a")));
  }

  /// A list started under "spotagui controls playback", own-queue hand-over on as in the window.
  fn controlled(names: &[&str], at: usize) -> (App, Receiver<IoEvent>) {
    let (mut app, rx) = app();
    app.enable_queue_delegation();
    app.sorted_play(SortedStart {
      context: Some("spotify:playlist:p".to_owned()),
      tracks: list(names),
      offset: at,
      sort: None,
      controlled: true,
    });
    (app, rx)
  }

  /// Every start the session sent: (context, uris, offset).
  fn starts(rx: &Receiver<IoEvent>) -> Vec<(bool, Vec<String>, Option<usize>)> {
    std::iter::from_fn(|| rx.try_recv().ok())
      .filter_map(|event| match event {
        IoEvent::StartPlayback(context, Some(uris), offset) => {
          Some((context.is_some(), uris, offset))
        }
        _ => None,
      })
      .collect()
  }

  #[test]
  fn under_control_the_player_gets_only_the_song_and_its_next_through_the_queue() {
    let (mut app, rx) = controlled(&["c", "a", "b"], 0);
    assert_eq!(starts(&rx), vec![(false, vec![uri("c")], Some(0))]);
    assert_eq!(
      app.ordered_start_context(&[uri("c")]),
      None,
      "no playlist context goes with it"
    );
    assert_eq!(app.delegated_queue_uris(), vec![uri("a")]);
    assert!(app.queue_push_pending);
    // The player goes on to the handed song: the one after it is handed, nothing is started.
    app.queue_push_pending = false;
    see(&mut app, obs("c", 60_000, Some(Some("a"))));
    see(&mut app, obs("c", 300, Some(Some("a"))));
    assert!(
      starts(&rx).is_empty(),
      "the player has the right next: gapless"
    );
    app.queue_track_started(&uri("a"), true);
    see(&mut app, obs("a", 200_000, None));
    assert_eq!(app.sorted.session.as_ref().map(|s| s.index), Some(1));
    assert_eq!(app.delegated_queue_uris(), vec![uri("b")]);
    assert!(app.queue_push_pending, "the new next is handed");
    assert!(app.native_queue.is_empty(), "the own queue is untouched");
    // At the end of the list nothing is handed.
    see(&mut app, obs("b", 200_000, None));
    assert!(app.delegated_queue_uris().is_empty());
  }

  #[test]
  fn under_control_a_missing_hand_over_starts_the_next_song_alone_before_the_end() {
    let (mut app, rx) = controlled(&["c", "a", "b"], 0);
    starts(&rx);
    see(&mut app, obs("c", 60_000, Some(None)));
    see(&mut app, obs("c", 300, Some(None)));
    assert_eq!(starts(&rx), vec![(false, vec![uri("a")], Some(0))]);
  }

  #[test]
  fn under_control_next_and_previous_start_the_lists_neighbour_alone() {
    let (mut app, rx) = controlled(&["c", "a", "b"], 1);
    starts(&rx);
    see(&mut app, obs("a", 60_000, None));
    assert!(app.sorted_transport(MixedTransport::Next));
    assert_eq!(starts(&rx), vec![(false, vec![uri("b")], Some(0))]);
    app.song_progress_ms = 0;
    assert!(app.sorted_transport(MixedTransport::Previous));
    assert_eq!(starts(&rx), vec![(false, vec![uri("a")], Some(0))]);
    assert!(app.sorted_transport(MixedTransport::ForcePrevious));
    assert_eq!(starts(&rx), vec![(false, vec![uri("c")], Some(0))]);
    assert_eq!(app.delegated_queue_uris(), vec![uri("a")]);
  }

  #[test]
  fn under_control_shuffle_is_spotaguis_draw_and_off_returns_to_the_shown_order() {
    let (mut app, rx) = controlled(&["a", "b", "c", "d", "e"], 2);
    starts(&rx);
    app.sorted.seed = 7;
    let mut shuffled = obs("c", 60_000, Some(None));
    shuffled.shuffle = true;
    see(&mut app, shuffled.clone());
    let order = app.sorted_order().expect("a session");
    assert_eq!(order[0], uri("c"), "the song that plays stays first");
    let mut sorted = order.clone();
    sorted.sort();
    assert_eq!(
      sorted,
      list(&["a", "b", "c", "d", "e"])
        .iter()
        .map(|t| t.uri.clone().unwrap())
        .collect::<Vec<_>>()
    );
    // The preview, the hand-over and Next all follow the draw.
    let preview: Vec<String> = app
      .sorted_upcoming(PREVIEW_MAX)
      .expect("a preview")
      .into_iter()
      .map(|(_, t)| t.uri.unwrap())
      .collect();
    assert_eq!(preview, order[1..].to_vec());
    assert_eq!(app.delegated_queue_uris(), vec![order[1].clone()]);
    assert!(app.sorted_transport(MixedTransport::Next));
    assert_eq!(starts(&rx), vec![(false, vec![order[1].clone()], Some(0))]);
    // Shuffle off: the shown order again, from the song that plays.
    let playing = order[1].trim_start_matches("spotify:track:").to_owned();
    see(&mut app, obs(&playing, 60_000, None));
    assert_eq!(
      app.sorted_order(),
      Some(
        list(&["a", "b", "c", "d", "e"])
          .iter()
          .map(|t| t.uri.clone().unwrap())
          .collect()
      )
    );
    let row = ["a", "b", "c", "d", "e"]
      .iter()
      .position(|n| *n == playing)
      .unwrap();
    assert_eq!(app.sorted.session.as_ref().map(|s| s.index), Some(row));
  }

  #[test]
  fn switching_control_off_returns_to_the_normal_list_start_at_the_next_song() {
    let (mut app, rx) = controlled(&["c", "a", "b"], 0);
    starts(&rx);
    see(&mut app, obs("c", 60_000, Some(Some("a"))));
    app.queue_push_pending = false;
    app.sorted_set_controlled(false);
    assert!(
      app.delegated_queue_uris().is_empty(),
      "nothing is handed any more"
    );
    assert!(app.queue_push_pending, "the push takes the handed song out");
    // The player holds only the one song: the next starts as the whole list in its context.
    see(&mut app, obs("c", 300, Some(None)));
    assert_eq!(
      starts(&rx),
      vec![(false, vec![uri("c"), uri("a"), uri("b")], Some(1))]
    );
    assert_eq!(
      app
        .ordered_start_context(&[uri("c"), uri("a"), uri("b")])
        .map(|(c, _)| c),
      Some("spotify:playlist:p".to_owned())
    );
    // And on again: the next song is handed through the queue.
    app.sorted_set_controlled(true);
    see(&mut app, obs("a", 60_000, None));
    assert_eq!(app.delegated_queue_uris(), vec![uri("b")]);
  }

  /// A shuffling player that still reports the song `playing`.
  fn shuffling(app: &mut App, playing: &str) {
    let mut context = make_external_context();
    context.shuffle_state = true;
    context.item = Some(PlayableItem::Track(full_track(playing, "before")));
    app.current_playback_context = Some(context);
  }

  #[test]
  fn a_list_without_a_context_under_shuffle_plays_every_song_once_the_clicked_one_first() {
    let (mut app, rx) = app();
    app.enable_queue_delegation();
    shuffling(&mut app, "0000000000000000000000");
    app.sorted.seed = 7;
    let names = ["a", "b", "c", "d", "e"];
    app.sorted_play(SortedStart {
      context: None,
      tracks: list(&names),
      offset: 3,
      sort: None,
      controlled: false,
    });
    assert_eq!(starts(&rx), vec![(false, vec![uri("d")], Some(0))]);
    let order = app.sorted_order().expect("a session");
    assert_eq!(order[0], uri("d"));
    let mut every = order.clone();
    every.sort();
    assert_eq!(every, names.map(uri).to_vec());
    // The player goes on to each handed song: the draw is played through, then nothing is.
    let mut played = vec![uri("d")];
    while let Some(next) = app.delegated_queue_uris().first().cloned() {
      played.push(next.clone());
      let mut seen = obs(next.trim_start_matches("spotify:track:"), 60_000, None);
      seen.shuffle = true;
      see(&mut app, seen);
    }
    assert_eq!(played, order);
    assert!(starts(&rx).is_empty());
  }

  #[test]
  fn a_start_under_shuffle_waits_out_the_song_that_still_plays() {
    let (mut app, rx) = app();
    shuffling(&mut app, "0000000000000000000000");
    app.sorted_play(SortedStart {
      context: Some("spotify:playlist:p".to_owned()),
      tracks: list(&["c", "a"]),
      offset: 1,
      sort: None,
      controlled: false,
    });
    sent(&rx);
    let mut old = obs("0000000000000000000000", 900, None);
    old.shuffle = true;
    see(&mut app, old.clone());
    assert!(app.sorted.session.is_some(), "the start has not shown yet");
    let mut new = obs("a", 60_000, None);
    new.shuffle = true;
    see(&mut app, new);
    see(&mut app, old);
    assert!(
      app.sorted.session.is_none(),
      "once it showed, an outside song ends the session"
    );
  }

  #[test]
  fn the_song_before_a_start_near_its_end_does_not_skip_the_clicked_one() {
    let (mut app, rx) = app();
    let mut context = make_external_context();
    context.item = Some(PlayableItem::Track(full_track(
      "0000000000000000000000",
      "before",
    )));
    app.current_playback_context = Some(context);
    app.sorted_play(SortedStart {
      context: Some("spotify:playlist:p".to_owned()),
      tracks: list(&["c", "a", "b"]),
      offset: 1,
      sort: None,
      controlled: false,
    });
    sent(&rx);
    see(&mut app, obs("0000000000000000000000", 900, None));
    see(&mut app, obs("a", 200_000, None));
    assert_eq!(sent(&rx), None, "the clicked song is left to play");
    assert_eq!(app.sorted.session.as_ref().map(|s| s.index), Some(1));
  }

  #[test]
  fn switching_control_off_leaves_a_list_without_a_context_controlled() {
    let (mut app, _rx) = app();
    app.enable_queue_delegation();
    app.sorted_play(SortedStart {
      context: None,
      tracks: list(&["c", "a"]),
      offset: 0,
      sort: None,
      controlled: true,
    });
    app.sorted_set_controlled(false);
    assert_eq!(app.delegated_queue_uris(), vec![uri("a")]);
  }

  #[test]
  fn a_phone_queue_entry_goes_before_the_controlled_next_and_the_list_keeps_its_place() {
    let (mut app, rx) = controlled(&["c", "a", "b"], 0);
    starts(&rx);
    see(&mut app, obs("c", 60_000, None));
    app.native_queue.push(track("q"));
    assert_eq!(
      app.delegated_queue_uris(),
      vec![uri("q")],
      "the own queue goes first"
    );
  }

  #[test]
  fn an_older_hand_over_left_in_the_players_queue_is_replaced_not_imported() {
    let (mut app, rx) = controlled(&["c", "a", "b"], 0);
    starts(&rx);
    // Next was pressed: "a" plays, its next is "b", but the player still holds the old "a".
    see(&mut app, obs("c", 60_000, None));
    app.queue_track_started(&uri("c"), false);
    app.flush_user_queue();
    assert!(matches!(rx.try_recv(), Ok(IoEvent::SetUserQueue(uris)) if uris == vec![uri("a")]));
    assert!(app.sorted_transport(MixedTransport::Next));
    see(&mut app, obs("a", 60_000, None));
    app.queue_track_started(&uri("a"), true);
    assert_eq!(app.delegated_queue_uris(), vec![uri("b")]);
    app.queue_push_pending = false;
    app.queue_push_settle_until = None;
    app.queue_manual_count = 1;
    app.queue = Some(QueueState {
      currently_playing: Some(PlayableInfo::Track(track("a"))),
      queue: vec![PlayableInfo::Track(track("a"))],
    });
    app.reconcile_user_queue();
    assert!(
      app.native_queue.is_empty(),
      "nothing is saved as if the user queued it"
    );
    assert!(
      app.queue_push_pending,
      "the right next song is handed again"
    );
  }
}
