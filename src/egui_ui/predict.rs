//! What a click or a song's end will play, shown before the engine says so: the song, its place
//! 0:00, the context and the queue moved on. One [`Layer`] lies between what the engine publishes
//! and what the window draws; the engine's own content is kept beside it and comes back as soon
//! as the prediction ends.
//!
//! A prediction ends when the engine reports the predicted song (after a short [`GRACE`] in which
//! a late report of an older song is still ignored), when it reports a song it has another reason
//! for, when a new error appears, or after [`LIMIT`]. The window only predicts what it knows: the
//! clicked row, the head of the shown queue, the song before in the list that was started. Where
//! the order is unknown the old song stays, dimmed.

use super::link::{Call, Command};
use super::model::{
  local_cover_key, Card, CollectionView, LyricsState, LyricsView, Node, NowPlaying, PartyPhase,
  PlaybackView, Position, QueueView, Repeat, Snapshot,
};
use crate::core::action::Action;
use crate::core::plugin_api::{QueueItemSnapshot, TrackInfo};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long an unconfirmed prediction stands before the engine's own content shows again. Longer
/// than a start takes with slow answers (queued song behind a local one: several requests).
pub const LIMIT: Duration = Duration::from_secs(8);
/// A report of a song heard a moment ago says nothing this long after the press: the player may
/// still hold it and call it playing while the start is under way.
const HELD: Duration = Duration::from_secs(4);
/// How long another song must be reported before it ends a prediction. The engine passes through
/// songs on its way (the player's own next, replaced by the queued one at once).
const PASSING: Duration = Duration::from_millis(500);
/// How long after the confirmation a late report of an older song is still ignored.
pub const GRACE: Duration = Duration::from_secs(2);
/// How long a pressed repeat mode stands against an older report.
const REPEAT_HOLD: Duration = Duration::from_secs(3);
/// The engine's position this close to the end arms the end-of-song prediction.
const END_NEAR_MS: u64 = 1_500;
/// The engine starts a queued song or the list asked for next itself, a moment before the end.
const ENGINE_LEAD: Duration = Duration::from_millis(400);
/// A Previous at or past this place restarts the song (the engine's rule).
const RESTART_MS: u64 = 3_000;
/// Songs remembered for Previous.
const TRAIL: usize = 50;

/// Where a predicted song plays.
#[derive(Debug, Clone, Default)]
struct Context {
  uri: Option<String>,
  label: Option<(String, String)>,
  image: Option<String>,
}

#[derive(Debug, Clone)]
struct Pending {
  /// `None`: the next song is not known; the old one stays, dimmed.
  item: Option<NowPlaying>,
  context: Option<Context>,
  playing: bool,
  position_ms: u64,
  /// The predicted song is the one that already plays, from the start again.
  restart: bool,
  /// Songs a report of which says nothing: the ones before this prediction.
  passed: Vec<NowPlaying>,
  /// The queue as it will be.
  queue: Option<Arc<QueueView>>,
  /// Own queue rows taken: uri and how many of it may still be listed.
  gone: Vec<(String, usize)>,
  /// The engine's error at the press: a new one ends the prediction.
  error: String,
  /// The songs heard before the press: the player may still hold one.
  heard: Vec<NowPlaying>,
  since: Instant,
  confirmed: Option<Instant>,
  /// Another song the engine reports, and since when.
  other: Option<(NowPlaying, Instant)>,
  /// The engine has said playing or paused as predicted; from then on its word is shown.
  agreed: bool,
}

/// The parts of the snapshot the overlay replaces, as the engine published them.
#[derive(Debug, Clone)]
struct Truth {
  playback: Arc<PlaybackView>,
  queue: Arc<QueueView>,
  lyrics: Arc<LyricsView>,
  position: Position,
  stale: bool,
}

impl Truth {
  fn of(snapshot: &Snapshot) -> Truth {
    Truth {
      playback: Arc::clone(&snapshot.playback),
      queue: Arc::clone(&snapshot.queue),
      lyrics: Arc::clone(&snapshot.lyrics),
      position: snapshot.position,
      stale: snapshot.stale.playback,
    }
  }

  fn put(&self, snapshot: &mut Snapshot) {
    snapshot.playback = Arc::clone(&self.playback);
    snapshot.queue = Arc::clone(&self.queue);
    snapshot.lyrics = Arc::clone(&self.lyrics);
    snapshot.position = self.position;
    snapshot.stale.playback = self.stale;
  }
}

#[derive(Debug, Default)]
pub struct Layer {
  /// The engine's content while something is laid over it.
  truth: Option<Truth>,
  /// What was last laid over, to hand out the same `Arc`s while nothing changes.
  shown: Option<Truth>,
  pending: Option<Pending>,
  repeat: Option<(Repeat, Instant)>,
  /// The last songs the engine reported, whatever started them: the player may still hold one.
  heard: Vec<NowPlaying>,
  /// The songs the engine reported, for a Previous.
  trail: Vec<NowPlaying>,
  /// The list the last start from the window plays, in its order.
  order: Vec<NowPlaying>,
  restarted: Option<Instant>,
  shuffle_asked: Option<(bool, Instant)>,
  /// The engine's last place in the song, to tell a jump from playing on.
  placed: Option<(String, u64, Instant)>,
  /// The song a seek was last sent for, and when.
  seeked: Option<(String, Instant)>,
  /// The song whose end was already looked at.
  ended: Option<String>,
  /// The song seen away from its end: only its own place may then say that it ends. A new song is
  /// reported with the old one's place for a moment.
  running: Option<String>,
  /// Songs just sent to the own queue (in front or at the end) that it may not list yet: a Next
  /// pressed right after goes to them.
  added: Vec<(TrackInfo, bool, usize, Instant)>,
  /// What follows the ending song, with the own queue it was read from. Read as its end comes near:
  /// the engine lists the song after next as soon as it has started the next one.
  armed: Option<(String, Vec<TrackInfo>, Start)>,
}

/// Whether two views of a song are the same song (Spotify relinks ids, a file's row and the
/// engine's item may name it differently).
fn same(a: &NowPlaying, b: &NowPlaying) -> bool {
  (a.uri.is_some() && a.uri == b.uri) || (a.title == b.title && a.artists == b.artists)
}

fn key(item: &NowPlaying) -> String {
  item.uri.clone().unwrap_or_else(|| item.title.clone())
}

fn of_track(track: &TrackInfo, image: Option<&str>) -> NowPlaying {
  let file = track.uri.as_deref().and_then(local_cover_key);
  let mut artists = track.artists.clone();
  artists.retain(|artist| !artist.trim().is_empty());
  NowPlaying {
    title: track.name.clone(),
    artists,
    album: track.album.clone(),
    image_url: track
      .image_url
      .clone()
      .or_else(|| image.map(str::to_owned))
      .or(file),
    duration_ms: u32::try_from(track.duration_ms).unwrap_or(u32::MAX),
    uri: track.uri.clone(),
    is_playing: true,
    is_live: false,
    album_id: track.album_id.clone(),
    artist_refs: track.artist_refs.clone(),
  }
}

/// Row `at` of a page as it will play, if it has something to play.
fn of_row(view: &CollectionView, at: usize) -> Option<NowPlaying> {
  let track = view.playable_track(at)?;
  track.uri.as_ref()?;
  Some(of_track(
    &track,
    view.line(at).and_then(|line| line.image_url),
  ))
}

fn pages(view: &Snapshot) -> impl Iterator<Item = &CollectionView> {
  let held = &view.collections;
  [
    &held.playlist,
    &held.album,
    &held.artist,
    &held.liked,
    &held.local,
  ]
  .into_iter()
  .flatten()
  .map(|page| page.as_ref())
  .chain(view.cached.iter().map(|cached| cached.view.as_ref()))
}

fn page_of<'a>(view: &'a Snapshot, context: &str) -> Option<&'a CollectionView> {
  pages(view).find(|page| page.len() > 0 && page.context_uri().as_deref() == Some(context))
}

fn playlist_card<'a>(nodes: &'a [Node], uri: &str) -> Option<&'a Card> {
  nodes.iter().find_map(|node| {
    (node.card.uri == uri)
      .then_some(&node.card)
      .or_else(|| playlist_card(&node.children, uri))
  })
}

fn context_of(view: &Snapshot, uri: Option<String>) -> Context {
  let Some(uri) = uri else {
    return Context::default();
  };
  let page = page_of(view, &uri);
  let library = playlist_card(&view.library.playlists, &uri)
    .map(|card| (card.name.clone(), card.image_url.clone()));
  let name = page
    .map(|page| page.title.clone())
    .filter(|name| !name.is_empty())
    .or_else(|| library.as_ref().map(|(name, _)| name.clone()));
  let kind = uri.split(':').nth(1).unwrap_or_default();
  Context {
    label: name
      .filter(|_| matches!(kind, "playlist" | "album"))
      .map(|name| (kind.to_owned(), name)),
    image: library
      .and_then(|(_, image)| image)
      .or_else(|| page.and_then(|page| page.image_url.clone())),
    uri: Some(uri),
  }
}

/// The sound is elsewhere, or not for this window to decide: a party guest, another device.
fn follows(view: &Snapshot) -> bool {
  let playback = &view.playback;
  let remote = playback.engine.is_none()
    && playback.device.is_some()
    && playback
      .item
      .as_ref()
      .and_then(|item| item.uri.as_deref())
      .is_some_and(|uri| uri.starts_with("spotify:"));
  view.party.phase == PartyPhase::Joined || remote
}

fn count(rows: &[TrackInfo], uri: &str) -> usize {
  rows
    .iter()
    .filter(|row| row.uri.as_deref() == Some(uri))
    .count()
}

fn item_of(track: &TrackInfo) -> QueueItemSnapshot {
  QueueItemSnapshot {
    kind: "track".to_owned(),
    track: Some(track.clone()),
    episode: None,
  }
}

/// The queue after a start of a list at a row: the hand-queued rows stay, then the rows after it.
fn queue_after(shown: &QueueView, coming: &[NowPlaying], view: &Snapshot) -> QueueView {
  let mut queue = shown.clone();
  let manual = queue.manual.min(queue.spotify.items.len());
  queue.spotify.items.truncate(manual);
  queue.origin.clear();
  queue.locals.clear();
  queue.switch = None;
  queue.coming.clear();
  queue.coming_shuffled = false;
  queue
    .spotify
    .items
    .extend(coming.iter().take(50).map(|item| {
      let known = item
        .uri
        .as_deref()
        .and_then(|uri| super::now::playing::known(view, uri));
      item_of(&known.unwrap_or_else(|| TrackInfo {
        generated_name: None,
        uri: item.uri.clone(),
        name: item.title.clone(),
        artists: item.artists.clone(),
        album: item.album.clone(),
        duration_ms: item.duration_ms.into(),
        id: None,
        album_id: item.album_id.clone(),
        artist_refs: item.artist_refs.clone(),
        is_playable: true,
        is_local: false,
        track_number: 0,
        explicit: false,
        image_url: item.image_url.clone(),
        release_date: None,
      }))
    }));
  queue
}

/// What a press starts.
#[derive(Debug, Clone)]
struct Start {
  item: Option<NowPlaying>,
  context: Option<Context>,
  queue: Option<QueueView>,
  gone: Vec<(String, usize)>,
  restart: bool,
}

impl Start {
  fn song(item: Option<NowPlaying>) -> Start {
    Start {
      item,
      context: None,
      queue: None,
      gone: Vec::new(),
      restart: false,
    }
  }
}

impl Layer {
  /// Puts the engine's content back into `snapshot`, keeping the overlay's state: what the
  /// engine's side reads.
  pub fn engine(&self, snapshot: &mut Snapshot) {
    if let Some(truth) = &self.truth {
      truth.put(snapshot);
    }
  }

  /// Runs `change` on the engine's content and lays the prediction over what it left.
  pub fn around(
    &mut self,
    snapshot: &mut Snapshot,
    change: impl FnOnce(&mut Snapshot),
    now: Instant,
  ) {
    self.engine(snapshot);
    self.truth = None;
    change(snapshot);
    self.judge(snapshot, now);
    self.end_of_song(snapshot, now);
    self.lay(snapshot, now);
  }

  /// Ends what has been confirmed, contradicted or has run out; `snapshot` is the engine's.
  fn judge(&mut self, snapshot: &Snapshot, now: Instant) {
    let report = snapshot.playback.item.as_ref();
    if let Some((mode, until)) = self.repeat {
      if snapshot.playback.repeat == mode || now >= until {
        self.repeat = None;
      }
    }
    if let Some(pending) = self.pending.as_mut() {
      let over = match pending.confirmed {
        Some(at) => now.saturating_duration_since(at) >= GRACE,
        None => now.saturating_duration_since(pending.since) >= LIMIT,
      };
      let target = match (&pending.item, report) {
        (Some(item), Some(report)) => same(item, report),
        _ => false,
      };
      let restarted = !pending.restart || {
        let run = now.saturating_duration_since(pending.since).as_millis() as u64;
        snapshot.position.read_at > pending.since && snapshot.position.ms <= run + 2_500
      };
      let held = now.saturating_duration_since(pending.since) < HELD;
      let other = report.is_some_and(|report| {
        !target
          && !pending.passed.iter().any(|passed| same(passed, report))
          && !(held && pending.heard.iter().any(|heard| same(heard, report)))
      });
      // The player pauses another list's song for a moment before the asked one (`queue_hush`).
      let hushed = |report: &NowPlaying| held && pending.playing && !report.is_playing;
      match report.filter(|report| other && !hushed(report)) {
        Some(report) => {
          if !pending
            .other
            .as_ref()
            .is_some_and(|(held, _)| same(held, report))
          {
            pending.other = Some((report.clone(), now));
          }
        }
        None => pending.other = None,
      }
      let contradicted = pending.other.as_ref().is_some_and(|(_, since)| {
        // What follows a song the engine has already said is that song running out.
        let follows = pending.confirmed.is_some()
          && pending
            .queue
            .as_ref()
            .and_then(|queue| queue.expected_next())
            .is_some_and(|next| report.is_some_and(|report| same(&of_track(&next, None), report)));
        follows || now.saturating_duration_since(*since) >= PASSING
      });
      // Only the engine's error proper (a failed request). Its passing notes go wrong for other
      // reasons too (a like that could not be read), and must not bring the old song back.
      let error = &snapshot.status.api_error;
      if over || contradicted || (!error.is_empty() && *error != pending.error) {
        self.pending = None;
      } else if target && restarted {
        pending.confirmed.get_or_insert(now);
        pending.position_ms = snapshot.position.ms;
        pending.agreed |= report.is_some_and(|report| report.is_playing == pending.playing);
      }
    }
    if let Some(report) = report {
      self.heard.retain(|held| !same(held, report));
      self.heard.push(report.clone());
      if self.heard.len() > 6 {
        self.heard.remove(0);
      }
    }
    // The engine's own songs, for a Previous. While a prediction is unconfirmed its reports are
    // old news.
    if let Some(report) = report.filter(|_| self.settled() && !snapshot.stale.playback) {
      let report = match &self.pending {
        Some(Pending {
          item: Some(item), ..
        }) => item,
        _ => report,
      };
      let at = self.trail.len();
      if self.trail.last().is_some_and(|last| same(last, report)) {
      } else if at >= 2 && same(&self.trail[at - 2], report) {
        self.trail.pop();
      } else {
        self.trail.push(report.clone());
        if self.trail.len() > TRAIL {
          self.trail.remove(0);
        }
      }
    }
  }

  /// The song has run to its end: what comes next shows now, the engine follows.
  fn end_of_song(&mut self, snapshot: &Snapshot, now: Instant) {
    if let Some(item) = &snapshot.playback.item {
      let position = snapshot.position;
      // A jump nobody here asked for is not the song playing to its end (a late or wrong report).
      let jumped = self.placed.as_ref().is_some_and(|(song, ms, at)| {
        let played = position.read_at.saturating_duration_since(*at).as_millis() as u64;
        *song == key(item) && position.ms > ms + played + END_NEAR_MS
      }) && self
        .seeked
        .as_ref()
        .is_none_or(|(song, at)| *song != key(item) || now.saturating_duration_since(*at) > LIMIT);
      self.placed = Some((key(item), position.ms, position.read_at));
      if position.ms + END_NEAR_MS < u64::from(item.duration_ms) {
        self.running = Some(key(item));
        self.ended = None;
        self.armed = None;
      } else if jumped {
        self.running = None;
      }
    }
    let Some((end, uri)) = self.song_end(snapshot) else {
      return;
    };
    let playback = &snapshot.playback;
    let Some(item) = playback.item.as_ref() else {
      return;
    };
    // The queue as the window shows it: the engine's may still list a song already started.
    let mut shown = snapshot.clone();
    if let Some(pending) = &self.pending {
      shown.queue = queue_shown(pending, &snapshot.queue);
    }
    let native = &shown.queue.native;
    if self
      .armed
      .as_ref()
      .is_none_or(|(song, queued, _)| *song != uri || !queued.ends_with(native))
    {
      let start = if playback.repeat == Repeat::Track {
        let mut start = Start::song(Some(item.clone()));
        start.restart = true;
        start
      } else {
        self.next(&shown, now)
      };
      self.armed = Some((uri.clone(), native.clone(), start));
    }
    if now < end - self.lead() || self.ended.as_deref() == Some(uri.as_str()) {
      return;
    }
    self.ended = Some(uri);
    if let Some((_, _, start)) = self.armed.take() {
      if start.item.is_some() {
        self.begin(&shown, start, true, now);
      }
    }
  }

  /// How long before the end what follows shows.
  fn lead(&self) -> Duration {
    match &self.armed {
      Some((_, _, start)) if !start.gone.is_empty() || start.context.is_some() => ENGINE_LEAD,
      _ => Duration::ZERO,
    }
  }

  /// When the shown song ends, once the engine's own place in it is close to that.
  fn song_end(&self, snapshot: &Snapshot) -> Option<(Instant, String)> {
    let item = snapshot.playback.item.as_ref()?;
    let duration = u64::from(item.duration_ms);
    let position = snapshot.position;
    let left = duration.checked_sub(position.ms)?;
    (self.settled()
      && self.running.as_deref() == Some(key(item).as_str())
      && item.is_playing
      && !item.is_live
      && !snapshot.stale.playback
      && !follows(snapshot)
      && duration > END_NEAR_MS
      && left <= END_NEAR_MS)
      .then(|| (position.read_at + Duration::from_millis(left), key(item)))
  }

  /// Nothing is predicted that the engine has not reported yet.
  fn settled(&self) -> bool {
    self
      .pending
      .as_ref()
      .is_none_or(|pending| pending.confirmed.is_some())
  }

  /// When the layer next has something to do by itself.
  pub fn due(&self, snapshot: &Snapshot) -> Option<Instant> {
    let pending = self
      .pending
      .as_ref()
      .map(|pending| match pending.confirmed {
        Some(at) => at + GRACE,
        None => pending.since + LIMIT,
      });
    // `snapshot` is what the window shows: the song's end is looked for in the engine's.
    let mut engine = snapshot.clone();
    self.engine(&mut engine);
    let end = self
      .song_end(&engine)
      .filter(|(_, uri)| self.ended.as_deref() != Some(uri.as_str()))
      .map(|(end, _)| end - self.lead());
    [pending, end, self.repeat.map(|(_, until)| until)]
      .into_iter()
      .flatten()
      .min()
  }

  fn lay(&mut self, snapshot: &mut Snapshot, now: Instant) {
    if self.pending.is_none() && self.repeat.is_none() {
      self.shown = None;
      return;
    }
    let truth = Truth::of(snapshot);
    let mut playback = (*truth.playback).clone();
    if let Some((mode, _)) = self.repeat {
      playback.repeat = mode;
    }
    if let Some(pending) = &self.pending {
      match &pending.item {
        None => snapshot.stale.playback = true,
        Some(predicted) => {
          let report = truth.playback.item.as_ref();
          let arrived =
            pending.confirmed.is_some() && report.is_some_and(|report| same(predicted, report));
          let mut item = match report.filter(|_| arrived) {
            Some(report) => {
              let mut item = report.clone();
              if item.image_url.is_none() {
                item.image_url = predicted.image_url.clone();
              }
              item
            }
            None => {
              snapshot.position = Position::held(pending.position_ms, now);
              predicted.clone()
            }
          };
          // A start may pause the player for a moment first (`queue_hush`): not news.
          if !(arrived && pending.agreed) {
            item.is_playing = pending.playing;
          }
          if !arrived {
            playback.liked = item
              .uri
              .as_deref()
              .and_then(|uri| uri.strip_prefix("spotify:track:"))
              .is_some_and(|id| snapshot.liked.contains(id));
          }
          if let Some(context) = &pending.context {
            playback.context_uri = context.uri.clone();
            playback.context_label = context.label.clone();
            playback.context_image_url = context.image.clone();
          }
          let words = (item.title.clone(), item.artists.join(", "));
          if snapshot.lyrics.state != LyricsState::Off
            && snapshot.lyrics.track.as_ref().map(|track| &track.0) != Some(&words.0)
          {
            snapshot.lyrics = Arc::new(LyricsView {
              track: Some(words),
              state: LyricsState::Loading,
              ..LyricsView::default()
            });
          }
          playback.item = Some(item);
          snapshot.stale.playback = false;
        }
      }
      snapshot.queue = queue_shown(pending, &truth.queue);
    }
    snapshot.playback = if playback == *truth.playback {
      Arc::clone(&truth.playback)
    } else {
      Arc::new(playback)
    };
    if let Some(before) = &self.shown {
      if *before.playback == *snapshot.playback {
        snapshot.playback = Arc::clone(&before.playback);
      }
      if *before.queue == *snapshot.queue {
        snapshot.queue = Arc::clone(&before.queue);
      }
      if *before.lyrics == *snapshot.lyrics {
        snapshot.lyrics = Arc::clone(&before.lyrics);
      }
    }
    self.shown = Some(Truth::of(snapshot));
    self.truth = Some(truth);
  }

  /// A new prediction on top of what the window shows (`shown`).
  fn begin(&mut self, shown: &Snapshot, start: Start, playing: bool, now: Instant) {
    // A press whose outcome is unknown, on top of a predicted song: the guess stands.
    if start.item.is_none() {
      if let Some(pending) = &mut self.pending {
        if pending.confirmed.is_none() && pending.item.is_some() {
          pending.since = now;
          return;
        }
      }
    }
    let before = self.pending.take();
    let mut passed = Vec::new();
    let mut gone = Vec::new();
    let mut context = None;
    let mut queue = None;
    if let Some(before) = before {
      // A confirmed one is the engine's now: only its passed songs are still old news.
      if before.confirmed.is_none() {
        gone = before.gone;
        context = before.context;
        queue = before.queue;
      }
      passed = before.passed;
      passed.extend(before.item);
    }
    passed.extend(shown.playback.item.clone());
    passed.extend(self.trail.iter().rev().take(3).cloned());
    for (uri, left) in start.gone {
      gone.retain(|(held, _)| *held != uri);
      gone.push((uri, left));
    }
    let duration = shown.playback.item.as_ref().map(|item| item.duration_ms);
    let position_ms = if start.item.is_some() {
      0
    } else {
      shown.position.at(now, false, duration.unwrap_or_default())
    };
    self.pending = Some(Pending {
      item: start.item,
      context: start.context.or(context),
      playing,
      position_ms,
      restart: start.restart,
      passed,
      queue: start.queue.map(Arc::new).or(queue),
      gone,
      error: shown.status.api_error.clone(),
      heard: self.heard.clone(),
      since: now,
      confirmed: None,
      agreed: false,
      other: None,
    });
  }

  /// What a command of the window will do, predicted from what it shows (`shown`).
  pub fn press(&mut self, shown: &Snapshot, command: &Command, now: Instant) {
    match command {
      Command::Act(action) => self.press_action(shown, action, now),
      Command::Call(call) => self.press_call(shown, call, now),
      _ => {}
    }
  }

  /// [`follows`], asked before the first press: a prediction laid over a playing song file has
  /// no engine of its own and would read as another device.
  fn elsewhere(&self, shown: &Snapshot) -> bool {
    self.pending.is_none() && follows(shown)
  }

  fn playing(&self, shown: &Snapshot) -> bool {
    match &self.pending {
      Some(pending) => pending.playing,
      None => shown
        .playback
        .item
        .as_ref()
        .is_some_and(|item| item.is_playing),
    }
  }

  fn shuffled(&self, shown: &Snapshot, now: Instant) -> bool {
    self
      .shuffle_asked
      .filter(|(_, at)| now.saturating_duration_since(*at) < GRACE)
      .map_or(shown.playback.shuffle, |(on, _)| on)
  }

  /// A list starts at `at` of `order`: the song, its context and the rows after it.
  fn start_list(
    &mut self,
    shown: &Snapshot,
    order: Vec<NowPlaying>,
    at: Option<usize>,
    context: Option<String>,
    now: Instant,
  ) {
    let item = at.and_then(|at| order.get(at).cloned());
    let coming = match at {
      Some(at) if !self.shuffled(shown, now) => order.get(at + 1..).unwrap_or_default(),
      _ => &[],
    };
    let mut start = Start::song(item);
    start.context = Some(context_of(shown, context));
    start.queue = Some(queue_after(&shown.queue, coming, shown));
    self.order = order;
    self.trail.clear();
    self.restarted = None;
    self.begin(shown, start, true, now);
  }

  fn start_uris(
    &mut self,
    shown: &Snapshot,
    uris: &[String],
    offset: usize,
    context: Option<String>,
    now: Instant,
  ) {
    let mut at = None;
    let order: Vec<NowPlaying> = uris
      .iter()
      .enumerate()
      .skip(offset.saturating_sub(1))
      .take(52)
      .filter_map(|(n, uri)| {
        let track = super::now::playing::known(shown, uri)?;
        Some((n, of_track(&track, None)))
      })
      .enumerate()
      .map(|(listed, (n, item))| {
        if n == offset {
          at = Some(listed);
        }
        item
      })
      .collect();
    self.start_list(shown, order, at, context, now);
  }

  fn press_action(&mut self, shown: &Snapshot, action: &Action, now: Instant) {
    match action {
      Action::SetShuffle(on) => self.shuffle_asked = Some((*on, now)),
      Action::TransferPlayback { .. } => {
        self.pending = None;
        self.order.clear();
        self.trail.clear();
      }
      _ if self.elsewhere(shown) => {}
      Action::AddToQueue(uri) => {
        if let Some(track) = super::now::playing::known(shown, uri) {
          self.add(shown, track, false, now);
        }
      }
      Action::QueueTrack(track) => self.add(shown, track.clone(), false, now),
      Action::ClearQueue => self.added.clear(),
      Action::TogglePlayback => {
        if let Some(pending) = self.pending.as_mut() {
          pending.playing = !pending.playing;
        }
      }
      Action::SeekTo(ms) => {
        self.seeked = shown.playback.item.as_ref().map(|item| (key(item), now));
        if let Some(pending) = self.pending.as_mut() {
          pending.position_ms = u64::from(*ms);
          pending.restart = false;
        }
      }
      Action::CycleRepeat => {
        let mode = match shown.playback.repeat {
          Repeat::Off => Repeat::Context,
          Repeat::Context => Repeat::Track,
          Repeat::Track => Repeat::Off,
        };
        self.repeat = Some((mode, now + REPEAT_HOLD));
      }
      Action::NextTrack => {
        if !shown
          .playback
          .item
          .as_ref()
          .is_some_and(|item| item.is_live)
        {
          let start = self.next(shown, now);
          // An add it took is spent; the others stay for the next press.
          if let Some(uri) = start.gone.first().map(|(uri, _)| uri) {
            if let Some(at) = self
              .added
              .iter()
              .position(|a| a.0.uri.as_ref() == Some(uri))
            {
              self.added.remove(at);
            }
          }
          self.restarted = None;
          self.begin(shown, start, true, now);
        }
      }
      Action::PreviousTrack => self.previous(shown, true, now),
      Action::ForcePreviousTrack => self.previous(shown, false, now),
      Action::PlayTrackInContext { context, track } => {
        let found = page_of(shown, context).map(|page| {
          let mut at = None;
          let mut order = Vec::new();
          for row in 0..page.len() {
            if page
              .line(row)
              .is_some_and(|line| line.uri == Some(track.as_str()))
            {
              at.get_or_insert(order.len());
            }
            order.extend(of_row(page, row));
          }
          (order, at)
        });
        let (order, at) = found.unwrap_or_default();
        if at.is_some() {
          self.start_list(shown, order, at, Some(context.clone()), now);
        } else {
          self.start_uris(
            shown,
            std::slice::from_ref(track),
            0,
            Some(context.clone()),
            now,
          );
        }
      }
      Action::PlayUris { uris, offset } => {
        self.start_uris(shown, uris, offset.unwrap_or(0), None, now)
      }
      Action::PlayContext { uri, offset } => {
        let order: Vec<NowPlaying> = page_of(shown, uri)
          .map(|page| {
            (0..page.len())
              .filter_map(|row| of_row(page, row))
              .collect()
          })
          .unwrap_or_default();
        // A shuffled start begins somewhere only the engine knows.
        let at = match offset {
          Some(offset) => Some(*offset),
          None => (!self.shuffled(shown, now)).then_some(0),
        };
        self.start_list(shown, order, at, Some(uri.clone()), now);
      }
      Action::PlayQueueItem { position, .. } => {
        let Some(track) = shown.queue.native.get(*position) else {
          return;
        };
        let mut queue = (*shown.queue).clone();
        let taken: Vec<TrackInfo> = queue.native.drain(..=*position).collect();
        let gone = taken
          .iter()
          .filter_map(|row| row.uri.as_deref())
          .map(|uri| (uri.to_owned(), count(&queue.native, uri)))
          .collect();
        let mut start = Start::song(Some(of_track(track, None)));
        start.gone = gone;
        start.queue = Some(queue);
        self.begin(shown, start, true, now);
      }
      _ => {}
    }
  }

  fn press_call(&mut self, shown: &Snapshot, call: &Call, now: Instant) {
    if self.elsewhere(shown) {
      return;
    }
    match call {
      Call::QueueNext(tracks) => {
        // In this order in front: the last goes in first.
        for track in tracks.iter().rev() {
          self.add(shown, track.clone(), true, now);
        }
      }
      Call::PlaySorted(start) => {
        let order = start
          .tracks
          .iter()
          .map(|track| of_track(track, None))
          .collect();
        self.start_list(shown, order, Some(start.offset), start.context.clone(), now);
      }
      Call::PlayMixed(play) => {
        use crate::core::app::MixedTarget;
        let page = page_of(shown, &play.playlist);
        let row_of = |page: &CollectionView, uri: &str| {
          (0..page.len()).find(|&row| match page.local(row) {
            Some(local) => local.uri == uri,
            None => page.line(row).is_some_and(|line| line.uri == Some(uri)),
          })
        };
        let mut at = None;
        let mut order = Vec::new();
        if let Some(page) = page {
          let rows: Vec<usize> = match &play.order {
            Some(entries) => entries
              .iter()
              .filter_map(|entry| row_of(page, &entry.uri))
              .collect(),
            None => (0..page.len()).collect(),
          };
          let wanted = match &play.target {
            MixedTarget::Entry { uri, position, .. } => position
              .and_then(|at| rows.get(at).copied())
              .or_else(|| row_of(page, uri)),
            MixedTarget::First => None,
          };
          let first = matches!(play.target, MixedTarget::First)
            && !play.shuffle.unwrap_or_else(|| self.shuffled(shown, now));
          for row in rows {
            let Some(item) = of_row(page, row) else {
              continue;
            };
            if Some(row) == wanted || (first && order.is_empty()) {
              at.get_or_insert(order.len());
            }
            order.push(item);
          }
        }
        self.start_list(shown, order, at, Some(play.playlist.clone()), now);
      }
      Call::PlayQueueEntry { uri, index } => {
        let mut queue = (*shown.queue).clone();
        if let Some(at) = super::edit::spotify_entry(&queue, uri, *index) {
          let track = queue.spotify.items[at].track.clone();
          queue.drain_spotify_through(at);
          queue.manual = queue.manual.saturating_sub(at + 1);
          let mut start = Start::song(track.map(|track| of_track(&track, None)));
          start.queue = Some(queue);
          self.begin(shown, start, true, now);
        }
      }
      Call::PlayQueueLocal { entry, uri } => {
        let mut queue = (*shown.queue).clone();
        let listed = queue
          .locals
          .iter()
          .find(|local| local.entry == *entry && local.uri == *uri)
          .map(|local| local.at);
        if let Some(at) = listed {
          let track = queue.spotify.items[at].track.clone();
          queue.drain_spotify_through(at);
          queue.manual = queue.manual.saturating_sub(at + 1);
          let mut start = Start::song(track.map(|track| of_track(&track, None)));
          start.queue = Some(queue);
          self.begin(shown, start, true, now);
        }
      }
      _ => {}
    }
  }

  fn add(&mut self, shown: &Snapshot, track: TrackInfo, front: bool, now: Instant) {
    self
      .added
      .retain(|(_, _, _, at)| now.saturating_duration_since(*at) < GRACE);
    let uri = track.uri.clone().unwrap_or_default();
    // How many of it the queue lists once this one is in.
    let pending = self.added.iter().filter(|a| a.0.uri == track.uri).count();
    let listed = count(&shown.queue.native, &uri) + pending + 1;
    self.added.push((track, front, listed, now));
  }

  /// The shown queue with the adds it does not list yet.
  fn queue_now(&self, shown: &Snapshot, now: Instant) -> QueueView {
    let mut queue = (*shown.queue).clone();
    for (track, front, listed, at) in &self.added {
      let uri = track.uri.as_deref().unwrap_or_default();
      if now.saturating_duration_since(*at) < GRACE && count(&queue.native, uri) < *listed {
        let at = if *front { 0 } else { queue.native.len() };
        queue.native.insert(at, track.clone());
      }
    }
    queue
  }

  /// What a Next plays: the head of the shown queue.
  fn next(&self, shown: &Snapshot, now: Instant) -> Start {
    let mut queue = self.queue_now(shown, now);
    if let Some(track) = queue.native.first().cloned() {
      queue.native.remove(0);
      let mut start = Start::song(Some(of_track(&track, None)));
      if let Some(uri) = &track.uri {
        start.gone = vec![(uri.clone(), count(&queue.native, uri))];
      }
      start.queue = Some(queue);
      return start;
    }
    let listed = queue.len();
    // Under repeat one the queue does not say what a Next goes to: the started list does.
    let by_order = shown.playback.repeat == Repeat::Track
      && !self.shuffled(shown, now)
      && shown
        .playback
        .item
        .as_ref()
        .is_some_and(|item| self.order.iter().any(|held| same(held, item)));
    if let Some(track) = queue.expected_next().filter(|_| !by_order) {
      let item = Some(of_track(&track, None));
      let mut start = Start::song(item);
      if queue.is_coming(0) {
        // The list asked for next starts.
        let (uri, name) = queue.switch.take().unwrap_or_default();
        let coming = std::mem::take(&mut queue.coming);
        queue.manual = 0;
        queue.spotify.items = coming.iter().skip(1).map(item_of).collect();
        queue.origin.clear();
        queue.locals.clear();
        let mut context = context_of(shown, Some(uri.clone()));
        let kind = uri.split(':').nth(1).unwrap_or_default().to_owned();
        context.label.get_or_insert((kind, name));
        start.context = Some(context);
      } else {
        queue.drain_spotify_through(0);
        queue.manual = queue.manual.saturating_sub(1);
      }
      start.queue = Some(queue);
      return start;
    }
    // Nothing listed yet (the engine has not caught up): the started list says it.
    let at = shown
      .playback
      .item
      .as_ref()
      .filter(|_| (listed == 0 || by_order) && !self.shuffled(shown, now))
      .and_then(|item| self.order.iter().position(|held| same(held, item)));
    let at = at.map(|at| {
      if at + 1 == self.order.len() && shown.playback.repeat == Repeat::Context {
        0
      } else {
        at + 1
      }
    });
    Start::song(at.and_then(|at| self.order.get(at).cloned()))
  }

  /// The song before the shown one, where it is known.
  fn before(&self, shown: &Snapshot, now: Instant) -> Option<NowPlaying> {
    let item = shown.playback.item.as_ref()?;
    let trail = || {
      let at = self.trail.iter().rposition(|held| same(held, item))?;
      self.trail.get(at.checked_sub(1)?).cloned()
    };
    if self.shuffled(shown, now) {
      return trail();
    }
    let listed = self.order.iter().position(|held| same(held, item));
    if let Some(at) = listed {
      return at
        .checked_sub(1)
        .and_then(|at| self.order.get(at).cloned())
        .or_else(trail);
    }
    if !self.order.is_empty() {
      // A queued song: what the player steps back to is its own affair.
      return None;
    }
    let page = page_of(shown, shown.playback.context_uri.as_deref()?);
    let rows: Vec<NowPlaying> = page
      .map(|page| {
        (0..page.len())
          .filter_map(|row| of_row(page, row))
          .collect()
      })
      .unwrap_or_default();
    match rows.iter().position(|held| same(held, item)) {
      Some(at) => at.checked_sub(1).and_then(|at| rows.get(at).cloned()),
      None => trail(),
    }
  }

  fn previous(&mut self, shown: &Snapshot, may_restart: bool, now: Instant) {
    let Some(item) = shown.playback.item.clone() else {
      return;
    };
    if item.is_live {
      return;
    }
    let position = shown.position.at(now, item.is_playing, item.duration_ms);
    // The engine counts two quick presses as "back" for a song file only.
    let file = item
      .uri
      .as_deref()
      .is_some_and(|uri| uri.starts_with("file:"));
    let again = file
      && self
        .restarted
        .is_some_and(|at| now.saturating_duration_since(at) < Duration::from_millis(RESTART_MS));
    let playing = self.playing(shown);
    if may_restart && !again && position >= RESTART_MS {
      self.restarted = Some(now);
      let mut start = Start::song(Some(item));
      start.restart = true;
      self.begin(shown, start, playing, now);
      return;
    }
    self.restarted = None;
    let before = self.before(shown, now);
    let mut start = Start::song(before.clone());
    if let Some(before) = before.as_ref().filter(|_| !self.shuffled(shown, now)) {
      // What followed the song stepped back to comes next again.
      match self.order.iter().position(|held| same(held, before)) {
        Some(at) => start.queue = Some(queue_after(&shown.queue, &self.order[at + 1..], shown)),
        None => {
          let mut queue = (*shown.queue).clone();
          let manual = queue.manual.min(queue.spotify.items.len());
          if let Some(track) = super::now::playing::track(shown) {
            queue.spotify.items.insert(manual, item_of(&track));
            queue.origin.clear();
            queue.locals.clear();
            start.queue = Some(queue);
          }
        }
      }
    }
    // The trail steps back with the song.
    if before.is_some() && self.trail.last().is_some_and(|last| same(last, &item)) {
      self.trail.pop();
    }
    self.begin(shown, start, true, now);
  }
}

/// The queue the window draws under `pending`: the own queue as the engine holds it less the rows
/// taken, and the predicted continuation until the engine lists the same one.
fn queue_shown(pending: &Pending, truth: &Arc<QueueView>) -> Arc<QueueView> {
  let Some(predicted) = &pending.queue else {
    return Arc::clone(truth);
  };
  let mut queue = (**truth).clone();
  for (uri, left) in &pending.gone {
    while count(&queue.native, uri) > *left {
      let at = queue
        .native
        .iter()
        .position(|row| row.uri.as_deref() == Some(uri));
      let Some(at) = at else { break };
      queue.native.remove(at);
    }
  }
  let head = |view: &QueueView| {
    let at = view.context_start();
    view.row(at).map(|row| (row.title, row.artists))
  };
  if head(&queue) != head(predicted) || queue.switch != predicted.switch {
    let manual = queue.manual.min(queue.spotify.items.len());
    let held = predicted.manual.min(predicted.spotify.items.len());
    queue.manual = manual.min(held);
    queue.spotify.items = predicted.spotify.items.clone();
    queue.origin = predicted.origin.clone();
    queue.locals = predicted.locals.clone();
    queue.switch = predicted.switch.clone();
    queue.coming = predicted.coming.clone();
    queue.coming_shuffled = predicted.coming_shuffled;
  }
  Arc::new(queue)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn song(name: &str) -> TrackInfo {
    TrackInfo {
      uri: Some(format!("spotify:track:{name}")),
      name: name.to_owned(),
      duration_ms: 180_000,
      ..super::super::demo::track(name, "a", 1)
    }
  }

  /// The engine reports `name` at `ms`, playing.
  fn report(layer: &mut Layer, view: &mut Snapshot, name: &str, ms: u64, now: Instant) {
    let mut item = of_track(&song(name), None);
    item.is_playing = true;
    layer.around(
      view,
      |snapshot| {
        Arc::make_mut(&mut snapshot.playback).item = Some(item);
        snapshot.position = Position::new(ms, now);
      },
      now,
    );
  }

  /// The song `A` plays at 1 s; `B`, `C` and `D` are in the own queue.
  fn playing() -> (Layer, Snapshot, Instant) {
    let (mut layer, mut view, now) = (Layer::default(), Snapshot::default(), Instant::now());
    Arc::make_mut(&mut view.queue).native = vec![song("B"), song("C"), song("D")];
    report(&mut layer, &mut view, "A", 1_000, now);
    (layer, view, now)
  }

  fn press(layer: &mut Layer, view: &mut Snapshot, action: Action, now: Instant) {
    layer.press(view, &Command::Act(Box::new(action)), now);
    layer.around(view, |_| {}, now);
  }

  fn title(view: &Snapshot) -> &str {
    &view.playback.item.as_ref().unwrap().title
  }

  const MS: Duration = Duration::from_millis(1);

  #[test]
  fn a_next_shows_at_once_and_an_old_report_does_not_undo_it() {
    let (mut layer, mut view, now) = playing();
    press(&mut layer, &mut view, Action::NextTrack, now);
    assert_eq!(
      (title(&view), view.position.at(now, true, 180_000)),
      ("B", 0)
    );
    assert_eq!(view.queue.native.len(), 2);
    report(&mut layer, &mut view, "A", 2_000, now + 1000 * MS);
    assert_eq!(title(&view), "B");
  }

  #[test]
  fn a_confirmed_prediction_ignores_a_late_old_report_and_then_ends() {
    let (mut layer, mut view, now) = playing();
    press(&mut layer, &mut view, Action::NextTrack, now);
    report(&mut layer, &mut view, "B", 0, now + 100 * MS);
    report(&mut layer, &mut view, "A", 2_000, now + 200 * MS);
    assert_eq!(title(&view), "B");
    report(&mut layer, &mut view, "B", 3_000, now + 100 * MS + GRACE);
    assert!(layer.pending.is_none());
    assert_eq!(title(&view), "B");
  }

  #[test]
  fn another_song_from_the_engine_ends_a_prediction_once_it_stays() {
    let (mut layer, mut view, now) = playing();
    press(&mut layer, &mut view, Action::NextTrack, now);
    report(&mut layer, &mut view, "X", 0, now + 100 * MS);
    assert_eq!(title(&view), "B");
    report(&mut layer, &mut view, "X", 600, now + 100 * MS + PASSING);
    assert_eq!(title(&view), "X");
  }

  #[test]
  fn a_prediction_the_engine_never_confirms_runs_out() {
    let (mut layer, mut view, now) = playing();
    press(&mut layer, &mut view, Action::NextTrack, now);
    assert_eq!(layer.due(&view), Some(now + LIMIT));
    layer.around(&mut view, |_| {}, now + LIMIT);
    assert_eq!(title(&view), "A");
    assert_eq!(view.queue.native.len(), 3);
  }

  #[test]
  fn a_new_engine_error_ends_a_prediction() {
    let (mut layer, mut view, now) = playing();
    press(&mut layer, &mut view, Action::NextTrack, now);
    let refused = |view: &mut Snapshot| Arc::make_mut(&mut view.status).api_error = "no".into();
    layer.around(&mut view, refused, now + 100 * MS);
    assert_eq!(title(&view), "A");
  }

  #[test]
  fn three_quick_nexts_show_the_third_song() {
    let (mut layer, mut view, now) = playing();
    for press_at in 0..3 {
      press(
        &mut layer,
        &mut view,
        Action::NextTrack,
        now + press_at * MS,
      );
    }
    assert_eq!(title(&view), "D");
    report(&mut layer, &mut view, "B", 0, now + 100 * MS);
    assert_eq!(title(&view), "D");
  }

  #[test]
  fn a_pause_during_a_start_applies_to_the_new_song() {
    let (mut layer, mut view, now) = playing();
    press(&mut layer, &mut view, Action::NextTrack, now);
    press(&mut layer, &mut view, Action::TogglePlayback, now + MS);
    assert_eq!(title(&view), "B");
    assert!(!view.playback.item.as_ref().unwrap().is_playing);
  }

  #[test]
  fn a_previous_late_in_a_song_shows_it_from_the_start() {
    let (mut layer, mut view, now) = playing();
    report(&mut layer, &mut view, "A", 10_000, now);
    press(&mut layer, &mut view, Action::PreviousTrack, now);
    assert_eq!(
      (title(&view), view.position.at(now, true, 180_000)),
      ("A", 0)
    );
  }
}
