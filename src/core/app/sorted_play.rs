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
  /// (Liked Songs, an artist's top tracks, the search page's songs).
  pub context: Option<String>,
  /// The rows that play, in the order shown; each has a Spotify track uri.
  pub tracks: Vec<TrackInfo>,
  /// The row the start begins at.
  pub offset: usize,
  /// The table's sort as Spotify's `sorting.criteria` (a hint for the player only).
  pub sort: Option<String>,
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
  tracks: std::sync::Arc<Vec<TrackInfo>>,
  /// The place in the order of the song that plays (the last list song while a queued one plays).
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
}

/// Everything the sorted session keeps on `App` (private to this file).
#[derive(Debug, Default)]
pub(super) struct SortedState {
  session: Option<Session>,
  /// The session's own start is being dispatched: it does not end the session.
  own_dispatch: bool,
  /// What the Queue tab's preview was last built from: a change bumps the Queue display.
  preview: Option<(usize, usize, bool, Repeat, bool)>,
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

/// Where `uri` is in the order: the first place from `from` on, else the first before it (a list
/// may hold a song twice).
fn find_near(tracks: &[TrackInfo], uri: &str, from: usize) -> Option<usize> {
  let from = from.min(tracks.len());
  tracks[from..]
    .iter()
    .position(|track| uri_of(track) == uri)
    .map(|at| at + from)
    .or_else(|| tracks[..from].iter().position(|track| uri_of(track) == uri))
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
    let pick = target.uri.clone();
    if self.party_guest_pick(pick) {
      return;
    }
    let at = start.offset.min(tracks.len() - 1);
    log::info!("[sorted] start: row {at} of {}", tracks.len());
    let snapshot = crate::infra::media_metadata::raw_playback_snapshot(self);
    self.sorted.session = Some(Session {
      context: start.context,
      sort: start.sort,
      tracks: std::sync::Arc::new(tracks),
      index: at,
      last_uri: None,
      last_remaining: None,
      seq: 0,
      acted_seq: None,
      expect: None,
      on_queued: false,
      shuffle: snapshot.as_ref().is_some_and(|s| s.shuffle),
      repeat: repeat_of(snapshot.as_ref().and_then(|s| s.repeat)),
    });
    self.sorted_start_at(at, false);
  }

  /// The list the window started plays (for the tests and the window's labels).
  #[allow(dead_code)]
  pub fn sorted_order(&self) -> Option<Vec<String>> {
    let session = self.sorted.session.as_ref()?;
    Some(
      session
        .tracks
        .iter()
        .map(|t| uri_of(t).to_owned())
        .collect(),
    )
  }

  /// Starts the row `at` of the session's order: the whole list goes to the player in our order
  /// (a player that follows it needs nothing more), aimed at that row.
  fn sorted_start_at(&mut self, at: usize, keep_switch: bool) {
    let Some(session) = self.sorted.session.as_mut() else {
      return;
    };
    let Some(uri) = session.tracks.get(at).map(|t| uri_of(t).to_owned()) else {
      return;
    };
    let from = session.last_uri.clone();
    session.index = at;
    session.last_uri = Some(uri.clone());
    session.last_remaining = None;
    session.seq += 1;
    session.acted_seq = None;
    session.on_queued = false;
    session.expect = Some((uri, from, Instant::now()));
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
    match context {
      Some(context) => self.start_playback_uris_in_context(context, uris, Some(at), sort),
      None => self.start_playback_uris(uris, Some(at)),
    }
    self.sorted.own_dispatch = false;
    if keep_switch {
      self.context_switch = switch;
    }
    self.sorted_note_preview();
  }

  fn sorted_end(&mut self, why: &str) {
    if self.sorted.session.take().is_some() {
      log::info!("[sorted] the session ends: {why}");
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
    let player_next = uri
      .as_deref()
      .and_then(|current| player_next_of(self.queue.as_ref(), self.queue_manual_count(), current));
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
      if let Some(at) = obs
        .uri
        .as_deref()
        .and_then(|uri| find_near(&session.tracks, uri, session.index))
      {
        session.index = at;
      }
    }
    // A shuffle is the player's own: the session watches where it is and decides nothing.
    if session.shuffle {
      if let Some(uri) = obs.uri.as_deref() {
        if session.last_uri.as_deref() != Some(uri) {
          match find_near(&session.tracks, uri, session.index) {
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
      session.expect = None;
      return;
    }
    if let Some((target, from, at)) = session.expect.clone() {
      match obs.uri.as_deref() {
        Some(uri) if uri == target => session.expect = None,
        // The song before the start, or nothing yet: wait for the start to show.
        None => {}
        Some(uri) if from.as_deref() == Some(uri) => {}
        Some(uri) => {
          // Another song: a place of the list (the player's own doing) is followed; a song the
          // list does not hold is the target as the player relinked it.
          if let Some(found) = find_near(&session.tracks, uri, session.index) {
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
      let len = session.tracks.len();
      // After a queued song the list goes on from its own place, not after it.
      let expected = if first {
        Some(session.index)
      } else {
        next_index(len, session.index, session.repeat == Repeat::All)
      };
      session.on_queued = false;
      let expected_uri = expected.map(|at| uri_of(&session.tracks[at]).to_owned());
      if expected_uri.as_deref() == Some(uri.as_str()) {
        session.index = expected.unwrap_or(session.index);
      } else if let (true, Some(next), false) = (natural, expected, self.context_switch.is_some()) {
        // The player went on to a song that is not next in the list (the boundary was missed):
        // the right one starts at once.
        log::info!("[sorted] fallback: the player went on to another song than the list's next");
        self.sorted_start_at(next, true);
        return;
      } else if let Some(found) = find_near(&session.tracks, &uri, session.index) {
        // A song of the list picked on purpose (a phone, the player's own queue view).
        session.index = found;
      } else {
        self.sorted_end("a song outside the list plays");
        return;
      }
    }
    let Some(session) = self.sorted.session.as_mut() else {
      return;
    };
    session.last_remaining = obs.remaining_ms;
    if !crate::core::mixed_plan::boundary_due(obs.remaining_ms, obs.lead_ms, obs.playing)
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
    let Some(next) = next_index(
      session.tracks.len(),
      session.index,
      session.repeat == Repeat::All,
    ) else {
      return;
    };
    let expected = uri_of(&session.tracks[next]).to_owned();
    if player_follows(obs.player_next.clone(), &expected) {
      return;
    }
    log::info!(
      "[sorted] boundary: the player's next is {:?}, the list's is row {next}: starting it",
      obs.player_next
    );
    self.sorted_start_at(next, true);
  }

  /// Next and Previous while a session runs (shuffle off): the list's neighbour starts, never
  /// the player's. Returns whether the key was handled.
  pub(crate) fn sorted_transport(&mut self, key: MixedTransport) -> bool {
    let position = self
      .song_progress_ms
      .max(u128::from(self.soloist_position_ms().unwrap_or(0)));
    let queue_first = !self.native_queue.is_empty();
    let Some(session) = self.sorted.session.as_ref() else {
      return false;
    };
    if session.shuffle {
      return false;
    }
    let len = session.tracks.len();
    let all = session.repeat == Repeat::All;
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
        log::info!("[sorted] {key:?} pressed: row {at} of the list");
        self.song_progress_ms = 0;
        self.sorted_start_at(at, false);
        true
      }
      None => false,
    }
  }

  /// What plays after the song that plays, from the list ("Next from ..." in the Queue tab):
  /// the rows with their place in the order. `None` when the player's own list is the truth (no
  /// session, shuffle, repeat one).
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn sorted_upcoming(&self, max: usize) -> Option<Vec<(usize, TrackInfo)>> {
    let session = self.sorted.session.as_ref()?;
    if session.shuffle || session.repeat == Repeat::One {
      return None;
    }
    let len = session.tracks.len();
    let mut out = Vec::new();
    let mut at = session.index;
    // A queued song plays now: the list goes on from its own place.
    if session.on_queued {
      out.push((at, session.tracks[at].clone()));
    }
    while out.len() < max {
      match next_index(len, at, session.repeat == Repeat::All) {
        Some(next) if next != session.index => {
          out.push((next, session.tracks[next].clone()));
          at = next;
        }
        _ => break,
      }
    }
    Some(out)
  }

  /// Play now on a row of the Queue tab's preview: the list starts at that place. `entry` is a
  /// hint; the uri is looked up when the list no longer holds it there. Returns whether a start
  /// was made.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn sorted_play_entry(&mut self, entry: usize, uri: &str) -> bool {
    let Some(session) = self.sorted.session.as_ref() else {
      return false;
    };
    let at = Some(entry)
      .filter(|&at| session.tracks.get(at).is_some_and(|t| uri_of(t) == uri))
      .or_else(|| find_near(&session.tracks, uri, session.index));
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
        std::sync::Arc::as_ptr(&s.tracks) as usize,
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
      [0, 1, 2]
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
}
