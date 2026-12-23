use super::*;
use crate::core::mixed_plan::{self as plan, Entry, Kind, Played, Repeat, Step};
use rspotify::model::enums::RepeatState;
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

/// How long before the end of a Spotify song its boundary acts, on top of one tick: the pump, the
/// existence check of the file and the pause of the player take this long to land, and the tick
/// only sees the position every `tick_rate_milliseconds` (250 by default), so the song's last
/// part is seen at a random point of that interval. Measured in code, not on a stopwatch: the
/// window's tick is `behavior.tick_rate_milliseconds`, and the start of a file is one IoEvent
/// through the serial pump plus a blocking existence check.
const LEAD_MS: u64 = 150;
/// A track change this close to the end of the song before it is a natural end (not a jump).
const NATURAL_END_MS: u64 = 1_500;
/// How long a start of ours may take before it is judged failed.
const START_PATIENCE: Duration = Duration::from_secs(10);
/// How long a file may take to decode and start before it is judged failed (a decode takes well
/// under a second; a refused or rejected file leaves silence until this is over).
const FILE_PATIENCE: Duration = Duration::from_secs(6);
/// How long a window start waits for the playlist's order before it falls back to a plain start.
const READ_PATIENCE: Duration = Duration::from_millis(2_500);
/// How long a read may stay unanswered before it counts as lost (its task died): a later read is
/// then asked for again instead of waiting for ever behind `reading`.
const READ_TIMEOUT: Duration = Duration::from_secs(20);
/// How long after an edit of the playlist its order is read again.
const REFRESH_DELAY: Duration = Duration::from_millis(2_500);
/// How many playlists' orders are kept.
const CACHE_MAX: usize = 16;
/// How long a failed read is remembered (nothing is read again for the playlist meanwhile).
const FAILURE_MEMORY: Duration = Duration::from_secs(30);
/// A kept order older than this is read again in the background when its playlist starts.
const STALE_AFTER: Duration = Duration::from_secs(20);
/// Ticks in a row the player must report another context before the session gives up.
const FOREIGN_TICKS: u8 = 3;
/// A Previous press this recently makes a track change the user's, not a natural end.
const MANUAL_GRACE: Duration = Duration::from_secs(4);
/// How long a song our own Back or Next sent the player to may take to show. The songs the player
/// reports meanwhile that the line holds are the steps of quick presses, not new picks; after it
/// the player is believed whatever it plays.
const WALK_PATIENCE: Duration = Duration::from_secs(6);
/// How long a shuffle change waits for the player to report it before the player's own report
/// is taken again (a report that still shows the old state is then the player's answer).
const SHUFFLE_HOLD: Duration = Duration::from_secs(5);
/// A queue head is also started from the playlist's continuation: at most this many uris.
const CONTINUATION_MAX: usize = 50;

/// What a transport key asks of a mixed session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
  Next,
  /// A previous press: a song past 3 seconds restarts, else it steps back.
  Previous,
  /// A previous that always steps back.
  ForcePrevious,
}

/// Where a window start of a mixed playlist begins.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
pub enum Target {
  /// The first playable entry (the Play button of a playlist).
  First,
  /// This entry: its uri as the playlist holds it, the row it was clicked at (a hint for a
  /// playlist that holds the song twice) and, for a local entry, the file.
  Entry {
    uri: String,
    position: Option<usize>,
    file: Option<String>,
  },
}

/// A start the window asks for in a playlist that holds local songs.
#[derive(Debug, Clone, PartialEq)]
pub struct MixedPlay {
  pub playlist: String,
  /// Every entry in the order they are to play; `None` when the window does not hold the whole
  /// playlist (the engine reads it).
  pub order: Option<Vec<Entry>>,
  /// `Some(sort)` when `order` is a sorted or filtered view (`sort` is the table's
  /// `sorting.criteria`), not the playlist's own order.
  pub shown: Option<Option<String>>,
  /// The shuffle state the start is for, when the window knows it before the engine does (a
  /// shuffle press and a Play in one gesture); `None` reads the engine's own.
  pub shuffle: Option<bool>,
  pub target: Target,
}

/// The start as a party guest sends it to the host: the songs as the playlist holds them.
fn party_pick_of(play: &MixedPlay) -> crate::infra::network::sync::PartyPick {
  let (uri, at) = match &play.target {
    Target::First => (None, None),
    Target::Entry { uri, position, .. } => (Some(uri.clone()), *position),
  };
  crate::infra::network::sync::PartyPick {
    uri,
    at,
    list: play
      .order
      .iter()
      .flatten()
      .map(|entry| entry.uri.clone())
      .collect(),
    context: Some(play.playlist.clone()),
    name: None,
  }
}

/// Which side plays now.
#[derive(Debug, Clone, PartialEq)]
enum Phase {
  /// The Spotify player plays the playlist context.
  Spotify,
  /// One of our files plays. `entry` is its place in the order; a queued file has none.
  Local {
    entry: Option<usize>,
    file: String,
    since: Instant,
    confirmed: bool,
    /// The Spotify song that was playing when the file was started (to tell, at the end, whether
    /// the player moved on by itself).
    from_uri: Option<String>,
    /// How many failed local starts had been reported when this file was asked for: a higher
    /// count means this start (or one after it) was refused or could not decode.
    failures: u64,
  },
}

#[derive(Debug)]
struct Session {
  playlist: String,
  order: Arc<Vec<Entry>>,
  /// A sorted or filtered view: its `sorting.criteria`.
  shown: Option<Option<String>>,
  /// The rows of a sorted or filtered view as the table shows them, and which of them each place
  /// of `order` is. A shuffle draws `order` anew from these rows, and off goes back to them.
  ///
  /// Why not the player's shuffle: the player holds the playlist, not the view. A filtered list
  /// went on with songs the filter had hidden, and the Queue tab named others than what played.
  table: Option<(Arc<Vec<Entry>>, Vec<usize>)>,
  /// The songs of that view by uri, for the Queue tab.
  names: std::collections::HashMap<String, TrackInfo>,
  seed: u64,
  /// The last known place in the order (the last context song while a queued song plays).
  index: usize,
  phase: Phase,
  played: HashSet<usize>,
  /// What played, with a cursor on the song that plays: Back and Next walk it in a shuffle.
  line: plan::Line,
  /// A Spotify song our own Back or Next sent the player to, until it shows (or
  /// [`WALK_PATIENCE`] passes): the songs the player reports on the way are not new picks.
  walk: Option<Walk>,
  last_uri: Option<String>,
  last_remaining: Option<u64>,
  /// Counts the Spotify songs seen; a boundary acts once per song.
  seq: u64,
  acted_seq: Option<u64>,
  /// A Spotify start of ours: the uri to wait for before judging track changes again.
  expect: Option<(String, Instant)>,
  /// A queued song that plays now: the context's place stays where it was.
  queued_uri: Option<String>,
  on_queued: bool,
  /// The playlist's one shuffle state: what the button shows while a file plays, and what the
  /// next song is judged by. While a Spotify song plays it follows the player.
  shuffle: bool,
  /// The shuffle state the Spotify player last reported or was told. A file's press differs from
  /// it until the playlist resumes, which then carries the press to the player.
  spotify_shuffle: bool,
  /// A change the player was told and has not reported yet: the value shown meanwhile, so a poll
  /// that still has the old state flips neither the session nor the button back.
  shuffle_hold: Option<(bool, Instant)>,
  repeat: Repeat,
  /// The repeat state the Spotify player last reported: what the player holds while a file plays.
  spotify_repeat: Repeat,
  /// The entry to go on with after the file that plays, when an edit of the playlist removed that
  /// file's own entry (the order was read again while it played).
  resume_at: Option<usize>,
  /// Ticks in a row the player reported a context that is not this playlist.
  foreign_ticks: u8,
  /// The last context the player reported.
  last_context: Option<String>,
  /// When a Previous was last left to the player: its track change is the user's.
  manual_at: Option<Instant>,
  /// Local starts in a row that failed with no file confirmed and no Spotify song of the playlist
  /// playing in between: bounds the walk over broken files (`mixed_failed_out`).
  failed_starts: usize,
  /// The player was given songs with no playlist around them (a queued song after a file): it
  /// has nothing of this playlist to go on with, so the session starts what comes next.
  off_context: bool,
}

/// A Spotify song our own Back or Next sent the player to.
#[derive(Debug, Clone)]
struct Walk {
  uri: String,
  since: Instant,
}

impl Session {
  /// A Spotify song the player reports, or a start that is not a step of ours, joins the line.
  /// While a step of ours is on its way, a song the line already holds is only a stage of it (a
  /// quick second press moves the goal before the player shows the first).
  fn line_arrived(&mut self, item: Played, now: Instant) {
    let on_the_way = self
      .walk
      .as_ref()
      .is_some_and(|walk| now.saturating_duration_since(walk.since) < WALK_PATIENCE);
    if on_the_way && self.line.contains(&item) {
      if matches!(&item, Played::Spotify(uri) if self.walk.as_ref().is_some_and(|w| w.uri == *uri))
      {
        self.walk = None;
      }
      return;
    }
    self.walk = None;
    self.line.arrive(item);
  }

  /// The playlist's shuffle state changes: what lay ahead of the cursor was the old state's
  /// line, so it is forgotten.
  fn set_shuffle(&mut self, on: bool) {
    if self.shuffle != on {
      self.line.cut_ahead();
      self.shuffle = on;
      self.draw();
    }
  }

  /// The next song of a shuffle is rolled at the boundary, or picked by the player. In a sorted
  /// or filtered view it is not: the view's own draw is walked in order.
  fn rolls(&self) -> bool {
    self.shuffle && self.table.is_none()
  }

  /// Lays a sorted or filtered view out for the shuffle state: a random draw with the song that
  /// plays first, or the rows as shown.
  fn draw(&mut self) {
    let Some((table, rows)) = self.table.as_mut() else {
      return;
    };
    let on_entry = match &self.phase {
      Phase::Local { entry, .. } => *entry,
      Phase::Spotify => None,
    };
    let place = on_entry.unwrap_or(self.index);
    let Some(&row) = rows.get(place) else {
      return;
    };
    let mut order: Vec<usize> = (0..table.len()).collect();
    let mut index = row;
    if self.shuffle {
      order.retain(|&other| other != row);
      order = super::sorted_play::shuffled_rows(order, &mut self.seed);
      order.insert(0, row);
      index = 0;
    }
    self.order = Arc::new(order.iter().map(|&at| table[at].clone()).collect());
    *rows = order;
    self.index = index;
    if let Phase::Local { entry, .. } = &mut self.phase {
      *entry = entry.map(|_| index);
    }
    self.played.clear();
    self.line = plan::Line::default();
  }
}

/// The order of one playlist, kept after a session ends so a restart costs no read.
#[derive(Debug)]
struct Orders {
  playlist: String,
  entries: Arc<Vec<Entry>>,
  /// Whether any entry is a playable local song, counted once (the tick asks every time).
  has_local: bool,
  /// When it was read.
  at: Instant,
  /// A read that failed: no entries, remembered for [`FAILURE_MEMORY`] only.
  failed: bool,
  /// A read the service refused for good (403/404): remembered until the library changes or the
  /// playlist is edited, never retried on a timer.
  refused: bool,
}

impl Orders {
  fn new(playlist: String, entries: Arc<Vec<Entry>>) -> Self {
    let has_local = plan::has_local(&entries);
    Self {
      playlist,
      entries,
      has_local,
      at: Instant::now(),
      failed: false,
      refused: false,
    }
  }

  fn failed(playlist: String) -> Self {
    Self {
      failed: true,
      ..Self::new(playlist, Arc::new(Vec::new()))
    }
  }

  fn refused(playlist: String) -> Self {
    Self {
      refused: true,
      ..Self::failed(playlist)
    }
  }

  /// A failure is forgotten after a while (a refusal is not); a read order stays until it is
  /// replaced.
  fn usable(&self) -> bool {
    !self.failed || self.refused || self.at.elapsed() < FAILURE_MEMORY
  }
}

/// A window start waiting for the order to be read.
#[derive(Debug)]
struct Pending {
  play: MixedPlay,
  since: Instant,
}

/// How many boundaries' rolls are drawn ahead.
const ROLLS_AHEAD: usize = 64;

/// The random source of the shuffle's inserts. A script makes a test deterministic.
///
/// Why the rolls are drawn ahead: the boundary decides "a local song here, and which" from two
/// random numbers. The Queue tab shows what will play, so it has to know those numbers before the
/// boundary; a boundary takes the next pair of the queue `ahead`, and the preview reads the same
/// queue, so what is shown is what the boundaries then do. The odds per boundary are untouched:
/// the pair is as random as one drawn at the boundary.
#[derive(Debug)]
struct Dice {
  state: u64,
  script: Vec<f64>,
  /// The `(roll, pick)` pairs of the next boundaries, in order.
  ahead: VecDeque<(f64, f64)>,
  /// How many pairs boundaries have taken: the preview changes with it.
  taken: u64,
}

impl Dice {
  fn seeded() -> Self {
    let nanos = std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .map_or(1, |d| d.as_nanos() as u64);
    Self {
      state: nanos | 1,
      script: Vec::new(),
      ahead: VecDeque::new(),
      taken: 0,
    }
  }

  fn next(&mut self) -> f64 {
    if !self.script.is_empty() {
      return self.script.remove(0);
    }
    // xorshift64*: plenty for a choice of which song comes next.
    self.state ^= self.state >> 12;
    self.state ^= self.state << 25;
    self.state ^= self.state >> 27;
    let value = self.state.wrapping_mul(0x2545_F491_4F6C_DD1D);
    (value >> 11) as f64 / (1u64 << 53) as f64
  }

  fn pair(&mut self) -> (f64, f64) {
    let roll = self.next();
    (roll, self.next())
  }

  /// The pair a boundary uses: a test's script first, then the queue drawn ahead.
  fn take(&mut self) -> (f64, f64) {
    self.taken += 1;
    if self.script.is_empty() {
      if let Some(pair) = self.ahead.pop_front() {
        return pair;
      }
    }
    self.pair()
  }

  /// Draws until `ROLLS_AHEAD` pairs wait (a no-op when they do).
  fn fill(&mut self) {
    while self.ahead.len() < ROLLS_AHEAD {
      let pair = self.pair();
      self.ahead.push_back(pair);
    }
  }
}

/// What the Queue tab's preview was last built from: the preview is rebuilt when this changes,
/// and the tick only compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PreviewKey {
  order: usize,
  index: usize,
  on_file: Option<Option<usize>>,
  on_queued: bool,
  shuffle: bool,
  repeat: Repeat,
  played: usize,
  seq: u64,
  acted: bool,
  taken: u64,
  queued: usize,
  shown: bool,
  /// The line's cursor and length: Back moves what the preview starts with.
  line_at: usize,
  line_len: usize,
}

/// One upcoming song of the playlist's continuation in the Queue tab.
#[derive(Debug, Clone, PartialEq)]
pub enum MixedNext {
  /// The item of Spotify's upcoming list at this index.
  Spotify(usize),
  /// A local song of the playlist: its place in the order, its entry as the playlist holds it
  /// and the file that plays.
  Local {
    entry: usize,
    uri: String,
    file: String,
  },
  /// A Spotify song of a sorted or filtered view that the player's list does not hold there: its
  /// place in the order and the song.
  Named { entry: usize, track: Box<TrackInfo> },
}

/// Everything the mixed playlist keeps on `App` (private; `core/app/mixed_playlist.rs` only).
#[derive(Debug)]
pub(super) struct MixedState {
  /// The runtime has a local library to match entries against. Without one nothing is read.
  library_ready: bool,
  /// The context of the last start sent, if it had one.
  starting: Option<String>,
  /// The orders of the last playlists, the oldest first (at most [`CACHE_MAX`]).
  cache: Vec<Orders>,
  session: Option<Session>,
  /// The playlist the runtime should read now (taken by `mixed_take_read`).
  want_read: Option<String>,
  /// The playlist being read.
  reading: Option<String>,
  /// When that read was asked for, and how many edits had been noted by then: a read that
  /// finishes after a later edit of its playlist is stale and dropped.
  reading_since: Option<Instant>,
  reading_edits: u64,
  /// The last edit's number per playlist (`edit_count` at the time).
  edited: std::collections::HashMap<String, u64>,
  edit_count: u64,
  /// The page's own `decoded_repeat`, kept while a file of the session plays with the session's
  /// repeat laid over it, and put back when the file is gone.
  saved_decoded_repeat: Option<RepeatMode>,
  /// How many local starts failed (refused before the sink was claimed, or not decodable): the
  /// signal that tells a waiting file start it will never play.
  local_failures: u64,
  pending: Option<Pending>,
  /// A playlist was edited: its order is read again once the service has taken the edit in.
  refresh_after: Option<(String, Instant)>,
  /// Set while spotagui itself dispatches a start, so it is not read as the user's start.
  own_dispatch: bool,
  dice: Dice,
  /// What the Queue tab's preview was last built from (`None` with no session).
  preview: Option<PreviewKey>,
  /// What the Spotify player holds now, where a test needs to say.
  #[cfg(test)]
  held_item_for_test: Option<Option<String>>,
  /// How often a test saw the decoded session latched.
  #[cfg(test)]
  latches: u32,
  /// A test says Soloist is the target.
  #[cfg(test)]
  soloist_for_test: bool,
}

impl MixedState {
  fn cached(&self, playlist: &str) -> Option<&Orders> {
    self
      .cache
      .iter()
      .find(|orders| orders.playlist == playlist && orders.usable())
  }

  fn keep(&mut self, orders: Orders) {
    self.cache.retain(|kept| kept.playlist != orders.playlist);
    self.cache.push(orders);
    if self.cache.len() > CACHE_MAX {
      self.cache.remove(0);
    }
  }

  fn forget(&mut self, playlist: &str) {
    self.cache.retain(|kept| kept.playlist != playlist);
  }
}

impl Default for MixedState {
  fn default() -> Self {
    Self {
      library_ready: false,
      starting: None,
      cache: Vec::new(),
      session: None,
      want_read: None,
      reading: None,
      reading_since: None,
      reading_edits: 0,
      edited: std::collections::HashMap::new(),
      edit_count: 0,
      saved_decoded_repeat: None,
      local_failures: 0,
      pending: None,
      refresh_after: None,
      own_dispatch: false,
      dice: Dice::seeded(),
      preview: None,
      #[cfg(test)]
      held_item_for_test: None,
      #[cfg(test)]
      latches: 0,
      #[cfg(test)]
      soloist_for_test: false,
    }
  }
}

/// What the tick reads about playback, so the decisions run on plain values.
#[derive(Debug, Clone, Default)]
pub(super) struct Observation {
  /// Spotify's player (ours: Soloist or the native player) is the owner of the sound.
  pub(super) ours: bool,
  /// The playing item's uri and the playlist context it plays in.
  pub(super) uri: Option<String>,
  pub(super) context: Option<String>,
  pub(super) remaining_ms: Option<u64>,
  pub(super) playing: bool,
  pub(super) shuffle: bool,
  pub(super) repeat: Repeat,
  /// How long before the end a boundary acts.
  pub(super) lead_ms: u64,
  /// The decoded local session, when one exists.
  pub(super) local: Option<LocalObservation>,
  /// The decoded repeat mode (what the bar shows while a file plays).
  pub(super) decoded_repeat: Repeat,
  /// How many local starts have failed so far (`App::local_start_failures`).
  pub(super) local_failures: u64,
  /// Soloist's reported song and the polled one agree (or there is no Soloist report).
  pub(super) agree: bool,
  /// The position came from Soloist's own anchor, not the tick's clock.
  pub(super) position_live: bool,
}

#[derive(Debug, Clone, Default)]
pub(super) struct LocalObservation {
  pub(super) file: Option<String>,
  pub(super) advancing: bool,
  pub(super) finished: bool,
}

/// What the log says about where a decision's numbers came from: whether Soloist's reported song
/// and the polled one agreed, and the position's source (Soloist's own anchor, or the tick's
/// clock, which is the overlay's value).
fn obs_detail(obs: &Observation) -> String {
  format!(
    "soloist and polled song {}, position from the {}",
    if obs.agree { "agree" } else { "differ" },
    if obs.position_live {
      "live anchor"
    } else {
      "overlay clock"
    }
  )
}

fn repeat_of_state(state: RepeatState) -> Repeat {
  match state {
    RepeatState::Off => Repeat::Off,
    RepeatState::Context => Repeat::All,
    RepeatState::Track => Repeat::One,
  }
}

fn repeat_of_mode(mode: RepeatMode) -> Repeat {
  match mode {
    RepeatMode::Off => Repeat::Off,
    RepeatMode::Context => Repeat::All,
    RepeatMode::Track => Repeat::One,
  }
}

#[cfg(feature = "soloist")]
fn repeat_state_of(repeat: Repeat) -> RepeatState {
  match repeat {
    Repeat::Off => RepeatState::Off,
    Repeat::All => RepeatState::Context,
    Repeat::One => RepeatState::Track,
  }
}

fn mode_of_repeat(repeat: Repeat) -> RepeatMode {
  match repeat {
    Repeat::Off => RepeatMode::Off,
    Repeat::All => RepeatMode::Context,
    Repeat::One => RepeatMode::Track,
  }
}

/// A playlist that mixes Spotify songs with local files, played in its order.
///
/// Spotify's player keeps playing the real playlist context (it skips the local entries by
/// itself); spotagui only knows the playlist's order and inserts the local files: it starts the
/// file just before the Spotify song before it ends (or right after, when the player stepped over
/// it), and starts the playlist again at the right song when the file ends. Decisions are the pure
/// functions of `core/mixed_plan.rs`; the tick feeds them an [`Observation`].
///
/// Why watch and insert, and not an own list of songs for the player: an own list would replace
/// Spotify's queue view, its shuffle, its repeat and what other devices show of the context, and
/// would have to copy every playlist edit. Why on `App` and not in the runtime (as the Smart DJ
/// is): Next and Previous also come from MPRIS and other paths that only pass `App` methods or
/// IoEvents.
///
/// Why: "having them in a playlist with not local songs is still broken. it does not just play the
/// next song in the playlist, and if i play a not localsong and the next is a local song it just
/// skips to te next not local song" (user).
impl App {
  /// The runtime has (or no longer has) a local library the entries can match against. A change
  /// forgets every known order (the files an entry matches may differ now) and refreshes the
  /// playlist of a running session.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn mixed_set_library(&mut self, ready: bool) {
    self.mixed.library_ready = ready;
    self.mixed.cache.clear();
    if !ready {
      // No library to match against (the feature or "Play local songs" went off, or the folder
      // is gone): nothing waits for an order, no session runs, nothing is asked for.
      self.mixed.pending = None;
      self.mixed.want_read = None;
      self.mixed.refresh_after = None;
      // A file the session was playing is stopped with it (`mixed_end` releases the sink).
      self.mixed_end("no local library");
    }
    if let Some(session) = self.mixed.session.as_ref() {
      if ready && session.shown.is_none() {
        self.mixed.want_read = Some(session.playlist.clone());
      }
    }
  }

  /// The playlist was edited (an add, a removal, a move): its known order is stale, and the one
  /// of a running session is read again a moment later (the service takes an edit in
  /// asynchronously, and a read right away would still show the old list).
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn mixed_playlist_edited(&mut self, playlist: &str) {
    self.mixed.forget(playlist);
    if self.mixed.library_ready {
      // A read that started before this edit may still be on its way: its answer is stale.
      self.mixed.edit_count += 1;
      self
        .mixed
        .edited
        .insert(playlist.to_owned(), self.mixed.edit_count);
      self.mixed.refresh_after = Some((playlist.to_owned(), Instant::now() + REFRESH_DELAY));
    }
  }

  /// The playlist the runtime should read the order of now, once.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn mixed_take_read(&mut self) -> Option<String> {
    if self.mixed_reading() {
      return None;
    }
    let playlist = self.mixed.want_read.take()?;
    self.mixed.reading = Some(playlist.clone());
    self.mixed.reading_since = Some(Instant::now());
    self.mixed.reading_edits = self.mixed.edit_count;
    log::info!("[mixed] order requested");
    Some(playlist)
  }

  /// Whether a read is on its way. One that never reports (its task died) stops counting after
  /// [`READ_TIMEOUT`], so it cannot hold every later read back.
  fn mixed_reading(&self) -> bool {
    self.mixed.reading.is_some()
      && self
        .mixed
        .reading_since
        .is_none_or(|at| at.elapsed() < READ_TIMEOUT)
  }

  fn mixed_read_done(&mut self, playlist: &str) {
    if self.mixed.reading.as_deref() == Some(playlist) {
      self.mixed.reading = None;
      self.mixed.reading_since = None;
    }
  }

  /// The service refused the read of `playlist` for good (403 or 404): remembered until the
  /// library changes or the playlist is edited, not asked again on a timer.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn mixed_order_refused(&mut self, playlist: String) {
    self.mixed_read_done(&playlist);
    log::info!("[mixed] order refused for good, not asked again until an edit");
    self.mixed.keep(Orders::refused(playlist.clone()));
    if let Some(pending) = self.mixed.pending.take_if(|p| p.play.playlist == playlist) {
      self.mixed_plain_start(&pending.play);
    }
  }

  /// The runtime read `playlist` and resolved its local entries (`None`: it could not be read,
  /// asked again after [`FAILURE_MEMORY`]).
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn mixed_order_read(&mut self, playlist: String, entries: Option<Vec<Entry>>) {
    self.mixed_read_done(&playlist);
    // An edit after the read began: what it saw is out of date (the edit also forgot the order).
    if entries.is_some()
      && self
        .mixed
        .edited
        .get(&playlist)
        .is_some_and(|&edit| edit > self.mixed.reading_edits)
    {
      log::info!("[mixed] order read dropped: the playlist was edited meanwhile");
      if self
        .mixed
        .pending
        .as_ref()
        .is_some_and(|p| p.play.playlist == playlist)
      {
        self.mixed.want_read = Some(playlist);
      }
      return;
    }
    let Some(entries) = entries else {
      log::info!("[mixed] order not read, falling back to a plain start where one waits");
      self.mixed_read_failed(&playlist);
      return;
    };
    let locals = entries.iter().filter(|e| e.is_local()).count();
    let skipped = entries.iter().filter(|e| e.kind == Kind::Skip).count();
    log::info!(
      "[mixed] adopted: {} entries, {locals} local, {skipped} unplayable",
      entries.len()
    );
    let entries = Arc::new(entries);
    self
      .mixed
      .keep(Orders::new(playlist.clone(), Arc::clone(&entries)));
    // A running session on this playlist takes the fresh order, keeping its place: every place it
    // stored is in the old numbering and goes through the song it names.
    if let Some(session) = self.mixed.session.as_mut() {
      if session.playlist == playlist && session.shown.is_none() {
        Self::mixed_renumber(session, Arc::clone(&entries));
      }
    }
    if let Some(pending) = self.mixed.pending.take_if(|p| p.play.playlist == playlist) {
      let mut play = pending.play;
      play.order = Some((*entries).clone());
      // The order was just read: nothing to refresh behind this start.
      self.mixed_play_inner(play, false);
    }
  }

  /// Moves a session onto a new order of its playlist (an edit, a rescan, a refresh).
  fn mixed_renumber(session: &mut Session, new: Arc<Vec<Entry>>) {
    let old = Arc::clone(&session.order);
    let last = new.len().saturating_sub(1);
    let found = plan::relocate(&old, &new, session.index);
    let after = plan::relocate_after(&old, &new, session.index);
    match &mut session.phase {
      Phase::Local {
        entry: Some(entry), ..
      } => {
        // A file plays: its own entry may have been removed, then what followed it is next.
        match plan::relocate(&old, &new, *entry) {
          Some(place) => {
            *entry = place;
            session.index = place;
          }
          None => {
            let next = plan::relocate_after(&old, &new, *entry);
            session.resume_at = next;
            session.index = next.unwrap_or(last);
            if let Phase::Local { entry, .. } = &mut session.phase {
              *entry = None;
            }
          }
        }
      }
      _ => {
        session.index = found.or(after).unwrap_or(last).min(last);
      }
    }
    session.played = session
      .played
      .iter()
      .filter_map(|&at| plan::relocate(&old, &new, at))
      .collect();
    // A song removed by the edit leaves the line; the cursor stays on its song.
    session.line.remap(|played| match played {
      Played::Local(at) => plan::relocate(&old, &new, *at).map(Played::Local),
      Played::Spotify(uri) => plan::find_from(&new, uri, 0).map(|_| played.clone()),
    });
    session.order = new;
  }

  /// A read failed: a waiting start goes ahead plainly, and nothing is read again for this
  /// playlist for [`FAILURE_MEMORY`] (an edit or a library change also lifts it).
  fn mixed_read_failed(&mut self, playlist: &str) {
    self.mixed.keep(Orders::failed(playlist.to_owned()));
    if let Some(pending) = self.mixed.pending.take_if(|p| p.play.playlist == playlist) {
      self.mixed_plain_start(&pending.play);
    }
  }

  /// The window asks to play a playlist that holds local songs, from `play.target`.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn mixed_play(&mut self, play: MixedPlay) {
    if self.party_session().is_some() && self.party_guest_pick(party_pick_of(&play)) {
      return;
    }
    self.mixed_play_inner(play, true);
  }

  /// `refresh`: read the order again behind the start when it came from the window's page or from
  /// a kept order that may be out of date (never delaying the start).
  fn mixed_play_inner(&mut self, play: MixedPlay, refresh: bool) {
    if !self.mixed_active() {
      // No library to match against, or the engine is not Soloist: nothing waits and nothing is
      // read. A click on a local row has nothing to play it with.
      self.mixed.pending = None;
      if let Target::Entry { file: Some(_), .. } = &play.target {
        let message = if self.mixed.library_ready {
          "Local songs in a playlist play with Soloist only"
        } else {
          "Local songs in a playlist are off (Preferences, Local files)"
        };
        self.set_status_message(message.to_owned(), 4);
        return;
      }
      self.mixed_plain_start(&play);
      return;
    }
    let mut stale = false;
    let order: Option<Arc<Vec<Entry>>> = match (&play.order, play.shown.is_some()) {
      (Some(order), shown) => {
        let order = Arc::new(order.clone());
        if !shown {
          self
            .mixed
            .keep(Orders::new(play.playlist.clone(), Arc::clone(&order)));
        }
        // The page may show a list from the disk cache: read it once in the background.
        stale = !shown;
        Some(order)
      }
      (None, _) => self.mixed.cached(&play.playlist).map(|c| {
        stale = c.at.elapsed() > STALE_AFTER;
        Arc::clone(&c.entries)
      }),
    };
    if refresh && stale && self.mixed.library_ready && !self.mixed_reading() {
      self.mixed.want_read = Some(play.playlist.clone());
    }
    let Some(order) = order else {
      // The order is not known: the runtime reads it, and the start waits for it.
      log::info!("[mixed] start waits for the order");
      self.mixed.want_read = Some(play.playlist.clone());
      self.mixed.pending = Some(Pending {
        play,
        since: Instant::now(),
      });
      return;
    };
    if !plan::has_local(&order) {
      // Nothing local to insert: the start is the plain one and nothing is kept.
      self.mixed_end("no local song in the playlist");
      self.mixed_plain_start(&play);
      return;
    }
    let start = match &play.target {
      Target::First => plan::first_playable(&order),
      Target::Entry { uri, position, .. } => position
        .filter(|&at| {
          order
            .get(at)
            .is_some_and(|e| &e.uri == uri && e.is_playable())
        })
        .or_else(|| {
          order
            .iter()
            .position(|entry| &entry.uri == uri && entry.is_playable())
        }),
    };
    let Some(start) = start else {
      self.mixed_plain_start(&play);
      return;
    };
    // The queued files stay: the session that starts now carries them to its next boundary.
    self.mixed_finish("a new start", true, true);
    // The window's start is the user's own: it drops a pending context switch like any start.
    self.cancel_context_switch();
    let shuffle = play.shuffle.unwrap_or_else(|| self.mixed_shuffle_now());
    let repeat = self.mixed_repeat_now();
    // A shuffle the window passes is one it pressed in the same gesture: the player was told.
    let player_shuffle = play.shuffle.unwrap_or_else(|| {
      crate::infra::media_metadata::raw_playback_snapshot(self)
        .map_or(self.runtime_state.shuffle_enabled, |s| s.shuffle)
    });
    let shown = play.shown.is_some();
    let mut seed = self.sorted_seed();
    let mut start = start;
    if shown && shuffle && play.target == Target::First {
      let rows = (0..order.len()).filter(|&at| order[at].is_playable());
      start = super::sorted_play::shuffled_rows(rows.collect(), &mut seed)[0];
    }
    let mut session = Session {
      playlist: play.playlist.clone(),
      order: Arc::clone(&order),
      shown: play.shown.clone(),
      table: shown.then(|| (Arc::clone(&order), (0..order.len()).collect())),
      names: if shown {
        self.mixed_names(&order)
      } else {
        std::collections::HashMap::new()
      },
      seed,
      index: start,
      phase: Phase::Spotify,
      played: HashSet::new(),
      line: plan::Line::default(),
      walk: None,
      last_uri: None,
      last_remaining: None,
      seq: 0,
      acted_seq: None,
      expect: None,
      queued_uri: None,
      on_queued: false,
      shuffle,
      spotify_shuffle: player_shuffle,
      shuffle_hold: None,
      repeat,
      spotify_repeat: repeat,
      resume_at: None,
      foreign_ticks: 0,
      last_context: None,
      manual_at: None,
      failed_starts: 0,
      off_context: false,
    };
    if shuffle {
      session.draw();
      start = session.index;
    }
    let order = Arc::clone(&session.order);
    // A whole-playlist start with shuffle on begins at a random song: nothing to aim at, and no
    // local song comes first.
    let aimed = shown || !(matches!(play.target, Target::First) && shuffle);
    let local_start = aimed && order[start].is_local();
    log::info!(
      "[mixed] start: entry {start} of {}, {}",
      order.len(),
      if local_start { "local" } else { "spotify" }
    );
    self.mixed.session = Some(session);
    if local_start {
      self.mixed_start_local(Some(start), None, "start");
    } else if aimed {
      self.mixed_resume_context(start);
    } else {
      self.mixed.own_dispatch = true;
      self.start_playback_context(play.playlist.clone(), None);
      self.mixed.own_dispatch = false;
    }
  }

  /// The songs of `order` the open table can name.
  fn mixed_names(&self, order: &[Entry]) -> std::collections::HashMap<String, TrackInfo> {
    let wanted: HashSet<&str> = order.iter().map(|entry| entry.uri.as_str()).collect();
    let tracks = self.track_table.tracks.iter();
    tracks
      .filter_map(|track| Some((track.uri.clone()?, track)))
      .filter(|(uri, _)| wanted.contains(uri.as_str()))
      .map(|(uri, track)| (uri, track.clone()))
      .collect()
  }

  /// A sorted or filtered view with no local song to insert: its Spotify songs play as a sorted
  /// list, the button from the first (a random one in a shuffle), a row from that row.
  fn mixed_plain_shown(&mut self, play: &MixedPlay, sort: &Option<String>, order: &[Entry]) {
    let spotify = |entries: &[Entry]| -> Vec<String> {
      let entries = entries.iter().filter(|e| e.kind == Kind::Spotify);
      entries.map(|e| e.uri.clone()).collect()
    };
    let uris = spotify(order);
    let offset = match &play.target {
      Target::First => {
        let shuffle = play.shuffle.unwrap_or_else(|| self.mixed_shuffle_now());
        let rows = (0..uris.len()).collect();
        let mut seed = self.sorted_seed();
        let drawn = super::sorted_play::shuffled_rows(rows, &mut seed);
        drawn.first().copied().filter(|_| shuffle).unwrap_or(0)
      }
      Target::Entry { uri, position, .. } => position
        .filter(|&at| order.get(at).is_some_and(|e| &e.uri == uri))
        .map(|at| spotify(&order[..at]).len())
        .or_else(|| uris.iter().position(|u| u == uri))
        .unwrap_or(0),
    };
    let names = self.mixed_names(order);
    let table = self.track_table.tracks.iter();
    // The player knows a sort of the playlist, never a filter: that one is ours to keep.
    let filtered = uris.len() < table.filter(|track| track.uri.is_some()).count();
    self.sorted_play(SortedStart {
      context: Some(play.playlist.clone()),
      tracks: uris
        .iter()
        .map(|uri| {
          let named = names.get(uri).cloned();
          named.unwrap_or_else(|| super::party_list::unnamed_track(uri))
        })
        .collect(),
      offset,
      sort: sort.clone(),
      controlled: filtered,
    });
  }

  /// A start with no mixed session: what the window would have sent before.
  fn mixed_plain_start(&mut self, play: &MixedPlay) {
    // A plain start is a start of something else: an older session is over.
    self.mixed_end("a plain start");
    if let (Some(sort), Some(order), Target::First | Target::Entry { file: None, .. }) =
      (&play.shown, &play.order, &play.target)
    {
      self.mixed_plain_shown(play, sort, order);
      return;
    }
    self.mixed.own_dispatch = true;
    match &play.target {
      Target::First => self.start_playback_context(play.playlist.clone(), None),
      Target::Entry { uri, file, .. } => {
        if let Some(file) = file {
          self.start_playback_uris(vec![file.clone()], Some(0));
        } else if uri.starts_with("spotify:track:") || uri.starts_with("spotify:episode:") {
          self.start_playback_track_in_context(play.playlist.clone(), uri.clone());
        }
      }
    }
    self.mixed.own_dispatch = false;
  }

  /// The playlist a mixed session plays from, while one does (for the window's labels).
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn mixed_context(&self) -> Option<&str> {
    self.mixed.session.as_ref().map(|s| s.playlist.as_str())
  }

  /// While a mixed session plays a Spotify song (a file just ended or was dropped): the song it
  /// goes to, when it knows it (`expect`, or the step of ours in `walk`); `Some(None)` when the
  /// player picks it (a shuffle resume). `None` with no session or while a file plays. The
  /// window holds the local song on screen until the player reports another one.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn mixed_target(&self) -> Option<Option<String>> {
    let session = self.mixed.session.as_ref()?;
    if !matches!(session.phase, Phase::Spotify) {
      return None;
    }
    Some(
      session
        .expect
        .as_ref()
        .map(|(uri, _)| uri.clone())
        .or_else(|| session.walk.as_ref().map(|walk| walk.uri.clone())),
    )
  }

  /// Whether mixed playlists can run at all: a local library exists and Soloist is the engine.
  /// With either missing every hook is a no-op, nothing is read and no start waits.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn mixed_library_ready(&self) -> bool {
    self.mixed_active()
  }

  /// Whether the engine already knows `playlist` holds a playable local song: only then does a
  /// whole-playlist Play go through the session (its first entry may be a file the player would
  /// skip). A playlist whose order is unknown starts plainly at once and the tick adopts the
  /// session when the order arrives; the cost is that a *first* entry that is a local song is
  /// then skipped (the player starts at the first Spotify song).
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn mixed_known_with_local(&self, playlist: &str) -> bool {
    self.mixed_active() && self.mixed.cached(playlist).is_some_and(|c| c.has_local)
  }

  /// The order of `playlist` is known and holds no local song (a start needs no session).
  #[allow(dead_code)]
  pub fn mixed_known_without_local(&self, playlist: &str) -> bool {
    self.mixed.cached(playlist).is_some_and(|c| !c.has_local)
  }

  fn mixed_active(&self) -> bool {
    self.mixed.library_ready && self.mixed_engine_selected()
  }

  /// Soloist is the engine the settings name and it runs. Stable while a file plays (unlike
  /// `soloist_is_target`, which needs the Spotify side to own the sound).
  fn mixed_engine_selected(&self) -> bool {
    #[cfg(test)]
    if self.mixed.soloist_for_test {
      return true;
    }
    #[cfg(feature = "soloist")]
    {
      self.soloist_link.is_some() && self.soloist_engine_selected()
    }
    #[cfg(not(feature = "soloist"))]
    {
      false
    }
  }

  /// The session ends. Every end releases a file that holds the sink (the session's own file,
  /// playing, latched or finished), so no caller can leave silence behind by forgetting to; what
  /// plays next is the caller's decision (see the callers).
  fn mixed_end(&mut self, why: &str) {
    self.mixed_finish(why, true, false);
  }

  /// A party guest follows its host: its own playlist session (and a start that waits for its
  /// order) ends, so no file of its own starts at a song change of the host's.
  pub(super) fn mixed_end_for_party(&mut self) {
    self.mixed.pending = None;
    self.mixed_end("a party guest follows its host");
  }

  /// `release_sink`: take the decoded session of the file down. False only where the file's
  /// session is already gone and the claim is meant to stay (a user's stop). `keep_queue`: a new
  /// session follows at once, so queued files wait for it instead of being dropped.
  fn mixed_finish(&mut self, why: &str, release_sink: bool, keep_queue: bool) {
    self.mixed_carry_at_end();
    let Some(session) = self.mixed.session.take() else {
      return;
    };
    log::info!("[mixed] session ended: {why}");
    if release_sink && matches!(session.phase, Phase::Local { .. }) {
      self.mixed_drop_local();
    }
    self.mixed_restore_decoded_repeat();
    if !keep_queue {
      self.mixed_drop_orphan_files();
    }
  }

  /// The Local files page's own repeat mode, put back when no file of the session plays.
  fn mixed_restore_decoded_repeat(&mut self) {
    if let Some(mode) = self.mixed.saved_decoded_repeat.take() {
      self.decoded_repeat = mode;
    }
  }

  /// A local start failed (refused before the sink was claimed, or not decodable): a file of the
  /// session that waits for it stops waiting.
  #[cfg_attr(not(feature = "local-files"), allow(dead_code))]
  pub(crate) fn mixed_note_local_start_failed(&mut self) {
    self.mixed.local_failures += 1;
  }

  /// Takes the first entry of the own queue out (a file the session starts) and tells the Queue
  /// tab.
  fn mixed_pop_queued_file(&mut self) -> Option<String> {
    if self.native_queue.is_empty() {
      return None;
    }
    let uri = self.native_queue.remove(0).uri;
    self.queue_push_pending = true;
    self
      .plugin_data_generations
      .bump(crate::core::app::PluginDataKind::Queue);
    self.display_revisions.bump(DisplayDomain::Queue);
    uri
  }

  /// Soloist's own player is the Spotify side that plays now (a Spotify device of ours).
  fn mixed_soloist_plays(&self) -> bool {
    #[cfg(test)]
    if self.mixed.soloist_for_test {
      return true;
    }
    self.soloist_is_target()
  }

  /// Queued files the session would have started are left at the front of the own queue when it
  /// ends for good. Under Soloist they can no longer play: only a session starts a file (at a
  /// boundary), `queue_track` accepts a file only while one runs, and Spotify songs queued
  /// behind a file would wait for ever (the hand-over stops at the first non-Spotify entry). So
  /// they are dropped, with a plain message. They are kept when the session ends into a new one
  /// (`mixed_finish` with `keep_queue`), and under any other engine (the own queue plays files
  /// itself there). Why dropped and not played at the next boundary: without a session nothing
  /// watches boundaries, and a second watcher for one queued file is not worth building.
  fn mixed_drop_orphan_files(&mut self) {
    if !self.mixed_engine_selected() {
      return;
    }
    let before = self.native_queue.len();
    while self
      .native_queue
      .first()
      .and_then(|track| track.uri.as_deref())
      .is_some_and(|uri| uri.starts_with("file:"))
    {
      self.native_queue.remove(0);
    }
    if self.native_queue.len() != before {
      log::info!("[mixed] queued files dropped when the session ended");
      self.queue_push_pending = true;
      self
        .plugin_data_generations
        .bump(crate::core::app::PluginDataKind::Queue);
      self.display_revisions.bump(DisplayDomain::Queue);
      self.set_status_message(
        "Queued local songs were removed: the playlist that played them is no longer playing"
          .to_owned(),
        6,
      );
    }
  }

  /// Has the order of `playlist` read now, for a start that comes later (a context switch): read
  /// at the start itself, the list before it would play on meanwhile.
  pub(super) fn mixed_prefetch_order(&mut self, playlist: &str) {
    if playlist.starts_with("spotify:playlist:")
      && self.mixed_active()
      && self.mixed.cached(playlist).is_none()
      && !self.mixed_reading()
      && self.mixed.want_read.is_none()
    {
      self.mixed.want_read = Some(playlist.to_owned());
    }
  }

  /// Whether `playlist`'s order is known to hold local songs that this engine would insert.
  pub(super) fn mixed_knows_local(&self, playlist: &str) -> bool {
    self.mixed_active()
      && self
        .mixed
        .cached(playlist)
        .is_some_and(|order| order.has_local)
  }

  /// The shuffle state the next song is judged by.
  pub(super) fn mixed_shuffle_now(&self) -> bool {
    crate::infra::media_metadata::tracking_playback_snapshot(self)
      .map_or(self.runtime_state.shuffle_enabled, |s| s.shuffle)
  }

  fn mixed_repeat_now(&self) -> Repeat {
    crate::infra::media_metadata::tracking_playback_snapshot(self)
      .and_then(|s| s.repeat)
      .map_or(Repeat::Off, repeat_of_state)
  }

  /// Called by `dispatch` for every event: a start that is not ours ends the session.
  pub(super) fn mixed_note_dispatch(&mut self, event: &IoEvent) {
    // A shuffle change sent to the player is the playlist's change.
    if let IoEvent::Shuffle(on) | IoEvent::ToggleNativeShuffleSession(on) = event {
      self.mixed_note_shuffle(*on);
      return;
    }
    if let IoEvent::StartPlayback(context, uris, _) = event {
      if context.is_some() || uris.is_some() {
        self.mixed.starting.clone_from(context);
      }
    }
    if self.mixed.session.is_none() && self.mixed.pending.is_none() {
      return;
    }
    if self.mixed.own_dispatch {
      let off_context = match event {
        IoEvent::StartPlayback(Some(_), _, _) => Some(false),
        IoEvent::StartPlayback(None, Some(uris), _)
          if uris.first().is_some_and(|uri| uri.starts_with("spotify:")) =>
        {
          Some(self.ordered_start_context(uris).is_none())
        }
        // A file leaves the player where it was.
        _ => None,
      };
      if let (Some(off), Some(session)) = (off_context, self.mixed.session.as_mut()) {
        session.off_context = off;
      }
      return;
    }
    let why = match event {
      IoEvent::StartPlayback(context, uris, _) if context.is_some() || uris.is_some() => {
        "another start"
      }
      IoEvent::ResumeSpotifyContext(..) => "another start",
      IoEvent::TransferPlaybackToDevice(..) => "device change",
      _ => return,
    };
    self.mixed.pending = None;
    self.mixed_end(why);
  }

  /// The driver saw the own queue's head start (a queued song plays now): the context's place
  /// stays where it was while it plays.
  pub(super) fn mixed_note_queued_start(&mut self, uri: &str) {
    if let Some(session) = self.mixed.session.as_mut() {
      session.queued_uri = Some(uri.to_owned());
    }
  }

  /// Runs on every tick, before the decoded sources' auto-advance.
  pub fn mixed_tick(&mut self) {
    let waiting = self.mixed.pending.as_ref().map(|p| p.since);
    if let Some(since) = waiting {
      if since.elapsed() > READ_PATIENCE {
        if let Some(pending) = self.mixed.pending.take() {
          // A late answer is still taken in (the tick adopts the playlist), and `reading` stays
          // set until it comes so the read is not asked for twice.
          log::info!("[mixed] fallback: the order did not arrive in time");
          self.mixed_plain_start(&pending.play);
        }
      }
    }
    if self
      .mixed
      .refresh_after
      .as_ref()
      .is_some_and(|(_, due)| *due <= Instant::now())
    {
      if let Some((playlist, _)) = self.mixed.refresh_after.take() {
        let running = self
          .mixed
          .session
          .as_ref()
          .is_some_and(|s| s.playlist == playlist && s.shown.is_none());
        if running {
          self.mixed.want_read = Some(playlist);
        }
      }
    }
    if !self.mixed_active() {
      // No library, or the engine is not (or no longer) Soloist: nothing waits, nothing is read,
      // and a session that outlived the engine ends here (its file, if one plays, is released).
      if let Some(pending) = self.mixed.pending.take() {
        self.mixed_plain_start(&pending.play);
      }
      self.mixed.want_read = None;
      self.mixed.refresh_after = None;
      if self.mixed.session.is_some() {
        self.mixed_end("Soloist is not the engine");
      }
      self.mixed_note_preview();
      return;
    }
    let obs = self.mixed_observe_playback();
    self.mixed_apply(&obs, Instant::now());
    if self.mixed.session.is_some() {
      self.mixed.dice.fill();
    }
    self.mixed_note_preview();
  }

  /// Tells the Queue tab when what the session will play next may have changed: the place, the
  /// shuffle or repeat state, the order, the rolls a boundary took. A comparison of a few
  /// numbers per tick; the preview itself is built only when the tab's view is.
  fn mixed_note_preview(&mut self) {
    let key = self.mixed.session.as_ref().map(|session| PreviewKey {
      order: Arc::as_ptr(&session.order) as usize,
      index: session.index,
      on_file: match &session.phase {
        Phase::Spotify => None,
        Phase::Local { entry, .. } => Some(*entry),
      },
      on_queued: session.on_queued,
      shuffle: session.shuffle,
      repeat: session.repeat,
      played: session.played.len(),
      seq: session.seq,
      acted: session.acted_seq == Some(session.seq),
      taken: self.mixed.dice.taken,
      queued: self.native_queue.len(),
      shown: session.shown.is_some(),
      line_at: session.line.position(),
      line_len: session.line.len(),
    });
    if key != self.mixed.preview {
      self.mixed.preview = key;
      self.display_revisions.bump(DisplayDomain::Queue);
    }
  }

  /// What plays after the playing song in the playlist's continuation ("Next from ..." in the
  /// Queue tab): Spotify's upcoming songs `list` (their uris, the tail after the hand-queued
  /// ones) with the local songs of the playlist at the place where they will play. `None` when
  /// the Queue tab shows Spotify's list as it is: no session, or repeat one, which plays the one
  /// song again.
  ///
  /// The list is the source of the Spotify rows and is never reordered; the answer names its
  /// items by index. See `mixed_plan::upcoming_in_order` and `upcoming_shuffled` for what is
  /// shown when the list and the playlist's order disagree.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn mixed_upcoming(&self, list: &[String]) -> Option<Vec<MixedNext>> {
    let session = self.mixed.session.as_ref()?;
    if session.repeat == Repeat::One || session.index >= session.order.len() {
      return None;
    }
    let on_file = matches!(session.phase, Phase::Local { .. });
    if session.table.is_some() {
      return Some(Self::mixed_upcoming_shown(session, list));
    }
    let queued = !self.native_queue.is_empty();
    let next = if session.shuffle {
      // The boundary of the song that plays is ahead unless it already acted (or a queued song
      // plays first, whose own boundary then rolls before the list).
      let roll_first = queued || (!on_file && session.acted_seq != Some(session.seq));
      let rolls: Vec<(f64, f64)> = self.mixed.dice.ahead.iter().copied().collect();
      plan::upcoming_shuffled(
        &session.order,
        session.index,
        &session.played,
        roll_first,
        list,
        &rolls,
      )
    } else {
      plan::upcoming_in_order(&session.order, session.index, on_file, session.repeat, list)
    };
    let local = |entry: usize| {
      let item = session.order.get(entry)?;
      Some(MixedNext::Local {
        entry,
        uri: item.uri.clone(),
        file: item.file.clone()?,
      })
    };
    // After a Back the songs ahead of the cursor come first, as Next goes through them again:
    // local ones at their place, Spotify ones where Spotify's own list holds them (a song the
    // list does not hold, such as the one the player already has, has no row to draw).
    let mut shown = Vec::new();
    let mut used = HashSet::new();
    for item in session.line.ahead() {
      match item {
        Played::Local(entry) => shown.extend(local(*entry)),
        Played::Spotify(uri) => {
          if let Some(at) = list
            .iter()
            .enumerate()
            .position(|(at, listed)| listed == uri && !used.contains(&at))
          {
            used.insert(at);
            shown.push(MixedNext::Spotify(at));
          }
        }
      }
    }
    let ahead_locals: HashSet<usize> = session
      .line
      .ahead()
      .iter()
      .filter_map(|item| match item {
        Played::Local(entry) => Some(*entry),
        Played::Spotify(_) => None,
      })
      .collect();
    shown.extend(next.into_iter().filter_map(|next| {
      match next {
        plan::Next::Spotify(at) => (!used.contains(&at)).then_some(MixedNext::Spotify(at)),
        plan::Next::Local(entry) => (!ahead_locals.contains(&entry))
          .then(|| local(entry))
          .flatten(),
      }
    }));
    Some(shown)
  }

  /// What follows in a sorted or filtered view: its own order, whatever the player lists.
  fn mixed_upcoming_shown(session: &Session, list: &[String]) -> Vec<MixedNext> {
    let mut used = HashSet::new();
    let walk = plan::walk_after(&session.order, session.index, session.repeat == Repeat::All);
    let rows = walk.into_iter().filter_map(|entry| {
      let item = &session.order[entry];
      if let Some(file) = item.file.clone().filter(|_| item.is_local()) {
        let uri = item.uri.clone();
        return Some(MixedNext::Local { entry, uri, file });
      }
      let mut listed = list.iter().enumerate();
      if let Some((at, _)) = listed.find(|(at, uri)| **uri == item.uri && !used.contains(at)) {
        used.insert(at);
        return Some(MixedNext::Spotify(at));
      }
      let track = Box::new(session.names.get(&item.uri)?.clone());
      Some(MixedNext::Named { entry, track })
    });
    rows.take(super::sorted_play::PREVIEW_MAX).collect()
  }

  /// Play now on a local song of the Queue tab's continuation: the playlist starts at that entry,
  /// as a click on its row in the playlist does, and goes on from there. The entry is addressed
  /// by its place in the order and its uri; the order may have changed since the row was shown,
  /// so the place is only a hint and the uri is looked up when it no longer fits. Returns
  /// whether a start was made.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn mixed_play_entry(&mut self, entry: usize, uri: &str) -> bool {
    let Some(session) = self.mixed.session.as_ref() else {
      return false;
    };
    // A shuffled view starts again from its rows, not from the draw.
    let (order, entry) = match &session.table {
      Some((table, rows)) => (
        Arc::clone(table),
        rows.get(entry).copied().unwrap_or(usize::MAX),
      ),
      None => (Arc::clone(&session.order), entry),
    };
    let ours = |e: &Entry| e.uri == uri && (e.is_local() || session.table.is_some());
    let at = Some(entry)
      .filter(|&at| order.get(at).is_some_and(ours))
      .or_else(|| order.iter().position(ours));
    let Some(at) = at else {
      return false;
    };
    let play = MixedPlay {
      playlist: session.playlist.clone(),
      order: Some((*order).clone()),
      shown: session.shown.clone(),
      shuffle: None,
      target: Target::Entry {
        uri: uri.to_owned(),
        position: Some(at),
        file: order[at].file.clone(),
      },
    };
    self.mixed_play_inner(play, false);
    true
  }

  /// Gathers what the decisions need. Cheap: one snapshot of the playback.
  fn mixed_observe_playback(&self) -> Observation {
    // The player's own report: the session's shuffle laid over the snapshot would answer itself.
    let snapshot = crate::infra::media_metadata::raw_playback_snapshot(self);
    let owner = self.playback_owner();
    let spotify_side = matches!(owner, PlaybackOwner::Spotify | PlaybackOwner::NativeSpotify);
    let ours = spotify_side && self.mixed_soloist_plays();
    let (polled, context, playing, shuffle, repeat, duration, progress) = match snapshot.as_ref() {
      Some(s) if ours => (
        s.item_uri.clone(),
        s.context_uri.clone(),
        s.is_playing,
        s.shuffle,
        s.repeat.map_or(Repeat::Off, repeat_of_state),
        s.metadata.duration_ms as u64,
        s.progress_ms as u64,
      ),
      _ => (None, None, false, false, Repeat::Off, 0, 0),
    };
    // Soloist's push names a new song long before the polled item shows it, and a boundary or a
    // missed one must be seen at once: the song is the one Soloist reports. The polled item
    // brings the duration, so the time left is known only while both name the same song.
    let live = if ours {
      self.soloist_reported_uri()
    } else {
      None
    };
    let consistent = live.is_none() || live == polled;
    let uri = live.clone().or(polled);
    // Soloist's own report of the position is exact; the tick's clock is at most a tick behind.
    let live_position = self.soloist_position_ms();
    let position = live_position.unwrap_or(progress);
    let remaining_ms = (duration > 0 && consistent).then(|| duration.saturating_sub(position));
    Observation {
      ours,
      uri,
      context,
      remaining_ms,
      playing,
      shuffle,
      repeat,
      lead_ms: LEAD_MS + self.user_config.behavior.tick_rate_milliseconds,
      local: self.mixed_local_observation(),
      decoded_repeat: repeat_of_mode(self.decoded_repeat),
      local_failures: self.mixed.local_failures,
      agree: consistent,
      position_live: live_position.is_some(),
    }
  }

  #[cfg(feature = "local-files")]
  fn mixed_local_observation(&self) -> Option<LocalObservation> {
    self.local_playback.as_ref().map(|local| LocalObservation {
      file: local.queue.get(local.index).cloned(),
      advancing: local.advancing,
      finished: local.player.is_finished(),
    })
  }

  #[cfg(not(feature = "local-files"))]
  fn mixed_local_observation(&self) -> Option<LocalObservation> {
    None
  }

  /// Latches the decoded session's own auto-advance: the mixed session decides what follows.
  fn mixed_latch_local(&mut self) {
    #[cfg(test)]
    {
      self.mixed.latches += 1;
    }
    #[cfg(feature = "local-files")]
    if let Some(local) = self.local_playback.as_mut() {
      local.advancing = true;
    }
  }

  /// Takes the decoded session down (stopping its player off the lock) and gives the sink back.
  fn mixed_drop_local(&mut self) {
    #[cfg(feature = "local-files")]
    if let Some(local) = self.local_playback.take() {
      std::sync::Arc::clone(&local.player).stop_detached_holding(local);
    }
    self.release_decoded_sink_claim();
    self.mixed_restore_decoded_repeat();
  }

  /// The decisions of one tick.
  pub(super) fn mixed_apply(&mut self, obs: &Observation, now: Instant) {
    if self.mixed.session.is_none() {
      self.mixed_adopt(obs);
      return;
    }
    let local_phase = matches!(
      self.mixed.session.as_ref().map(|s| &s.phase),
      Some(Phase::Local { .. })
    );
    if local_phase {
      self.mixed_watch_local(obs, now);
    } else {
      self.mixed_watch_spotify(obs, now);
    }
  }

  /// A Spotify playlist plays on our player with a session of none: its order is needed.
  fn mixed_adopt(&mut self, obs: &Observation) {
    if !self.mixed.library_ready || !obs.ours || !self.spotify_connected {
      return;
    }
    // A list in the window's order plays from this playlist: its own order is not what plays.
    if self.sorted_runs() {
      return;
    }
    let (Some(context), Some(uri)) = (obs.context.as_deref(), obs.uri.as_deref()) else {
      return;
    };
    if !context.starts_with("spotify:playlist:") || !uri.starts_with("spotify:") {
      return;
    }
    // A party guest's player plays the host's songs: no session of its own.
    if self.party_parked_queue().is_some() {
      return;
    }
    if self.mixed_reading()
      || self.mixed.want_read.is_some()
      || self.mixed.pending.is_some()
      || self.mixed.refresh_after.is_some()
    {
      return;
    }
    let Some(known) = self.mixed.cached(context) else {
      self.mixed.want_read = Some(context.to_owned());
      return;
    };
    // Until a start of ours shows, the player reports what was before it.
    let left = self.queue_start_is_pending() && self.mixed.starting.as_deref() != Some(context);
    if !known.has_local || left {
      return;
    }
    let order = Arc::clone(&known.entries);
    // A kept order may be out of date: read it again behind the start.
    if known.at.elapsed() > STALE_AFTER {
      self.mixed.want_read = Some(context.to_owned());
    }
    let Some(index) = plan::find_from(&order, uri, 0) else {
      return;
    };
    log::info!(
      "[mixed] session adopted at entry {index} of {}",
      order.len()
    );
    let mut played = HashSet::new();
    played.insert(index);
    self.mixed.session = Some(Session {
      playlist: context.to_owned(),
      order,
      shown: None,
      table: None,
      names: std::collections::HashMap::new(),
      seed: 0,
      index,
      phase: Phase::Spotify,
      played,
      line: plan::Line::starting_with(Played::Spotify(uri.to_owned())),
      walk: None,
      last_uri: Some(uri.to_owned()),
      last_remaining: obs.remaining_ms,
      seq: 0,
      acted_seq: None,
      expect: None,
      queued_uri: None,
      on_queued: false,
      shuffle: obs.shuffle,
      spotify_shuffle: obs.shuffle,
      shuffle_hold: None,
      repeat: obs.repeat,
      spotify_repeat: obs.repeat,
      resume_at: None,
      foreign_ticks: 0,
      last_context: None,
      manual_at: None,
      failed_starts: 0,
      off_context: false,
    });
  }

  fn mixed_watch_spotify(&mut self, obs: &Observation, now: Instant) {
    // Another source took the sound, or the Spotify side is not ours: the session is over.
    if !self.spotify_connected || !obs.ours {
      let why = if self.spotify_connected {
        "another player has the sound"
      } else {
        "no Spotify session"
      };
      self.mixed_end(why);
      return;
    }
    let Some(session) = self.mixed.session.as_mut() else {
      return;
    };
    match session.shuffle_hold {
      // A change the player has not reported yet: its old state is no news.
      Some((held, at)) if obs.shuffle != held && now.duration_since(at) < SHUFFLE_HOLD => {
        session.set_shuffle(held);
      }
      _ => {
        session.shuffle_hold = None;
        session.set_shuffle(obs.shuffle);
        session.spotify_shuffle = obs.shuffle;
      }
    }
    session.repeat = obs.repeat;
    session.spotify_repeat = obs.repeat;
    if let Some((expected, at)) = session.expect.clone() {
      if obs.uri.as_deref() == Some(expected.as_str()) {
        session.expect = None;
      } else if now.duration_since(at) > START_PATIENCE {
        log::info!("[mixed] the start did not show: judging tracks again");
        session.expect = None;
      } else {
        return;
      }
    }
    // The player holds another context for a few ticks in a row: someone else (a phone) started
    // something that is not ours, and files must not be inserted into it. Our own list starts
    // (`spotify:track:`) and the moments right after our starts are not judged.
    if let Some(context) = obs.context.as_deref() {
      session.last_context = Some(context.to_owned());
      let foreign = context.starts_with("spotify:")
        && !context.starts_with("spotify:track:")
        && !context.starts_with("spotify:episode:")
        && context != session.playlist;
      if foreign && !session.on_queued {
        session.foreign_ticks += 1;
        if session.foreign_ticks >= FOREIGN_TICKS {
          self.mixed_end("another context plays");
          return;
        }
      } else {
        session.foreign_ticks = 0;
      }
    }
    let Some(uri) = obs.uri.clone() else {
      return;
    };
    if session.last_uri.as_deref() != Some(uri.as_str()) {
      let manual = session
        .manual_at
        .is_some_and(|at| now.duration_since(at) < MANUAL_GRACE);
      let natural = !manual
        && session
          .last_remaining
          .is_some_and(|remaining| remaining <= NATURAL_END_MS.max(obs.lead_ms));
      if !self.mixed_track_changed(&uri, natural, &obs_detail(obs), now) {
        return;
      }
    }
    let sound = self.soloist_position_is_sound();
    let Some(session) = self.mixed.session.as_mut() else {
      return;
    };
    // Verify a step of ours: the player shows the song it was sent to, or, when it had its time
    // and plays another, that one is accepted and what lay ahead of the cursor is forgotten (the
    // player is never fought, and nothing is sent again).
    if let Some(walk) = session.walk.clone() {
      if obs.uri.as_deref() == Some(walk.uri.as_str()) {
        session.walk = None;
      } else if now.saturating_duration_since(walk.since) >= WALK_PATIENCE {
        session.walk = None;
        if let Some(uri) = obs.uri.clone().filter(|_| obs.playing) {
          log::info!("[mixed] the player landed on another song than the step aimed at: accepted");
          session.line.land(Played::Spotify(uri));
        }
      }
    }
    session.last_remaining = obs.remaining_ms;
    if !sound
      || !plan::boundary_due(obs.remaining_ms, obs.lead_ms, obs.playing)
      || session.acted_seq == Some(session.seq)
    {
      return;
    }
    session.acted_seq = Some(session.seq);
    self.mixed_boundary(obs.remaining_ms.unwrap_or(0), &obs_detail(obs));
  }

  /// The Spotify player moved to `uri`. Returns whether the session goes on.
  fn mixed_track_changed(&mut self, uri: &str, natural: bool, detail: &str, now: Instant) -> bool {
    let Some(session) = self.mixed.session.as_mut() else {
      return false;
    };
    session.seq += 1;
    let previous = session.index;
    let was_playing_uri = session.last_uri.replace(uri.to_owned());
    let queued_next = self
      .native_queue
      .first()
      .and_then(|track| track.uri.as_deref())
      == Some(uri);
    let Some(session) = self.mixed.session.as_mut() else {
      return false;
    };
    if session.queued_uri.as_deref() == Some(uri) || queued_next {
      // A queued song (handed to the player, or just started): the playlist's place does not
      // move while it plays.
      session.queued_uri = Some(uri.to_owned());
      session.on_queued = true;
      return true;
    }
    session.on_queued = false;
    session.queued_uri = None;
    let start = if was_playing_uri.is_some() {
      session.index + 1
    } else {
      session.index
    };
    let Some(found) = plan::find_from(&session.order, uri, start) else {
      self.mixed_end(&format!(
        "a track outside the playlist plays (changed at a natural end: {natural}, {detail})"
      ));
      return false;
    };
    let session = self.mixed.session.as_mut().expect("checked above");
    // A change backwards (a Previous) is no skipped stretch: only a step forward, or the wrap of
    // repeat all, can have stepped over a local song.
    let forward = found > previous || session.repeat == Repeat::All;
    // A sorted or filtered list: the player went on by its own order, not the shown one (its
    // boundary was missed); the shown list's next starts at once, a local one as a file.
    if !session.rolls() && natural && session.shown.is_some() && self.context_switch.is_none() {
      if let Step::To(next) = plan::step_forward(&session.order, previous, session.repeat) {
        if next != found && session.order[next].is_playable() {
          session.acted_seq = Some(session.seq);
          log::info!("[mixed] fallback: the player went on to another song than the shown next");
          if session.order[next].is_local() {
            session.index = found;
            let from = Some(uri.to_owned());
            self.mixed_start_local_from(Some(next), None, "fallback", from);
          } else {
            self.mixed_resume_context(next);
          }
          return false;
        }
      }
    }
    if !session.rolls() && natural && forward {
      if let Some(skipped) = plan::skipped_local(&session.order, previous, found) {
        // The player stepped over a local song that was due: it plays now, and the song the
        // player went to is started again after it.
        session.acted_seq = Some(session.seq);
        log::info!("[mixed] fallback: the player skipped a due local song, {detail}");
        session.index = found;
        let from = Some(uri.to_owned());
        self.mixed_start_local_from(Some(skipped), None, "fallback", from);
        return false;
      }
    }
    let session = self.mixed.session.as_mut().expect("checked above");
    session.index = found;
    session.failed_starts = 0;
    session.played.insert(found);
    session.line_arrived(Played::Spotify(uri.to_owned()), now);
    true
  }

  /// In a sorted or filtered list, whether the Spotify entry `next` must be started by us at the
  /// boundary: the player's own next (its queue read for the song that plays) is not that entry,
  /// or is unknown. A pending context switch goes first. Never in the playlist's own order, where
  /// the player's next is the list's.
  fn mixed_shown_needs_start(&self, next: usize) -> bool {
    let Some(session) = self.mixed.session.as_ref() else {
      return false;
    };
    if session.shown.is_none() || self.context_switch.is_some() {
      return false;
    }
    let (Some(entry), Some(current)) = (session.order.get(next), session.last_uri.as_deref())
    else {
      return false;
    };
    let player_next =
      super::sorted_play::player_next_of(self.queue.as_ref(), self.queue_manual_count(), current);
    !super::sorted_play::player_follows(player_next, &entry.uri)
  }

  /// A Spotify song is near its end: a local song may be due next.
  fn mixed_boundary(&mut self, remaining_ms: u64, detail: &str) {
    // The own queue goes first: a queued Spotify song is handed to the player by itself; a queued
    // file is ours to start.
    if let Some(head) = self.native_queue.first() {
      let file = head
        .uri
        .as_deref()
        .filter(|u| u.starts_with("file:"))
        .map(str::to_owned);
      if let Some(file) = file {
        self.mixed_pop_queued_file();
        log::info!("[mixed] boundary: a queued file is due, {remaining_ms} ms left, {detail}");
        self.mixed_start_local(None, Some(file), "queued file");
      } else {
        log::info!("[mixed] boundary: the own queue plays first, {remaining_ms} ms left, {detail}");
      }
      return;
    }
    let Some(session) = self.mixed.session.as_ref() else {
      return;
    };
    if session.on_queued && session.index >= session.order.len() {
      return;
    }
    let shuffle = session.rolls();
    let repeat = session.repeat;
    let off_context = session.off_context;
    if off_context && repeat != Repeat::One && self.context_switch.is_some() {
      // The switch waits for the player to go on by itself, which it cannot do here.
      self.start_pending_context_switch();
      return;
    }
    if shuffle {
      if repeat == Repeat::One {
        return;
      }
      let session = self.mixed.session.as_mut().expect("checked above");
      // After a Back the song's end goes on through what lay ahead of the cursor.
      if let Some(item) = session.line.step_forward() {
        log::info!("[mixed] boundary: forward along what played, {remaining_ms} ms left, {detail}");
        self.mixed_reach_line_song(item, "boundary along what played");
        return;
      }
      if plan::unplayed(&session.order, &session.played).0 == 0 {
        session.played.clear();
      }
      let (roll, pick) = self.mixed.dice.take();
      let session = self.mixed.session.as_ref().expect("checked above");
      match plan::shuffle_pick(&session.order, &session.played, roll, pick) {
        Some(entry) => {
          log::info!(
            "[mixed] boundary: shuffle inserts a local song, {remaining_ms} ms left, {detail}"
          );
          self.mixed_start_local(Some(entry), None, "shuffle insert");
        }
        None if off_context => self.mixed_shuffle_back_into_context(pick),
        None => {
          log::info!(
            "[mixed] boundary: shuffle goes on with Spotify, {remaining_ms} ms left, {detail}"
          )
        }
      }
      return;
    }
    match plan::step_forward(&session.order, session.index, repeat) {
      Step::To(next) if session.order[next].is_local() => {
        log::info!("[mixed] boundary: the next entry is local, {remaining_ms} ms left, {detail}");
        self.mixed_start_local(Some(next), None, "boundary");
      }
      Step::To(next) if self.mixed_shown_needs_start(next) => {
        log::info!(
          "[mixed] boundary: the player's next is not the shown list's, starting entry {next}, \
           {remaining_ms} ms left, {detail}"
        );
        self.mixed_resume_context(next);
      }
      Step::To(next) if off_context => {
        log::info!(
          "[mixed] boundary: back into the playlist at entry {next}, {remaining_ms} ms left"
        );
        self.mixed_resume_context(next);
      }
      Step::To(_) => log::info!("[mixed] boundary: the next entry is Spotify, left to the player"),
      Step::Same => log::info!("[mixed] boundary: repeat one, left to the player"),
      Step::End => log::info!("[mixed] boundary: the playlist ends here"),
    }
  }

  /// In a shuffle whose player has left the playlist: it starts again at a random song not played
  /// yet (`pick` in `[0, 1)`), and Soloist's own shuffle goes on from there.
  fn mixed_shuffle_back_into_context(&mut self, pick: f64) {
    let Some(session) = self.mixed.session.as_ref() else {
      return;
    };
    let spotify = |fresh: bool| -> Vec<usize> {
      let entries = session.order.iter().enumerate();
      entries
        .filter(|(at, e)| e.kind == Kind::Spotify && !(fresh && session.played.contains(at)))
        .map(|(at, _)| at)
        .collect()
    };
    let mut songs = spotify(true);
    if songs.is_empty() {
      songs = spotify(false);
    }
    let nth = (pick.clamp(0.0, 0.999_999) * songs.len() as f64) as usize;
    if let Some(&at) = songs.get(nth) {
      log::info!("[mixed] the shuffle goes back into the playlist");
      self.mixed_resume_context(at);
    }
  }

  /// Next while the player has left the playlist (a queued song, or one of the list behind it):
  /// its own skip leads nowhere, so the session starts what comes next.
  fn mixed_next_off_context(&mut self) -> bool {
    if self.context_switch.is_some() {
      self.start_pending_context_switch();
      return true;
    }
    let Some(session) = self.mixed.session.as_ref() else {
      return false;
    };
    log::info!("[mixed] next pressed: back into the playlist");
    if session.rolls() && session.repeat != Repeat::One {
      self.mixed_boundary(0, "next pressed");
      return true;
    }
    match plan::step_next_pressed(&session.order, session.index, session.repeat) {
      Step::To(next) if session.order[next].is_local() => {
        self.mixed_start_local(Some(next), None, "next pressed");
        true
      }
      Step::To(next) => {
        self.mixed_resume_context(next);
        true
      }
      _ => false,
    }
  }

  fn mixed_start_local(&mut self, entry: Option<usize>, queued_file: Option<String>, why: &str) {
    let from = self.mixed.session.as_ref().and_then(|s| s.last_uri.clone());
    self.mixed_start_local_from(entry, queued_file, why, from);
  }

  /// Starts a local file: the playlist's `entry`, or a queued file. The decoded start pauses the
  /// Spotify player by itself (`claim_decoded_sink`, `release_native_for_decoded`).
  fn mixed_start_local_from(
    &mut self,
    entry: Option<usize>,
    queued_file: Option<String>,
    why: &str,
    from_uri: Option<String>,
  ) {
    let Some(session) = self.mixed.session.as_mut() else {
      return;
    };
    let file = match (&queued_file, entry) {
      (Some(file), _) => file.clone(),
      (None, Some(at)) => match session.order.get(at).and_then(|e| e.file.clone()) {
        Some(file) => file,
        None => {
          // After a file the player holds nothing: the playlist goes on at once. At a boundary
          // the Spotify song still plays and stays.
          let on_file = matches!(session.phase, Phase::Local { .. });
          let playlist = session.playlist.clone();
          self.mixed_end("a local entry has no file");
          if on_file {
            self.start_playback_context(playlist, None);
          }
          return;
        }
      },
      (None, None) => return,
    };
    if let Some(at) = entry {
      session.index = at;
      session.played.insert(at);
      session.line.arrive(Played::Local(at));
    }
    session.phase = Phase::Local {
      entry,
      file: file.clone(),
      since: Instant::now(),
      confirmed: false,
      from_uri,
      failures: self.mixed.local_failures,
    };
    session.expect = None;
    // A change told to the player before the file is its own: nothing waits for an echo now.
    session.shuffle_hold = None;
    let repeat = session.repeat;
    log::info!("[mixed] local start ({why})");
    // The file's own end is ours to judge: latch the old session while the new one decodes.
    self.mixed_latch_local();
    // The session's repeat is laid over the Local files page's own while a file plays.
    if self.mixed.saved_decoded_repeat.is_none() {
      self.mixed.saved_decoded_repeat = Some(self.decoded_repeat);
    }
    self.decoded_repeat = mode_of_repeat(repeat);
    self.mixed_dispatch_own(IoEvent::StartPlayback(None, Some(vec![file]), Some(0)));
  }

  /// One of our own starts: not the user's, so it neither ends the session nor cancels a pending
  /// context switch.
  fn mixed_dispatch_own(&mut self, event: IoEvent) {
    let switch = self.context_switch.take();
    self.mixed.own_dispatch = true;
    self.dispatch(event);
    self.mixed.own_dispatch = false;
    self.context_switch = switch;
  }

  /// The repeat mode set while a file played goes back to the Spotify player when it resumes.
  fn mixed_sync_repeat(&mut self) {
    let Some(session) = self.mixed.session.as_mut() else {
      return;
    };
    if session.repeat == session.spotify_repeat {
      return;
    }
    let state = match session.repeat {
      Repeat::Off => RepeatState::Off,
      Repeat::All => RepeatState::Context,
      Repeat::One => RepeatState::Track,
    };
    session.spotify_repeat = session.repeat;
    log::info!("[mixed] repeat mode carried back to the player");
    self.dispatch(IoEvent::Repeat(state));
  }

  /// What the button shows while the session decides the shuffle: the playlist's one state while
  /// one of its files plays, and a change the player has not reported yet. `None` means the
  /// player's own report is the truth (and with no session, always).
  pub(crate) fn mixed_shuffle_shown(&self) -> Option<bool> {
    let session = self.mixed.session.as_ref()?;
    match session.phase {
      Phase::Local { .. } => Some(session.shuffle),
      Phase::Spotify => session.shuffle_hold.map(|(on, _)| on),
    }
  }

  /// A shuffle press (`None`: toggle) or an explicit setting (MPRIS) while a file of the session
  /// plays. Returns whether the session took it; `false` leaves it to the usual paths (which is
  /// also what runs with no session, or while a Spotify song plays).
  ///
  /// Why the playlist's state and not the decoded flag: "the shuffle button can be separately
  /// activated/deactivated for local and not local songs that is not how it should be, the
  /// shuffle button should be per playlist" (user). The Local files page keeps `decoded_shuffle`.
  pub(crate) fn mixed_set_shuffle(&mut self, want: Option<bool>) -> bool {
    let Some(session) = self.mixed.session.as_mut() else {
      return false;
    };
    if !matches!(session.phase, Phase::Local { .. }) {
      return false;
    }
    let on = want.unwrap_or(!session.shuffle);
    session.set_shuffle(on);
    // `played` and the line stay as they are: they are kept in either mode, so a shuffle turned
    // on mid-round goes on with what this round has not played, and one turned off follows the
    // order after the file.
    log::info!(
      "[mixed] shuffle {} during a local song",
      if on { "on" } else { "off" }
    );
    // A normal toggle's bookkeeping: what the next Spotify start and a restart read.
    self.runtime_state.shuffle_enabled = on;
    self.schedule_state_save(crate::core::state::PersistedRuntimeState::shuffle_enabled(
      on,
    ));
    // Soloist takes it at once (its socket is not behind the pump, which refuses a shuffle
    // while a file holds the sink); the resume sends it again when it did not arrive. Any other
    // player gets it at the resume.
    if self.mixed_soloist_send_shuffle(on) {
      log::info!("[mixed] shuffle carried to the player now");
    }
    let label = if on {
      self.strings().status.app.shuffle_on
    } else {
      self.strings().status.app.shuffle_off
    };
    self.set_status_message(label, 2);
    self.display_revisions.bump(DisplayDomain::Playback);
    true
  }

  /// A shuffle change was sent to the player while a Spotify song plays (a press, MPRIS, a
  /// plugin): the playlist's state is that from now on, and the player's old report is no news
  /// until it echoes (or [`SHUFFLE_HOLD`] passes).
  pub(crate) fn mixed_note_shuffle(&mut self, on: bool) {
    let Some(session) = self.mixed.session.as_mut() else {
      return;
    };
    // During a file nothing reaches the player (the pump refuses it): not a report.
    if !matches!(session.phase, Phase::Spotify) {
      return;
    }
    if session.shuffle != on {
      log::info!(
        "[mixed] shuffle {} during a Spotify song",
        if on { "on" } else { "off" }
      );
    }
    session.set_shuffle(on);
    session.spotify_shuffle = on;
    session.shuffle_hold = Some((on, Instant::now()));
    self.display_revisions.bump(DisplayDomain::Playback);
  }

  /// Sends the shuffle to Soloist's socket. Returns whether Soloist took it (a Soloist link that
  /// is logged in); `false` when another player plays.
  #[cfg(feature = "soloist")]
  fn mixed_soloist_send_shuffle(&self, on: bool) -> bool {
    let Some(link) = self.soloist_link().filter(|l| l.snapshot().logged_in) else {
      return false;
    };
    link.send(crate::infra::soloist::protocol::Command::SetShuffle(on));
    true
  }

  #[cfg(not(feature = "soloist"))]
  fn mixed_soloist_send_shuffle(&self, _on: bool) -> bool {
    false
  }

  /// The playlist resumes on the Spotify player: a shuffle state set while a file played goes
  /// to it now, before the song that starts or the skip that follows (a shuffle newly on must
  /// give a random next song, newly off the song after the file in order). Until the player
  /// reports it, its old state is held back from the session and the button.
  fn mixed_sync_shuffle(&mut self, when: &str) {
    let Some(session) = self.mixed.session.as_mut() else {
      return;
    };
    if session.shuffle == session.spotify_shuffle {
      return;
    }
    let on = session.shuffle;
    session.spotify_shuffle = on;
    session.shuffle_hold = Some((on, Instant::now()));
    log::info!("[mixed] shuffle carried to the player {when}");
    if self.mixed_soloist_send_shuffle(on) {
      return;
    }
    self.dispatch(IoEvent::Shuffle(on));
  }

  /// The session ends during a file (the user started something else, the playlist is over): the
  /// player is left with what the button last showed. Only Soloist is reachable now (its socket
  /// is not behind the pump, which refuses a shuffle or repeat while a file holds the sink);
  /// another player starts from the state the app keeps (`runtime_state.shuffle_enabled`).
  fn mixed_carry_at_end(&mut self) {
    let repeat_now = repeat_of_mode(self.decoded_repeat);
    let Some(session) = self.mixed.session.as_ref() else {
      return;
    };
    if !matches!(session.phase, Phase::Local { .. }) {
      return;
    }
    let shuffle = (session.shuffle != session.spotify_shuffle).then_some(session.shuffle);
    let repeat = (repeat_now != session.spotify_repeat).then_some(repeat_now);
    if let Some(on) = shuffle {
      if self.mixed_soloist_send_shuffle(on) {
        log::info!("[mixed] shuffle carried to the player at the end");
      }
    }
    #[cfg(feature = "soloist")]
    if let (Some(repeat), Some(link)) = (
      repeat,
      self.soloist_link().filter(|l| l.snapshot().logged_in),
    ) {
      for command in crate::infra::soloist::protocol::repeat_commands(repeat_state_of(repeat)) {
        link.send(command);
      }
      log::info!("[mixed] repeat mode carried to the player at the end");
    }
    #[cfg(not(feature = "soloist"))]
    let _ = repeat;
  }

  /// The playlist goes on with the Spotify song at `at`: the context starts at that song, as a
  /// click on its row does.
  fn mixed_resume_context(&mut self, at: usize) {
    let Some(session) = self.mixed.session.as_mut() else {
      return;
    };
    let Some(entry) = session.order.get(at) else {
      return;
    };
    let uri = entry.uri.clone();
    let playlist = session.playlist.clone();
    let shown = session.shown.clone();
    let spotify_uris: Vec<String> = session
      .order
      .iter()
      .filter(|e| e.kind == Kind::Spotify)
      .map(|e| e.uri.clone())
      .collect();
    let offset = session.order[..at]
      .iter()
      .filter(|e| e.kind == Kind::Spotify)
      .count();
    session.phase = Phase::Spotify;
    session.index = at;
    session.last_uri = None;
    session.last_remaining = None;
    session.queued_uri = None;
    session.on_queued = false;
    session.played.insert(at);
    session.line.arrive(Played::Spotify(uri.clone()));
    // The playlist starts at this song: the player's order begins here.
    session.line.context_started();
    session.expect = Some((uri.clone(), Instant::now()));
    log::info!("[mixed] resume the playlist at entry {at}");
    self.mixed_drop_local();
    // The player's shuffle first: the context starts under whatever it holds.
    self.mixed_sync_shuffle("at the resume");
    // Our own start: it neither ends the session nor cancels a pending context switch.
    let switch = self.context_switch.take();
    self.mixed.own_dispatch = true;
    match shown {
      Some(sort) => self.start_playback_uris_in_context(playlist, spotify_uris, Some(offset), sort),
      None => self.start_playback_track_in_context(playlist, uri),
    }
    self.mixed.own_dispatch = false;
    self.context_switch = switch;
    self.mixed_sync_repeat();
  }

  /// The file at the end: the own queue first, then the playlist's next entry.
  fn mixed_watch_local(&mut self, obs: &Observation, now: Instant) {
    let Some(session) = self.mixed.session.as_mut() else {
      return;
    };
    let Phase::Local {
      entry,
      file,
      since,
      confirmed,
      from_uri,
      failures,
      ..
    } = session.phase.clone()
    else {
      return;
    };
    let mut seen = confirmed;
    let mut ended = false;
    let mut failed = false;
    // A start that was refused or could not decode reports it: no waiting out the patience.
    let refused = !confirmed && obs.local_failures > failures;
    if refused {
      log::info!("[mixed] a local start failed (reported): moving on");
      ended = true;
      failed = true;
    }
    match obs.local.as_ref().filter(|_| !refused) {
      Some(local) => {
        if !local.advancing && local.file.as_deref() == Some(file.as_str()) {
          seen = true;
        }
        if seen && !local.advancing && local.finished {
          ended = true;
        } else if !seen && local.advancing && now.duration_since(since) > FILE_PATIENCE {
          log::info!("[mixed] a local start failed: moving on");
          ended = true;
          failed = true;
        }
      }
      None => {
        if refused {
          // Reported above.
        } else if seen {
          // The session was taken down by someone else (a lost device, a user's stop): the
          // sink's claim stays, so no media key resumes the Spotify player under it.
          self.mixed_finish("the local session is gone", false, false);
          return;
        } else if now.duration_since(since) > FILE_PATIENCE {
          log::info!("[mixed] a local start failed: moving on");
          ended = true;
          failed = true;
        }
      }
    }
    if seen && !confirmed {
      if let Some(session) = self.mixed.session.as_mut() {
        session.failed_starts = 0;
        if let Phase::Local { confirmed, .. } = &mut session.phase {
          *confirmed = true;
        }
      }
    }
    if ended {
      let repeat = obs.decoded_repeat;
      if !seen && self.mixed_spotify_plays_on(obs, from_uri) {
        if let Some(session) = self.mixed.session.as_mut() {
          session.failed_starts = 0;
        }
        return;
      }
      if failed {
        if let Some(session) = self.mixed.session.as_mut() {
          session.failed_starts += 1;
        }
      }
      self.mixed_latch_local();
      self.mixed_continue_after_local(entry, false, failed, repeat);
    }
  }

  /// A file that never started (refused, or it did not show in time) while the Spotify player
  /// still plays the playlist (a refused start leaves it untouched): the session goes back to
  /// watching it, and the song that plays is never started again. The player steps over the
  /// file by itself; the entries after it are judged as at any track change. Returns whether the
  /// session went back (false: nothing plays, the caller continues with the next entry).
  fn mixed_spotify_plays_on(&mut self, obs: &Observation, from_uri: Option<String>) -> bool {
    let Some(session) = self.mixed.session.as_mut() else {
      return false;
    };
    let playing_here = obs.ours
      && obs.playing
      && obs.uri.is_some()
      && obs.context.as_deref() == Some(session.playlist.as_str());
    if !playing_here {
      return false;
    }
    let same = obs.uri == from_uri;
    log::info!(
      "[mixed] the file did not start: the playlist plays on, {}",
      if same {
        "the same song"
      } else {
        "a later song, judged as a track change"
      }
    );
    session.phase = Phase::Spotify;
    session.expect = None;
    // The song before the file is the one the next change is judged against: if the player is
    // still on it nothing changed; if it moved on, the next tick sees a natural change.
    session.last_uri = from_uri;
    session.last_remaining = if same { obs.remaining_ms } else { Some(0) };
    if same {
      session.acted_seq = Some(session.seq);
    }
    session.queued_uri = None;
    session.on_queued = false;
    self.mixed_drop_local();
    true
  }

  /// Whether the walk over broken files is over: as many starts in a row failed as the order has
  /// local entries, so the next local start would only go round again. The session ends with one
  /// message. Why only checked before a local start: a Spotify song after the broken files is
  /// reached first, however many files fail on the way.
  fn mixed_failed_out(&mut self) -> bool {
    let Some(session) = self.mixed.session.as_ref() else {
      return false;
    };
    let locals = session.order.iter().filter(|e| e.is_local()).count();
    if session.failed_starts < locals {
      return false;
    }
    self.mixed_end("every local song failed to start");
    self.set_status_message(
      "None of the local songs could be played: the playlist stopped".to_owned(),
      6,
    );
    true
  }

  /// What follows a local song, at its end or when Next is pressed. `failed`: the file never
  /// started, so repeat one does not repeat it and the walk is bounded (`mixed_failed_out`).
  fn mixed_continue_after_local(
    &mut self,
    entry: Option<usize>,
    pressed: bool,
    failed: bool,
    repeat: Repeat,
  ) {
    // The own queue first.
    if let Some(head) = self.native_queue.first().cloned() {
      match head.uri.as_deref() {
        Some(file) if file.starts_with("file:") => {
          self.mixed_pop_queued_file();
          self.mixed_start_local(None, Some(file.to_owned()), "queued file");
        }
        Some(uri) if uri.starts_with("spotify:track:") => {
          self.mixed_play_queue_head(uri.to_owned())
        }
        _ => {
          // Another source is queued: the session is over and the queue goes on with it (the
          // file is released by the end, so nothing is left holding the sink).
          self.mixed_end("another source is queued");
          self.dispatch(IoEvent::AdvanceNativeQueue);
        }
      }
      return;
    }
    let Some(session) = self.mixed.session.as_mut() else {
      return;
    };
    session.repeat = repeat;
    let current = entry.unwrap_or(session.index);
    let again = repeat == Repeat::One && !pressed && !failed;
    if self.context_switch.is_some() && !again {
      // The list the user asked for next: a song file has no song change that would start it.
      self.start_pending_context_switch();
      return;
    }
    if again && session.resume_at.is_none() {
      // In a shuffle too: repeat one repeats the song that plays, a queued file as well.
      if let Phase::Local { file, .. } = &session.phase {
        let queued = entry.is_none().then(|| file.clone());
        self.mixed_start_local(entry, queued, "repeat one");
      }
      return;
    }
    if session.rolls() {
      session.resume_at = None;
      // The shuffle goes on with Spotify; with no Spotify song in the order there is nothing to
      // go on with.
      if failed && !session.order.iter().any(|e| e.kind == Kind::Spotify) {
        self.mixed_end("every local song failed to start");
        self.set_status_message(
          "None of the local songs could be played: the playlist stopped".to_owned(),
          6,
        );
        return;
      }
      // What Back left ahead of the cursor plays again first, at a natural end as at a press
      // (repeat one at a natural end keeps its own way).
      if (pressed || repeat != Repeat::One) && !failed {
        let item = self
          .mixed
          .session
          .as_mut()
          .and_then(|session| session.line.step_forward());
        if let Some(item) = item {
          log::info!("[mixed] after a local song: forward along what played");
          self.mixed_reach_line_song(item, "next along what played");
          return;
        }
      }
      self.mixed_resume_shuffled();
      return;
    }
    // An edit removed the file's own entry while it played: what followed it comes next.
    if let Some(next) = session.resume_at.take() {
      if session.order.get(next).is_some_and(|e| e.is_local()) {
        if failed && self.mixed_failed_out() {
          return;
        }
        self.mixed_start_local(Some(next), None, "after an edit");
      } else if session.order.get(next).is_some() {
        self.mixed_resume_context(next);
      }
      return;
    }
    let step = if pressed || failed {
      plan::step_next_pressed(&session.order, current, repeat)
    } else {
      plan::step_forward(&session.order, current, repeat)
    };
    match step {
      Step::To(next) if session.order[next].is_local() => {
        if failed && self.mixed_failed_out() {
          return;
        }
        self.mixed_start_local(Some(next), None, "after a local song")
      }
      Step::To(next) => self.mixed_resume_context(next),
      // Handled above.
      Step::Same => {}
      Step::End => {
        if pressed && !failed {
          // A press at the last entry changes nothing.
          return;
        }
        self.mixed_end("the playlist is over");
      }
    }
  }

  /// A queued Spotify song is next: it starts as the corrective start does (the song and the
  /// playlist's following Spotify songs as one list), and the playlist goes on behind it. Why a
  /// list and not the queue's own hand-over: the player under a decoded start has no handed head.
  pub(super) fn mixed_play_queue_head(&mut self, head: String) {
    let Some(session) = self.mixed.session.as_mut() else {
      return;
    };
    let from = match &session.phase {
      Phase::Local { entry, .. } => entry.unwrap_or(session.index),
      Phase::Spotify => session.index,
    };
    let following: Vec<String> = session
      .order
      .iter()
      .enumerate()
      .skip(from + 1)
      .filter(|(_, e)| e.kind == Kind::Spotify)
      .map(|(_, e)| e.uri.clone())
      .filter(|uri| *uri != head)
      .take(CONTINUATION_MAX - 1)
      .collect();
    session.phase = Phase::Spotify;
    session.index = from;
    session.last_uri = None;
    session.last_remaining = None;
    session.queued_uri = Some(head.clone());
    session.on_queued = false;
    session.walk = None;
    session.expect = Some((head.clone(), Instant::now()));
    log::info!("[mixed] a queued Spotify song starts, the playlist follows");
    self.mixed_drop_local();
    let mut uris = vec![head];
    uris.extend(following);
    self.mixed_dispatch_own(IoEvent::StartPlayback(None, Some(uris), Some(0)));
    self.queue_group_is_unknown();
  }

  /// After a local song in a shuffle: Soloist's own shuffle goes on with its next song.
  ///
  /// Why next and then play, not a plain resume: the file was started just before the Spotify
  /// song's end, so a plain resume would replay its last moment. A skip when the player has not
  /// moved on by itself, then play (a skip of a paused player may leave it paused); when the
  /// player already stepped over the end (the pause came late), it only plays.
  fn mixed_resume_shuffled(&mut self) {
    let Some(session) = self.mixed.session.as_mut() else {
      return;
    };
    let from = match &session.phase {
      Phase::Local { from_uri, .. } => from_uri.clone(),
      Phase::Spotify => None,
    };
    let playlist = session.playlist.clone();
    // No Spotify song of this playlist was seen first (a file was clicked, or Next landed on
    // one), or the player last held another playlist: its next song is not this playlist's.
    let elsewhere = session
      .last_context
      .as_deref()
      .is_some_and(|context| context != playlist);
    let plain = from.is_none() || elsewhere || session.off_context;
    session.phase = Phase::Spotify;
    session.expect = None;
    session.queued_uri = None;
    session.on_queued = false;
    session.last_remaining = None;
    self.mixed_drop_local();
    if plain {
      log::info!("[mixed] resume the shuffle: the playlist itself starts");
      if let Some(session) = self.mixed.session.as_mut() {
        session.last_uri = None;
      }
      self.mixed_sync_shuffle("at the resume");
      let switch = self.context_switch.take();
      self.mixed.own_dispatch = true;
      self.start_playback_context(playlist, None);
      self.mixed.own_dispatch = false;
      self.context_switch = switch;
      self.mixed_sync_repeat();
      return;
    }
    let now = self.mixed_spotify_item_uri();
    let moved_on = from.is_some() && now.is_some() && now != from;
    if let Some(session) = self.mixed.session.as_mut() {
      // The song the player ends up on is a new one for the boundary logic.
      session.last_uri = from;
    }
    log::info!(
      "[mixed] resume the shuffle: {}",
      if moved_on {
        "the player had moved on, play"
      } else {
        "skip, then play"
      }
    );
    // Before the skip: with shuffle newly on the skip must land on a random song.
    self.mixed_sync_shuffle("at the resume");
    self.mixed_sync_repeat();
    if !moved_on {
      self.dispatch_spotify_fallback(IoEvent::NextTrack);
    }
    self.dispatch(IoEvent::StartPlayback(None, None, None));
  }

  /// Reaches the song of the line the cursor was just moved to (Back or Next, a natural end).
  /// Returns whether the session took the press: `false` leaves it to the player's own skip.
  fn mixed_reach_line_song(&mut self, item: Played, why: &str) -> bool {
    match item {
      Played::Local(at) => {
        self.mixed_start_local(Some(at), None, why);
        true
      }
      Played::Spotify(uri) => self.mixed_reach_spotify(&uri),
    }
  }

  /// Gets the player to the Spotify song `uri` of the line, disturbing its own shuffled order as
  /// little as possible, in this order:
  /// 1. it already holds the song: seek to the start and resume;
  /// 2. the song is its direct neighbour (`Line::skip_to_here`): its own skip next or previous;
  /// 3. the playlist starts at that song by uri (the player's order begins again there).
  ///
  /// The step is recorded as a [`Walk`], so the songs the player reports on the way, and a
  /// second press before it reports, are not read as new picks; what the player ends on is
  /// accepted by `mixed_watch_spotify`, never fought. Returns `false` where the player's own
  /// skip is left to the usual transport (a Spotify song plays and the neighbour is its skip).
  fn mixed_reach_spotify(&mut self, uri: &str) -> bool {
    let observed = self.mixed_spotify_item_uri();
    let Some(session) = self.mixed.session.as_mut() else {
      return false;
    };
    let Some(at) = plan::find_from(&session.order, uri, 0) else {
      return false;
    };
    let now = Instant::now();
    let on_file = matches!(session.phase, Phase::Local { .. });
    // What the player holds, or will once a step already sent shows.
    let aimed = session
      .walk
      .as_ref()
      .filter(|walk| now.saturating_duration_since(walk.since) < WALK_PATIENCE)
      .map(|walk| walk.uri.clone());
    let holds = aimed.or(observed);
    let skip = session.line.skip_to_here();
    let player_song = session.line.player_song().cloned();
    let off_context = session.off_context;
    session.index = at;
    session.walk = Some(Walk {
      uri: uri.to_owned(),
      since: now,
    });
    // Whatever the player does with it, the track change that follows is the user's.
    session.manual_at = Some(now);
    session.line.player_moved_here();
    if holds.as_deref() == Some(uri) {
      log::info!("[mixed] the player holds the song: back to its start");
      if on_file {
        self.mixed_resume_held(uri.to_owned());
      }
      self.song_progress_ms = 0;
      self.dispatch(IoEvent::Seek(0));
      if on_file {
        self.dispatch(IoEvent::StartPlayback(None, None, None));
      }
      return true;
    }
    // The player's own skip only when the line's knowledge of where it is matches what it says.
    let player_uri = match player_song {
      Some(Played::Spotify(player_uri))
        if !off_context && holds.as_deref() == Some(player_uri.as_str()) =>
      {
        Some(player_uri)
      }
      _ => None,
    };
    if let (Some(skip), Some(player_uri)) = (skip, player_uri) {
      if !on_file {
        log::info!("[mixed] the song is the player's own neighbour: its skip");
        return false;
      }
      log::info!("[mixed] the song is the player's own neighbour: skip, then play");
      self.mixed_resume_held(player_uri);
      self.song_progress_ms = 0;
      match skip {
        plan::Skip::Next => self.dispatch_spotify_fallback(IoEvent::NextTrack),
        plan::Skip::Previous => self.dispatch_spotify_fallback(IoEvent::ForcePreviousTrack),
      }
      self.dispatch(IoEvent::StartPlayback(None, None, None));
      return true;
    }
    self.mixed_latch_local();
    self.mixed_resume_context(at);
    true
  }

  /// The player goes on from the Spotify song `held` after a file: the session watches it again
  /// from that song, and the shuffle and repeat set meanwhile reach it before it moves.
  fn mixed_resume_held(&mut self, held: String) {
    let Some(session) = self.mixed.session.as_mut() else {
      return;
    };
    session.phase = Phase::Spotify;
    session.expect = None;
    session.queued_uri = None;
    session.on_queued = false;
    session.last_remaining = None;
    session.last_uri = Some(held);
    self.mixed_drop_local();
    self.mixed_sync_shuffle("at the resume");
    self.mixed_sync_repeat();
  }

  /// The Spotify item the player holds now (Soloist's own report first).
  fn mixed_spotify_item_uri(&self) -> Option<String> {
    #[cfg(test)]
    if let Some(held) = self.mixed.held_item_for_test.clone() {
      return held;
    }
    self.soloist_reported_uri().or_else(|| {
      crate::infra::media_metadata::tracking_playback_snapshot(self).and_then(|s| s.item_uri)
    })
  }

  /// A Next or Previous press. Returns whether the session took it; `false` leaves it to the
  /// usual transport (which is also what runs when no mixed session exists).
  pub(crate) fn mixed_transport(&mut self, key: Transport) -> bool {
    let Some(session) = self.mixed.session.as_ref() else {
      return false;
    };
    match session.phase.clone() {
      Phase::Local { entry, .. } => self.mixed_local_transport(key, entry),
      Phase::Spotify => self.mixed_spotify_transport(key),
    }
  }

  /// A skip event that reached the local router: ours only while a file of the session plays.
  #[cfg_attr(not(feature = "local-files"), allow(dead_code))]
  pub(crate) fn mixed_transport_for_file(&mut self, key: Transport) -> bool {
    let local = matches!(
      self.mixed.session.as_ref().map(|s| &s.phase),
      Some(Phase::Local { .. })
    );
    local && self.mixed_transport(key)
  }

  fn mixed_local_transport(&mut self, key: Transport, entry: Option<usize>) -> bool {
    let repeat = repeat_of_mode(self.decoded_repeat);
    match key {
      Transport::Next => {
        log::info!("[mixed] next pressed during a local song");
        // Not latched here: a press at the last entry changes nothing, and a latched session
        // would never end. Whatever starts next latches (or takes down) the old session itself.
        self.mixed_continue_after_local(entry, true, false, repeat);
        true
      }
      Transport::Previous | Transport::ForcePrevious => {
        if key == Transport::Previous && self.previous_restarts_decoded() {
          self.dispatch(IoEvent::Seek(0));
          self.song_progress_ms = 0;
          return true;
        }
        let Some(session) = self.mixed.session.as_mut() else {
          return false;
        };
        let current = entry.unwrap_or(session.index);
        if session.rolls() {
          // A shuffle goes back along what played: the cursor moves, what lay ahead stays.
          if let Some(item) = session.line.step_back() {
            log::info!("[mixed] previous pressed during a local song: back along what played");
            self.mixed_reach_line_song(item, "previous");
            return true;
          }
        }
        let target = if session.rolls() {
          None
        } else {
          plan::step_back_pressed(&session.order, current, repeat).map(|at| {
            let local = session.order[at].is_local();
            (at, local)
          })
        };
        match target {
          Some((at, true)) => self.mixed_start_local(Some(at), None, "previous"),
          Some((at, false)) => {
            self.mixed_latch_local();
            self.mixed_resume_context(at)
          }
          // At the front: the song starts again.
          None => match entry {
            Some(entry) => self.mixed_start_local(Some(entry), None, "previous at the front"),
            None => return false,
          },
        }
        true
      }
    }
  }

  fn mixed_spotify_transport(&mut self, key: Transport) -> bool {
    let Some(session) = self.mixed.session.as_ref() else {
      return false;
    };
    // The own queue goes first, and a queued song plays through: the usual transport handles both.
    if !self.native_queue.is_empty() && key == Transport::Next {
      if self
        .native_queue
        .first()
        .and_then(|t| t.uri.as_deref())
        .is_some_and(|u| u.starts_with("file:"))
      {
        let file = self.mixed_pop_queued_file().unwrap_or_default();
        self.mixed_start_local(None, Some(file), "queued file");
        return true;
      }
      return false;
    }
    if key == Transport::Next && self.context_switch.is_some() {
      self.start_pending_context_switch();
      return true;
    }
    if session.off_context && key == Transport::Next {
      return self.mixed_next_off_context();
    }
    // A step of ours that has not shown yet does not hold the next press back: quick presses add up.
    // In a shown (sorted or filtered) list the press counts from the place that start aimed at.
    // So does Next while a start by row is on its way, and after a queued song: the player's own
    // skip knows no song file.
    let on_the_way = session.expect.is_some() && session.walk.is_none() && session.shown.is_none();
    if key != Transport::Next && (session.on_queued || on_the_way) {
      return false;
    }
    let shuffle = session.rolls();
    let repeat = session.repeat;
    match key {
      Transport::Next => {
        if shuffle {
          if repeat == Repeat::One {
            return false;
          }
          let session = self.mixed.session.as_mut().expect("checked above");
          // Back left songs ahead of the cursor: Next goes through exactly those again, and
          // only at the newest end picks something new (the dice are not touched).
          if let Some(item) = session.line.step_forward() {
            log::info!("[mixed] next pressed: forward along what played");
            return self.mixed_reach_line_song(item, "next along what played");
          }
          if plan::unplayed(&session.order, &session.played).0 == 0 {
            session.played.clear();
          }
          let (roll, pick) = self.mixed.dice.take();
          let session = self.mixed.session.as_ref().expect("checked above");
          return match plan::shuffle_pick(&session.order, &session.played, roll, pick) {
            Some(entry) => {
              log::info!("[mixed] next pressed: shuffle inserts a local song");
              self.mixed_start_local(Some(entry), None, "next in a shuffle");
              true
            }
            None => false,
          };
        }
        match plan::step_next_pressed(&session.order, session.index, repeat) {
          Step::To(next) if session.order[next].is_local() => {
            log::info!("[mixed] next pressed: the next entry is local");
            self.mixed_start_local(Some(next), None, "next pressed");
            true
          }
          // A sorted or filtered list: the shown list's next, never the player's own. And with a
          // start on its way, the song after the one it aims at, by name, so presses add up.
          Step::To(next) if session.shown.is_some() || on_the_way => {
            log::info!("[mixed] next pressed: entry {next} of the shown list");
            self.mixed_resume_context(next);
            true
          }
          _ => false,
        }
      }
      Transport::Previous | Transport::ForcePrevious => {
        // The usual transport restarts the song from 3 s on, by the app's clock, and Soloist
        // by its own: the cursor moves only when both say "go back", so a restart never
        // leaves it a song too far back.
        let position = self
          .song_progress_ms
          .max(u128::from(self.soloist_position_ms().unwrap_or(0)));
        if key == Transport::Previous && position >= 3_000 {
          return false;
        }
        let session = self.mixed.session.as_mut().expect("checked above");
        // Whatever the player does with it, the track change that follows is the user's.
        session.manual_at = Some(Instant::now());
        if shuffle {
          // Back along what played: a local song starts, a Spotify one is the player's own skip
          // when it is its neighbour, else it is reached (`mixed_reach_spotify`).
          return match session.line.step_back() {
            Some(item) => {
              log::info!("[mixed] previous pressed: back along what played");
              self.mixed_reach_line_song(item, "previous pressed")
            }
            None => false,
          };
        }
        let shown = session.shown.is_some();
        let target = plan::step_back_pressed(&session.order, session.index, repeat);
        match target {
          Some(at) if session.order[at].is_local() => {
            log::info!("[mixed] previous pressed: the previous entry is local");
            self.mixed_start_local(Some(at), None, "previous pressed");
            true
          }
          // A sorted or filtered list: the shown list's previous, never the player's own.
          Some(at) if shown => {
            log::info!("[mixed] previous pressed: entry {at} of the shown list");
            self.mixed_resume_context(at);
            true
          }
          _ => false,
        }
      }
    }
  }

  /// A queued local file may be accepted while Soloist plays when a mixed session carries it.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub(crate) fn mixed_carries_queued_files(&self) -> bool {
    self.mixed.session.is_some()
  }

  #[cfg(test)]
  fn mixed_resume_shuffled_for_test(&mut self, held: Option<String>) {
    self.mixed.held_item_for_test = Some(held);
    self.mixed_resume_shuffled();
  }

  /// A test of another module says Soloist is the engine.
  #[cfg(test)]
  pub(crate) fn mixed_soloist_for_test(&mut self) {
    self.mixed.soloist_for_test = true;
  }

  /// A hook for `start_queue_head`: the corrective start is spotagui's own.
  pub(super) fn mixed_enter_own(&mut self) -> bool {
    std::mem::replace(&mut self.mixed.own_dispatch, true)
  }

  pub(super) fn mixed_leave_own(&mut self, before: bool) {
    self.mixed.own_dispatch = before;
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::app::test_support::session_free_app;
  use crate::core::test_helpers::queued_track;
  use std::sync::mpsc::Receiver;

  const LIST: &str = "spotify:playlist:p";

  fn sp(name: &str) -> Entry {
    Entry::spotify(format!("spotify:track:{name}"))
  }

  fn lo(name: &str) -> Entry {
    Entry::local(
      format!("spotify:local:{name}"),
      format!("file:///music/{name}.mp3"),
    )
  }

  fn file(name: &str) -> String {
    format!("file:///music/{name}.mp3")
  }

  fn track(name: &str) -> String {
    format!("spotify:track:{name}")
  }

  /// Two Spotify songs, two local ones in a row, then Spotify songs (the user's own case).
  fn two_in_a_row() -> Vec<Entry> {
    vec![sp("r1"), sp("r2"), lo("r3"), lo("r4"), sp("r5"), sp("r6")]
  }

  fn mixed_app() -> (App, Receiver<IoEvent>) {
    let (mut app, rx) = session_free_app();
    app.spotify_connected = true;
    app.enable_queue_delegation();
    // The engine is Soloist: the session exists with no other.
    app.mixed.soloist_for_test = true;
    app.mixed_set_library(true);
    (app, rx)
  }

  fn spotify_obs(name: &str, remaining_ms: u64) -> Observation {
    Observation {
      ours: true,
      uri: Some(track(name)),
      context: Some(LIST.to_owned()),
      remaining_ms: Some(remaining_ms),
      playing: true,
      lead_ms: 400,
      ..Observation::default()
    }
  }

  fn file_obs(name: &str, advancing: bool, finished: bool) -> Observation {
    Observation {
      local: Some(LocalObservation {
        file: Some(file(name)),
        advancing,
        finished,
      }),
      ..Observation::default()
    }
  }

  fn at(app: &mut App, obs: Observation) {
    app.mixed_apply(&obs, Instant::now());
  }

  fn drain(rx: &Receiver<IoEvent>) -> Vec<IoEvent> {
    std::iter::from_fn(|| rx.try_recv().ok()).collect()
  }

  fn is_file_start(event: &IoEvent, name: &str) -> bool {
    matches!(event, IoEvent::StartPlayback(None, Some(uris), Some(0)) if uris == &[file(name)])
  }

  fn is_context_start(event: &IoEvent, name: &str) -> bool {
    matches!(
      event,
      IoEvent::StartPlayback(Some(context), Some(uris), Some(0))
        if context == LIST && uris == &[track(name)]
    )
  }

  #[test]
  fn a_party_guest_ends_its_own_session_and_adopts_none_while_it_follows() {
    let (mut app, rx) = adopted(two_in_a_row(), "r1");
    app.party_park();
    assert_eq!(app.mixed_context(), None);
    // The guest's player is still in its own playlist: nothing starts a file of its own.
    at(&mut app, spotify_obs("r2", 1_000));
    at(&mut app, spotify_obs("r2", 0));
    assert_eq!(app.mixed_context(), None);
    assert_eq!(app.mixed_take_read(), None);
    assert!(!drain(&rx).iter().any(|event| is_file_start(event, "r3")));
  }

  /// A session adopted from a playing Spotify song, as the tick does it.
  fn adopted(order: Vec<Entry>, playing: &str) -> (App, Receiver<IoEvent>) {
    let (mut app, rx) = mixed_app();
    at(&mut app, spotify_obs(playing, 120_000));
    assert_eq!(app.mixed_take_read().as_deref(), Some(LIST));
    app.mixed_order_read(LIST.to_owned(), Some(order));
    at(&mut app, spotify_obs(playing, 119_000));
    assert_eq!(app.mixed_context(), Some(LIST));
    drain(&rx);
    (app, rx)
  }

  #[test]
  fn a_spotify_song_before_two_local_songs_plays_them_and_the_next_song_by_itself() {
    let (mut app, rx) = adopted(two_in_a_row(), "r1");
    at(&mut app, spotify_obs("r1", 200));
    // r2 follows r1 by itself: nothing is inserted at that boundary.
    assert!(drain(&rx).is_empty());
    at(&mut app, spotify_obs("r2", 90_000));
    at(&mut app, spotify_obs("r2", 300));
    let events = drain(&rx);
    assert_eq!(events.len(), 1);
    assert!(is_file_start(&events[0], "r3"));
    // The file plays, then the second one.
    at(&mut app, file_obs("r3", true, true));
    at(&mut app, file_obs("r3", false, false));
    at(&mut app, file_obs("r3", false, true));
    let events = drain(&rx);
    assert_eq!(events.len(), 1);
    assert!(is_file_start(&events[0], "r4"));
    at(&mut app, file_obs("r3", true, true));
    at(&mut app, file_obs("r4", false, false));
    at(&mut app, file_obs("r4", false, true));
    let events = drain(&rx);
    assert_eq!(events.len(), 1);
    assert!(is_context_start(&events[0], "r5"));
    // The playlist is back on r5, and r6 follows by itself.
    at(&mut app, spotify_obs("r5", 100_000));
    at(&mut app, spotify_obs("r5", 300));
    assert!(drain(&rx).is_empty());
    at(&mut app, spotify_obs("r6", 100_000));
    assert_eq!(app.mixed_context(), Some(LIST));
  }

  #[test]
  fn a_click_on_the_second_of_two_local_songs_goes_on_with_the_playlist() {
    let (mut app, rx) = mixed_app();
    app.mixed_play(MixedPlay {
      playlist: LIST.to_owned(),
      order: Some(two_in_a_row()),
      shown: None,
      shuffle: Some(false),
      target: Target::Entry {
        uri: "spotify:local:r4".to_owned(),
        position: Some(3),
        file: Some(file("r4")),
      },
    });
    let events = drain(&rx);
    assert_eq!(events.len(), 1);
    assert!(is_file_start(&events[0], "r4"));
    at(&mut app, file_obs("r4", false, false));
    at(&mut app, file_obs("r4", false, true));
    let events = drain(&rx);
    assert_eq!(events.len(), 1);
    assert!(is_context_start(&events[0], "r5"));
  }

  #[test]
  fn a_click_on_a_spotify_row_starts_it_in_its_context_and_inserts_the_files_later() {
    let (mut app, rx) = mixed_app();
    app.mixed_play(MixedPlay {
      playlist: LIST.to_owned(),
      order: Some(two_in_a_row()),
      shown: None,
      shuffle: Some(false),
      target: Target::Entry {
        uri: track("r2"),
        position: Some(1),
        file: None,
      },
    });
    let events = drain(&rx);
    assert_eq!(events.len(), 1);
    assert!(is_context_start(&events[0], "r2"));
    // The old song may still be reported for a moment: nothing is judged until r2 shows.
    at(&mut app, spotify_obs("old", 100_000));
    at(&mut app, spotify_obs("r2", 100_000));
    at(&mut app, spotify_obs("r2", 250));
    assert!(is_file_start(&drain(&rx)[0], "r3"));
  }

  #[test]
  fn the_play_button_starts_a_local_first_entry_and_then_the_playlist() {
    let (mut app, rx) = mixed_app();
    app.mixed_play(MixedPlay {
      playlist: LIST.to_owned(),
      order: Some(vec![lo("a"), sp("b"), sp("c")]),
      shown: None,
      shuffle: Some(false),
      target: Target::First,
    });
    assert!(is_file_start(&drain(&rx)[0], "a"));
    at(&mut app, file_obs("a", false, false));
    at(&mut app, file_obs("a", false, true));
    assert!(is_context_start(&drain(&rx)[0], "b"));
  }

  #[test]
  fn the_play_button_with_a_spotify_first_entry_starts_the_plain_context() {
    let (mut app, rx) = mixed_app();
    app.mixed_play(MixedPlay {
      playlist: LIST.to_owned(),
      order: Some(vec![sp("a"), lo("b")]),
      shown: None,
      shuffle: Some(false),
      target: Target::First,
    });
    assert!(is_context_start(&drain(&rx)[0], "a"));
  }

  #[test]
  fn the_play_button_with_shuffle_on_starts_the_plain_context_whatever_comes_first() {
    let (mut app, rx) = mixed_app();
    app.mixed_play(MixedPlay {
      playlist: LIST.to_owned(),
      order: Some(vec![lo("a"), sp("b"), sp("c")]),
      shown: None,
      shuffle: Some(true),
      target: Target::First,
    });
    assert!(matches!(
      drain(&rx)[0],
      IoEvent::StartPlayback(Some(ref context), None, None) if context == LIST
    ));
  }

  #[test]
  fn a_playlist_never_opened_waits_for_its_order_and_then_starts_once() {
    let (mut app, rx) = mixed_app();
    app.mixed_play(MixedPlay {
      playlist: LIST.to_owned(),
      order: None,
      shown: None,
      shuffle: Some(false),
      target: Target::First,
    });
    assert!(drain(&rx).is_empty());
    assert_eq!(app.mixed_take_read().as_deref(), Some(LIST));
    app.mixed_order_read(LIST.to_owned(), Some(vec![lo("a"), sp("b")]));
    let events = drain(&rx);
    assert_eq!(events.len(), 1);
    assert!(is_file_start(&events[0], "a"));
  }

  #[test]
  fn losing_the_library_ends_a_running_session_and_drops_a_waiting_start_and_its_read() {
    // A running session ends, and nothing new is asked for.
    let (mut app, rx) = adopted(vec![sp("a"), lo("x"), sp("b")], "a");
    app.mixed_set_library(false);
    assert_eq!(app.mixed_context(), None);
    assert!(!app.mixed_library_ready());
    assert_eq!(app.mixed_take_read(), None);
    at(&mut app, spotify_obs("a", 1_000));
    assert!(drain(&rx).is_empty(), "no hook acts without a library");
    // A start that waits for its order is dropped with the library.
    let (mut app, rx) = mixed_app();
    app.mixed_play(MixedPlay {
      playlist: LIST.to_owned(),
      order: None,
      shown: None,
      shuffle: None,
      target: Target::First,
    });
    app.mixed_set_library(false);
    assert_eq!(app.mixed_take_read(), None);
    app.mixed_order_read(LIST.to_owned(), Some(vec![lo("a"), sp("b")]));
    assert!(drain(&rx).is_empty(), "the late order starts nothing");
    assert_eq!(app.mixed_context(), None);
  }

  #[test]
  fn a_playlist_that_cannot_be_read_starts_plainly() {
    let (mut app, rx) = mixed_app();
    app.mixed_play(MixedPlay {
      playlist: LIST.to_owned(),
      order: None,
      shown: None,
      shuffle: Some(false),
      target: Target::First,
    });
    app.mixed_take_read();
    app.mixed_order_read(LIST.to_owned(), None);
    assert!(matches!(
      drain(&rx)[0],
      IoEvent::StartPlayback(Some(ref context), None, None) if context == LIST
    ));
    assert!(app.mixed_context().is_none());
    // And it is not read again and again.
    at(&mut app, spotify_obs("x", 100_000));
    assert!(app.mixed_take_read().is_none());
  }

  #[test]
  fn a_playlist_without_a_local_song_starts_plainly_and_costs_one_read() {
    let (mut app, rx) = mixed_app();
    at(&mut app, spotify_obs("a", 100_000));
    assert_eq!(app.mixed_take_read().as_deref(), Some(LIST));
    app.mixed_order_read(LIST.to_owned(), Some(vec![sp("a"), sp("b")]));
    for _ in 0..3 {
      at(&mut app, spotify_obs("a", 100_000));
      at(&mut app, spotify_obs("a", 200));
    }
    assert!(app.mixed_take_read().is_none());
    assert!(app.mixed_context().is_none());
    assert!(drain(&rx).is_empty());
    assert!(app.mixed_known_without_local(LIST));
  }

  #[test]
  fn the_boundary_acts_once_per_song_and_never_while_paused() {
    let (mut app, rx) = adopted(two_in_a_row(), "r2");
    let mut paused = spotify_obs("r2", 100);
    paused.playing = false;
    at(&mut app, paused);
    assert!(drain(&rx).is_empty());
    at(&mut app, spotify_obs("r2", 380));
    at(&mut app, spotify_obs("r2", 130));
    at(&mut app, spotify_obs("r2", 20));
    assert_eq!(drain(&rx).len(), 1);
  }

  #[test]
  fn a_song_with_an_unknown_length_never_fires_a_boundary() {
    let (mut app, rx) = adopted(two_in_a_row(), "r2");
    let mut obs = spotify_obs("r2", 0);
    obs.remaining_ms = None;
    at(&mut app, obs);
    assert!(drain(&rx).is_empty());
  }

  #[test]
  fn a_track_change_that_skipped_due_local_songs_starts_them_late() {
    let (mut app, rx) = adopted(two_in_a_row(), "r2");
    // The boundary was missed: the player is at r5 right after r2's end.
    at(&mut app, spotify_obs("r2", 700));
    at(&mut app, spotify_obs("r5", 200_000));
    let events = drain(&rx);
    assert_eq!(events.len(), 1);
    assert!(is_file_start(&events[0], "r3"));
    // After both files the playlist resumes at r5, the song the player had gone to.
    at(&mut app, file_obs("r3", false, false));
    at(&mut app, file_obs("r3", false, true));
    assert!(is_file_start(&drain(&rx)[0], "r4"));
    at(&mut app, file_obs("r3", true, true));
    at(&mut app, file_obs("r4", false, false));
    at(&mut app, file_obs("r4", false, true));
    assert!(is_context_start(&drain(&rx)[0], "r5"));
  }

  #[test]
  fn a_jump_far_from_the_end_is_no_missed_boundary() {
    let (mut app, rx) = adopted(two_in_a_row(), "r1");
    at(&mut app, spotify_obs("r1", 100_000));
    at(&mut app, spotify_obs("r5", 200_000));
    assert!(drain(&rx).is_empty());
    assert_eq!(app.mixed_context(), Some(LIST));
  }

  #[test]
  fn a_song_outside_the_playlist_ends_the_session() {
    let (mut app, rx) = adopted(two_in_a_row(), "r1");
    at(&mut app, spotify_obs("elsewhere", 100_000));
    assert!(app.mixed_context().is_none());
    assert!(drain(&rx).is_empty());
  }

  #[test]
  fn next_on_a_song_before_a_local_one_plays_the_file_and_on_a_spotify_one_leaves_it() {
    let (mut app, rx) = adopted(two_in_a_row(), "r2");
    assert!(app.mixed_transport(MixedTransport::Next));
    assert!(is_file_start(&drain(&rx)[0], "r3"));
    let (mut app, rx) = adopted(two_in_a_row(), "r1");
    assert!(!app.mixed_transport(MixedTransport::Next));
    assert!(drain(&rx).is_empty());
  }

  #[test]
  fn next_and_previous_walk_the_order_across_a_local_stretch() {
    let (mut app, rx) = adopted(two_in_a_row(), "r2");
    assert!(app.mixed_transport(MixedTransport::Next));
    assert!(is_file_start(&drain(&rx)[0], "r3"));
    at(&mut app, file_obs("r3", false, false));
    assert!(app.mixed_transport(MixedTransport::Next));
    assert!(is_file_start(&drain(&rx)[0], "r4"));
    at(&mut app, file_obs("r4", false, false));
    // Previous steps back across the files, and from the first one to the Spotify song before.
    app.song_progress_ms = 500;
    assert!(app.mixed_transport(MixedTransport::Previous));
    assert!(is_file_start(&drain(&rx)[0], "r3"));
    at(&mut app, file_obs("r3", false, false));
    assert!(app.mixed_transport(MixedTransport::Previous));
    let events = drain(&rx);
    assert!(is_context_start(&events[0], "r2"));
    // Next from the last file resumes the playlist at the next Spotify song.
    let (mut app, rx) = adopted(two_in_a_row(), "r2");
    app.mixed_transport(MixedTransport::Next);
    app.mixed_transport(MixedTransport::Next);
    drain(&rx);
    at(&mut app, file_obs("r4", false, false));
    assert!(app.mixed_transport(MixedTransport::Next));
    assert!(is_context_start(&drain(&rx)[0], "r5"));
  }

  #[test]
  fn previous_past_three_seconds_restarts_a_file_and_leaves_a_spotify_song_to_the_usual_restart() {
    let (mut app, rx) = adopted(two_in_a_row(), "r5");
    app.song_progress_ms = 10_000;
    assert!(!app.mixed_transport(MixedTransport::Previous));
    app.song_progress_ms = 1_000;
    assert!(app.mixed_transport(MixedTransport::Previous));
    assert!(is_file_start(&drain(&rx)[0], "r4"));
    at(&mut app, file_obs("r4", false, false));
    app.song_progress_ms = 10_000;
    assert!(app.mixed_transport(MixedTransport::Previous));
    assert!(matches!(drain(&rx)[0], IoEvent::Seek(0)));
    // A forced previous steps back at once, whatever the position.
    assert!(app.mixed_transport(MixedTransport::ForcePrevious));
    assert!(is_file_start(&drain(&rx)[0], "r3"));
  }

  #[test]
  fn previous_before_a_spotify_song_follows_the_playlist_when_the_entry_before_is_spotify() {
    let (mut app, rx) = adopted(two_in_a_row(), "r2");
    app.song_progress_ms = 500;
    // r1 is Spotify: the usual previous takes it.
    assert!(!app.mixed_transport(MixedTransport::Previous));
    assert!(drain(&rx).is_empty());
  }

  #[test]
  fn repeat_all_wraps_from_a_last_spotify_song_to_a_first_local_one() {
    let order = vec![lo("a"), sp("b"), sp("c")];
    let (mut app, rx) = adopted(order, "b");
    let mut obs = spotify_obs("c", 100_000);
    obs.repeat = Repeat::All;
    at(&mut app, obs.clone());
    obs.remaining_ms = Some(300);
    at(&mut app, obs);
    assert!(is_file_start(&drain(&rx)[0], "a"));
    // After the last file's turn the loop is whole: the file is the first and Spotify follows.
    at(&mut app, file_obs("a", false, false));
    app.decoded_repeat = RepeatMode::Context;
    let mut ended = file_obs("a", false, true);
    ended.decoded_repeat = Repeat::All;
    at(&mut app, ended);
    assert!(is_context_start(&drain(&rx)[0], "b"));
  }

  #[test]
  fn repeat_one_never_inserts_at_a_boundary_and_replays_a_file() {
    let (mut app, rx) = adopted(two_in_a_row(), "r2");
    let mut obs = spotify_obs("r2", 300);
    obs.repeat = Repeat::One;
    at(&mut app, obs);
    assert!(drain(&rx).is_empty());
    let (mut app, rx) = adopted(two_in_a_row(), "r2");
    app.mixed_transport(MixedTransport::Next);
    drain(&rx);
    at(&mut app, file_obs("r3", false, false));
    let mut ended = file_obs("r3", false, true);
    ended.decoded_repeat = Repeat::One;
    at(&mut app, ended);
    assert!(is_file_start(&drain(&rx)[0], "r3"));
  }

  #[test]
  fn a_playlist_ending_with_a_local_song_stops_after_it() {
    let (mut app, rx) = adopted(vec![sp("a"), lo("b")], "a");
    at(&mut app, spotify_obs("a", 300));
    assert!(is_file_start(&drain(&rx)[0], "b"));
    at(&mut app, file_obs("b", false, false));
    at(&mut app, file_obs("b", false, true));
    assert!(drain(&rx).is_empty());
    assert!(app.mixed_context().is_none());
  }

  #[test]
  fn a_local_entry_with_no_file_is_stepped_over() {
    let order = vec![sp("a"), Entry::skipped("spotify:local:gone"), sp("b")];
    let (mut app, rx) = adopted_with_no_local_needed(order);
    at(&mut app, spotify_obs("a", 300));
    assert!(drain(&rx).is_empty());
  }

  /// A mix that holds one local song elsewhere, so the session is adopted.
  fn adopted_with_no_local_needed(mut order: Vec<Entry>) -> (App, Receiver<IoEvent>) {
    order.push(lo("z"));
    adopted(order, "a")
  }

  #[test]
  fn a_playlist_with_a_song_twice_finds_the_next_copy_forward() {
    let order = vec![sp("a"), lo("x"), sp("a"), sp("b")];
    let (mut app, rx) = adopted(order, "a");
    // The same song again: the second copy, whose next entry is Spotify.
    at(&mut app, spotify_obs("a", 1_000));
    at(&mut app, spotify_obs("x2", 1_000));
    drain(&rx);
    let order = vec![sp("a"), lo("x"), sp("a"), sp("b")];
    let (mut app, rx) = adopted(order, "a");
    at(&mut app, spotify_obs("a", 300));
    assert!(is_file_start(&drain(&rx)[0], "x"));
    at(&mut app, file_obs("x", false, false));
    at(&mut app, file_obs("x", false, true));
    // The context starts at the second copy's song: the uri names it.
    assert!(is_context_start(&drain(&rx)[0], "a"));
  }

  #[test]
  fn a_start_that_is_not_ours_ends_the_session() {
    let (mut app, _rx) = adopted(two_in_a_row(), "r1");
    app.dispatch(IoEvent::StartPlayback(
      Some("spotify:playlist:other".into()),
      None,
      None,
    ));
    assert!(app.mixed_context().is_none());
    let (mut app, _rx) = adopted(two_in_a_row(), "r1");
    app.dispatch(IoEvent::StartPlayback(None, Some(vec![file("z")]), Some(0)));
    assert!(app.mixed_context().is_none());
    let (mut app, _rx) = adopted(two_in_a_row(), "r1");
    app.dispatch(IoEvent::TransferPlaybackToDevice("d".into(), false));
    assert!(app.mixed_context().is_none());
  }

  #[test]
  fn a_pause_resume_or_volume_keeps_the_session() {
    let (mut app, _rx) = adopted(two_in_a_row(), "r1");
    app.dispatch(IoEvent::PausePlayback);
    app.dispatch(IoEvent::StartPlayback(None, None, None));
    app.dispatch(IoEvent::ChangeVolume(30));
    app.dispatch(IoEvent::Seek(1_000));
    assert_eq!(app.mixed_context(), Some(LIST));
  }

  #[test]
  fn our_own_starts_do_not_end_the_session_or_cancel_a_pending_switch() {
    let (mut app, rx) = adopted(two_in_a_row(), "r2");
    assert!(app.request_context_switch("spotify:playlist:next".into(), "Next".into()));
    at(&mut app, spotify_obs("r2", 300));
    assert!(is_file_start(&drain(&rx)[0], "r3"));
    assert!(app.pending_context_switch().is_some());
    assert_eq!(app.mixed_context(), Some(LIST));
    // The user's own start of another playlist does end it.
    app.dispatch(IoEvent::StartPlayback(
      Some("spotify:playlist:manual".into()),
      None,
      None,
    ));
    assert!(app.mixed_context().is_none());
  }

  #[test]
  fn the_window_start_drops_a_pending_switch_like_any_start() {
    let (mut app, _rx) = mixed_app();
    app.request_context_switch("spotify:playlist:next".into(), "Next".into());
    app.mixed_play(MixedPlay {
      playlist: LIST.to_owned(),
      order: Some(vec![lo("a"), sp("b")]),
      shown: None,
      shuffle: Some(false),
      target: Target::First,
    });
    assert!(app.pending_context_switch().is_none());
    assert_eq!(app.mixed_context(), Some(LIST));
  }

  #[test]
  fn another_player_taking_the_sound_ends_the_session() {
    let (mut app, _rx) = adopted(two_in_a_row(), "r1");
    let mut obs = spotify_obs("r1", 100_000);
    obs.ours = false;
    at(&mut app, obs);
    assert!(app.mixed_context().is_none());
  }

  #[test]
  fn a_queued_spotify_song_goes_first_and_the_playlist_goes_on_after_it() {
    let (mut app, rx) = adopted(two_in_a_row(), "r2");
    app.native_queue.push(queued_track(&track("q"), "q"));
    // At r2's end the queued song is next: nothing is inserted.
    at(&mut app, spotify_obs("r2", 300));
    assert!(drain(&rx).is_empty());
    // The queued song plays (the driver popped it); its end is the boundary for r3.
    app.native_queue.clear();
    app.mixed_note_queued_start(&track("q"));
    at(&mut app, spotify_obs("q", 100_000));
    at(&mut app, spotify_obs("q", 300));
    assert!(is_file_start(&drain(&rx)[0], "r3"));
  }

  #[test]
  fn next_from_a_queued_song_plays_the_local_row_the_players_own_skip_would_pass() {
    let (mut app, rx) = adopted(two_in_a_row(), "r2");
    app.native_queue.push(queued_track(&track("q"), "q"));
    at(&mut app, spotify_obs("r2", 300));
    app.native_queue.clear();
    app.mixed_note_queued_start(&track("q"));
    at(&mut app, spotify_obs("q", 100_000));
    drain(&rx);
    assert!(app.mixed_transport(Transport::Next));
    assert!(is_file_start(&drain(&rx)[0], "r3"));
  }

  #[test]
  fn a_queued_spotify_song_after_a_local_one_starts_with_the_playlist_behind_it() {
    let (mut app, rx) = adopted(two_in_a_row(), "r2");
    at(&mut app, spotify_obs("r2", 300));
    drain(&rx);
    app.native_queue.push(queued_track(&track("q"), "q"));
    at(&mut app, file_obs("r3", false, false));
    at(&mut app, file_obs("r3", false, true));
    let events = drain(&rx);
    match &events[0] {
      IoEvent::StartPlayback(None, Some(uris), Some(0)) => {
        // The queued song, then the playlist's Spotify songs after the file.
        assert_eq!(uris[0], track("q"));
        assert_eq!(uris[1..], [track("r5"), track("r6")]);
      }
      _ => panic!("expected the queued song's start"),
    }
    // It plays, the playlist's place stays at the local song, and r5 comes by itself.
    app.native_queue.clear();
    app.mixed_note_queued_start(&track("q"));
    at(&mut app, spotify_obs("q", 100_000));
    at(&mut app, spotify_obs("r5", 100_000));
    assert_eq!(app.mixed_context(), Some(LIST));
  }

  /// A Spotify song queued while the file r3 played, and playing now: Soloist holds it alone.
  fn queued_after_a_file(shuffle: bool) -> (App, Receiver<IoEvent>) {
    let (mut app, rx) = adopted(vec![sp("r1"), sp("r2"), lo("r3"), sp("r5"), sp("r6")], "r2");
    at(&mut app, spotify_obs("r2", 300));
    app.native_queue.push(queued_track(&track("q"), "q"));
    at(&mut app, file_obs("r3", false, false));
    at(&mut app, file_obs("r3", false, true));
    app.native_queue.clear();
    app.mixed_note_queued_start(&track("q"));
    at(&mut app, q_obs(100_000, shuffle));
    assert_eq!(app.mixed_context(), Some(LIST));
    drain(&rx);
    (app, rx)
  }

  fn q_obs(remaining_ms: u64, shuffle: bool) -> Observation {
    let mut obs = spotify_obs("q", remaining_ms);
    obs.context = Some(track("q"));
    obs.shuffle = shuffle;
    obs
  }

  #[test]
  fn after_a_queued_song_behind_a_file_the_playlist_goes_on_by_a_start_of_ours() {
    let (mut app, rx) = queued_after_a_file(false);
    at(&mut app, q_obs(300, false));
    let events = drain(&rx);
    assert!(events.iter().any(|event| is_context_start(event, "r5")));
    // The queued song's last moment is no song of its own, and r6 is the player's again.
    at(&mut app, q_obs(100, false));
    at(&mut app, spotify_obs("r5", 100_000));
    at(&mut app, spotify_obs("r5", 300));
    assert!(drain(&rx).is_empty());
    assert_eq!(app.mixed_context(), Some(LIST));
  }

  #[test]
  fn next_on_a_queued_song_behind_a_file_goes_back_into_the_playlist() {
    let (mut app, rx) = queued_after_a_file(false);
    assert!(app.mixed_transport(Transport::Next));
    assert!(drain(&rx).iter().any(|event| is_context_start(event, "r5")));
  }

  #[test]
  fn a_shuffle_goes_back_into_the_playlist_after_a_queued_song_behind_a_file() {
    let (mut app, rx) = queued_after_a_file(true);
    app.mixed.dice.script = vec![0.99, 0.0];
    at(&mut app, q_obs(300, true));
    let started = drain(&rx).into_iter().any(|event| {
      matches!(event, IoEvent::StartPlayback(Some(context), Some(uris), _)
        if context == LIST && uris.len() == 1)
    });
    assert!(started);
    at(&mut app, q_obs(100, true));
    assert_eq!(
      app.mixed_context(),
      Some(LIST),
      "the start may take its time"
    );
  }

  #[test]
  fn a_context_switch_waiting_behind_a_queued_song_after_a_file_starts_at_its_end() {
    let (mut app, rx) = queued_after_a_file(false);
    assert!(app.request_context_switch("spotify:playlist:next".into(), "Next".into()));
    at(&mut app, q_obs(300, false));
    let events = drain(&rx);
    assert!(matches!(
      &events[..],
      [IoEvent::StartPlayback(Some(context), None, None)] if context == "spotify:playlist:next"
    ));
  }

  #[test]
  fn a_queued_local_file_starts_at_the_next_boundary_and_the_playlist_goes_on() {
    let (mut app, rx) = adopted(vec![sp("a"), sp("b"), sp("c"), lo("z")], "a");
    app.native_queue.push(queued_track(&file("q"), "q"));
    at(&mut app, spotify_obs("a", 300));
    assert!(is_file_start(&drain(&rx)[0], "q"));
    assert!(app.native_queue.is_empty());
    at(&mut app, file_obs("q", false, false));
    at(&mut app, file_obs("q", false, true));
    // The playlist goes on with the song after a.
    assert!(is_context_start(&drain(&rx)[0], "b"));
  }

  #[test]
  fn a_shuffle_inserts_a_local_song_at_a_boundary_and_goes_on_with_the_players_next() {
    let order = vec![sp("a"), sp("b"), lo("z")];
    let (mut app, rx) = adopted(order, "a");
    app.mixed.dice.script = vec![0.0, 0.0];
    let mut obs = spotify_obs("a", 300);
    obs.shuffle = true;
    at(&mut app, obs);
    let events = drain(&rx);
    assert!(is_file_start(&events[0], "z"));
    // The file ends: the player skips to its next song and plays.
    at(&mut app, file_obs("z", false, false));
    at(&mut app, file_obs("z", false, true));
    let events = drain(&rx);
    assert!(matches!(events[0], IoEvent::NextTrack));
    assert!(matches!(
      events[1],
      IoEvent::StartPlayback(None, None, None)
    ));
  }

  #[test]
  fn a_shuffle_that_rolls_high_goes_on_with_spotify() {
    let (mut app, rx) = adopted(vec![sp("a"), sp("b"), sp("c"), lo("z")], "a");
    app.mixed.dice.script = vec![0.99, 0.0];
    let mut obs = spotify_obs("a", 300);
    obs.shuffle = true;
    at(&mut app, obs);
    assert!(drain(&rx).is_empty());
  }

  #[test]
  fn each_local_song_of_a_shuffle_plays_once_per_round() {
    let order = vec![sp("a"), sp("b"), lo("x"), lo("y")];
    let (mut app, rx) = adopted(order, "a");
    let mut heard = Vec::new();
    for round in 0..6 {
      // Every boundary rolls "insert".
      app.mixed.dice.script = vec![0.0, 0.0];
      let name = if round % 2 == 0 { "a" } else { "b" };
      let mut obs = spotify_obs(name, 100_000);
      obs.shuffle = true;
      at(&mut app, obs.clone());
      obs.remaining_ms = Some(300);
      at(&mut app, obs);
      for event in drain(&rx) {
        if let IoEvent::StartPlayback(None, Some(uris), Some(0)) = event {
          heard.push(uris[0].clone());
          // The file plays and ends; the shuffle goes on.
          at(&mut app, file_obs("q", true, true));
          let latest = uris[0]
            .rsplit('/')
            .next()
            .unwrap()
            .trim_end_matches(".mp3")
            .to_owned();
          at(&mut app, file_obs(&latest, false, false));
          at(&mut app, file_obs(&latest, false, true));
          drain(&rx);
        }
      }
    }
    // Two local songs: heard once each within the round, not twice before both.
    assert_eq!(&heard[..2].iter().collect::<HashSet<_>>().len(), &2);
  }

  #[test]
  fn previous_from_a_local_song_in_a_shuffle_goes_to_the_song_before_it() {
    let order = vec![sp("a"), sp("b"), lo("z")];
    let (mut app, rx) = adopted(order, "a");
    app.mixed.dice.script = vec![0.0, 0.0];
    let mut obs = spotify_obs("a", 300);
    obs.shuffle = true;
    at(&mut app, obs);
    drain(&rx);
    at(&mut app, file_obs("z", false, false));
    app.song_progress_ms = 100;
    assert!(app.mixed_transport(MixedTransport::Previous));
    assert!(is_context_start(&drain(&rx)[0], "a"));
  }

  #[test]
  fn a_late_pause_after_the_player_changed_tracks_resumes_without_skipping() {
    let (mut app, rx) = adopted(vec![sp("a"), sp("b"), lo("z")], "a");
    app.mixed.dice.script = vec![0.0, 0.0];
    let mut obs = spotify_obs("a", 300);
    obs.shuffle = true;
    at(&mut app, obs);
    drain(&rx);
    // The player went to its next song before the pause landed: the item it holds is not a's.
    if let Some(session) = app.mixed.session.as_mut() {
      if let Phase::Local { from_uri, .. } = &mut session.phase {
        *from_uri = Some(track("a"));
      }
    }
    app.mixed_resume_shuffled_for_test(Some(track("b")));
    let events = drain(&rx);
    assert!(matches!(
      events[0],
      IoEvent::StartPlayback(None, None, None)
    ));
    assert_eq!(events.len(), 1);
  }

  #[test]
  fn a_start_that_never_shows_is_given_up_and_tracks_are_judged_again() {
    let (mut app, _rx) = mixed_app();
    app.mixed_play(MixedPlay {
      playlist: LIST.to_owned(),
      order: Some(two_in_a_row()),
      shown: None,
      shuffle: Some(false),
      target: Target::Entry {
        uri: track("r2"),
        position: Some(1),
        file: None,
      },
    });
    let late = Instant::now() + START_PATIENCE + Duration::from_secs(1);
    app.mixed_apply(&spotify_obs("r1", 100_000), late);
    assert_eq!(app.mixed_context(), Some(LIST));
  }

  #[test]
  fn a_local_start_that_fails_moves_on_to_the_next_entry() {
    let (mut app, rx) = adopted(two_in_a_row(), "r2");
    app.mixed_transport(MixedTransport::Next);
    drain(&rx);
    // The old session stays latched and nothing new ever shows.
    let late = Instant::now() + START_PATIENCE + Duration::from_secs(1);
    app.mixed_apply(&file_obs("r2", true, true), late);
    assert!(is_file_start(&drain(&rx)[0], "r4"));
  }

  #[test]
  fn no_session_means_no_events_and_the_usual_transport() {
    let (mut app, rx) = session_free_app();
    app.mixed_tick();
    assert!(!app.mixed_transport(MixedTransport::Next));
    assert!(!app.mixed_transport(MixedTransport::Previous));
    assert!(!app.mixed_transport(MixedTransport::ForcePrevious));
    assert!(drain(&rx).is_empty());
    // A library alone costs nothing until a playlist plays.
    let (mut app, rx) = mixed_app();
    at(&mut app, Observation::default());
    assert!(drain(&rx).is_empty());
    assert!(app.mixed_take_read().is_none());
  }

  #[test]
  fn a_start_from_the_local_files_page_is_not_a_mixed_session() {
    let (mut app, rx) = mixed_app();
    app.start_playback_uris(vec![file("a"), file("b")], Some(0));
    assert!(app.mixed_context().is_none());
    assert!(matches!(
      drain(&rx)[0],
      IoEvent::StartPlayback(None, Some(_), Some(0))
    ));
    assert!(!app.mixed_transport(MixedTransport::Next));
  }

  #[test]
  fn an_edit_of_the_playlist_reads_its_order_again_a_moment_later() {
    let (mut app, _rx) = adopted(two_in_a_row(), "r1");
    app.mixed_playlist_edited(LIST);
    assert!(app.mixed_take_read().is_none());
    app.mixed.refresh_after = Some((LIST.to_owned(), Instant::now()));
    app.mixed_tick();
    assert_eq!(app.mixed_take_read().as_deref(), Some(LIST));
    // The fresh order keeps the place: r1 still plays, the order has a new song up front.
    let mut fresh = vec![sp("new")];
    fresh.extend(two_in_a_row());
    app.mixed_order_read(LIST.to_owned(), Some(fresh));
    at(&mut app, spotify_obs("r1", 100_000));
    at(&mut app, spotify_obs("r2", 300));
    assert!(drain(&_rx).iter().any(|e| is_file_start(e, "r3")));
  }

  #[test]
  fn a_changed_library_forgets_what_it_knew() {
    let (mut app, _rx) = adopted(two_in_a_row(), "r1");
    app.mixed_set_library(true);
    assert_eq!(app.mixed_take_read().as_deref(), Some(LIST));
  }

  #[test]
  fn a_sorted_start_without_a_matched_local_song_is_the_plain_sorted_list_start() {
    let (mut app, rx) = mixed_app();
    app.mixed_play(MixedPlay {
      playlist: LIST.to_owned(),
      order: Some(vec![sp("c"), Entry::skipped("spotify:local:gone"), sp("a")]),
      shown: Some(Some("title".to_owned())),
      shuffle: Some(false),
      target: Target::Entry {
        uri: track("a"),
        position: Some(2),
        file: None,
      },
    });
    match &drain(&rx)[0] {
      IoEvent::StartPlayback(None, Some(uris), Some(1)) => {
        assert_eq!(uris, &[track("c"), track("a")]);
      }
      _ => panic!("expected the sorted list start"),
    }
    assert!(app.mixed_context().is_none());
  }

  #[test]
  fn a_sorted_view_resumes_with_the_shown_order_and_its_sort() {
    let (mut app, rx) = mixed_app();
    let shown = vec![sp("c"), lo("y"), sp("a")];
    app.mixed_play(MixedPlay {
      playlist: LIST.to_owned(),
      order: Some(shown),
      shown: Some(Some("title".to_owned())),
      shuffle: Some(false),
      target: Target::Entry {
        uri: "spotify:local:y".to_owned(),
        position: Some(1),
        file: Some(file("y")),
      },
    });
    assert!(is_file_start(&drain(&rx)[0], "y"));
    at(&mut app, file_obs("y", false, false));
    at(&mut app, file_obs("y", false, true));
    match &drain(&rx)[0] {
      IoEvent::StartPlayback(None, Some(uris), Some(1)) => {
        assert_eq!(uris, &[track("c"), track("a")]);
      }
      _ => panic!("expected the ordered start at the shown a"),
    }
  }

  #[test]
  fn a_shuffle_after_a_clicked_local_song_starts_the_playlist_itself() {
    let (mut app, rx) = mixed_app();
    app.mixed_play(MixedPlay {
      playlist: LIST.to_owned(),
      order: Some(vec![sp("a"), lo("z"), sp("b")]),
      shown: None,
      shuffle: Some(true),
      target: Target::Entry {
        uri: "spotify:local:z".to_owned(),
        position: Some(1),
        file: Some(file("z")),
      },
    });
    assert!(is_file_start(&drain(&rx)[0], "z"));
    at(&mut app, file_obs("z", false, false));
    at(&mut app, file_obs("z", false, true));
    let events = drain(&rx);
    assert_eq!(events.len(), 1, "no skip of whatever the player held");
    assert!(matches!(
      events[0],
      IoEvent::StartPlayback(Some(ref context), None, None) if context == LIST
    ));
  }

  #[test]
  fn a_shuffle_after_a_song_of_another_context_starts_the_playlist_itself() {
    let (mut app, rx) = adopted(vec![sp("a"), sp("b"), lo("z")], "a");
    app.mixed.dice.script = vec![0.0, 0.0];
    let mut obs = spotify_obs("a", 300);
    obs.shuffle = true;
    at(&mut app, obs);
    drain(&rx);
    if let Some(session) = app.mixed.session.as_mut() {
      session.last_context = Some("spotify:album:other".to_owned());
    }
    at(&mut app, file_obs("z", false, false));
    at(&mut app, file_obs("z", false, true));
    let events = drain(&rx);
    assert!(matches!(
      events[0],
      IoEvent::StartPlayback(Some(ref context), None, None) if context == LIST
    ));
  }

  /// A file plays at entry `at` of `order`, as after a boundary.
  fn playing_file(order: Vec<Entry>, at: usize, name: &str) -> (App, Receiver<IoEvent>) {
    let (mut app, rx) = mixed_app();
    app.mixed_play(MixedPlay {
      playlist: LIST.to_owned(),
      order: Some(order),
      shown: None,
      shuffle: Some(false),
      target: Target::Entry {
        uri: format!("spotify:local:{name}"),
        position: Some(at),
        file: Some(file(name)),
      },
    });
    assert!(is_file_start(&drain(&rx)[0], name));
    app.mixed.want_read = None;
    at_file(&mut app, name);
    (app, rx)
  }

  fn at_file(app: &mut App, name: &str) {
    at(app, file_obs(name, false, false));
  }

  fn read_again(app: &mut App, order: Vec<Entry>) {
    app.mixed.want_read = Some(LIST.to_owned());
    assert_eq!(app.mixed_take_read().as_deref(), Some(LIST));
    app.mixed_order_read(LIST.to_owned(), Some(order));
  }

  #[test]
  fn a_row_removed_above_a_playing_file_leaves_what_follows_it_next() {
    let (mut app, rx) = playing_file(
      vec![sp("r1"), sp("r2"), lo("c"), sp("r5"), sp("r6")],
      2,
      "c",
    );
    read_again(&mut app, vec![sp("r2"), lo("c"), sp("r5"), sp("r6")]);
    at(&mut app, file_obs("c", false, true));
    assert!(is_context_start(&drain(&rx)[0], "r5"));
  }

  #[test]
  fn a_row_added_above_a_playing_file_leaves_what_follows_it_next() {
    let (mut app, rx) = playing_file(vec![sp("r1"), lo("c"), sp("r5"), sp("r6")], 1, "c");
    read_again(
      &mut app,
      vec![sp("n1"), sp("n2"), sp("r1"), lo("c"), sp("r5"), sp("r6")],
    );
    at(&mut app, file_obs("c", false, true));
    assert!(is_context_start(&drain(&rx)[0], "r5"));
  }

  #[test]
  fn a_playing_file_whose_row_was_removed_goes_on_with_what_followed_it() {
    let (mut app, rx) = playing_file(vec![sp("r1"), lo("c"), sp("r5"), sp("r6")], 1, "c");
    read_again(&mut app, vec![sp("r1"), sp("r5"), sp("r6")]);
    at(&mut app, file_obs("c", false, true));
    assert!(is_context_start(&drain(&rx)[0], "r5"));
  }

  #[test]
  fn a_playing_file_whose_row_was_removed_from_the_front_goes_on_with_the_new_first_entry() {
    let (mut app, rx) = playing_file(vec![lo("c"), sp("r5"), sp("r6")], 0, "c");
    read_again(&mut app, vec![sp("r5"), sp("r6")]);
    at(&mut app, file_obs("c", false, true));
    assert!(is_context_start(&drain(&rx)[0], "r5"));
  }

  #[test]
  fn a_file_twice_in_the_playlist_keeps_the_copy_nearest_to_its_place() {
    let (mut app, rx) = playing_file(vec![lo("c"), sp("a"), lo("c"), sp("b")], 2, "c");
    // One row removed at the front: the playing copy is now at 1.
    read_again(&mut app, vec![sp("a"), lo("c"), sp("b")]);
    at(&mut app, file_obs("c", false, true));
    assert!(is_context_start(&drain(&rx)[0], "b"));
  }

  #[test]
  fn next_on_the_last_entry_when_it_is_a_file_changes_nothing_and_latches_nothing() {
    let (mut app, rx) = playing_file(vec![sp("a"), lo("z")], 1, "z");
    let latched = app.mixed.latches;
    assert!(app.mixed_transport(MixedTransport::Next));
    assert_eq!(
      app.mixed.latches, latched,
      "the file's own end is still judged"
    );
    assert!(drain(&rx).is_empty());
    // And the end still ends the session and gives the sink back.
    at(&mut app, file_obs("z", false, true));
    assert!(app.mixed_context().is_none());
  }

  #[test]
  fn another_context_for_a_few_ticks_ends_the_session() {
    let (mut app, _rx) = adopted(two_in_a_row(), "r1");
    let mut foreign = spotify_obs("r5", 100_000);
    foreign.context = Some("spotify:playlist:other".to_owned());
    at(&mut app, foreign.clone());
    at(&mut app, foreign.clone());
    assert_eq!(app.mixed_context(), Some(LIST));
    at(&mut app, foreign);
    assert!(app.mixed_context().is_none());
  }

  #[test]
  fn our_own_list_starts_and_a_passing_context_do_not_end_the_session() {
    let (mut app, _rx) = adopted(two_in_a_row(), "r1");
    let mut list = spotify_obs("r1", 100_000);
    list.context = Some(track("r1"));
    for _ in 0..6 {
      at(&mut app, list.clone());
    }
    assert_eq!(app.mixed_context(), Some(LIST));
    // Two ticks of another context, then ours again: the count starts over.
    let mut foreign = spotify_obs("r1", 100_000);
    foreign.context = Some("spotify:album:other".to_owned());
    at(&mut app, foreign.clone());
    at(&mut app, foreign.clone());
    at(&mut app, spotify_obs("r1", 100_000));
    at(&mut app, foreign.clone());
    at(&mut app, foreign);
    assert_eq!(app.mixed_context(), Some(LIST));
  }

  #[test]
  fn a_plain_start_after_a_failed_read_ends_an_older_session() {
    let (mut app, _rx) = adopted(two_in_a_row(), "r1");
    app.mixed_play(MixedPlay {
      playlist: "spotify:playlist:next".to_owned(),
      order: None,
      shown: None,
      shuffle: Some(false),
      target: Target::First,
    });
    // The user's own start is already ended by dispatch; a session that came back by itself is
    // ended by the plain start that follows a read that failed.
    app.mixed.session = adopted(two_in_a_row(), "r1").0.mixed.session.take();
    assert!(app.mixed_context().is_some());
    app.mixed_take_read();
    app.mixed_order_read("spotify:playlist:next".to_owned(), None);
    assert!(app.mixed_context().is_none());
  }

  #[test]
  fn a_failed_read_is_forgotten_after_a_while_and_the_order_is_read_again() {
    let (mut app, _rx) = mixed_app();
    at(&mut app, spotify_obs("a", 100_000));
    app.mixed_take_read();
    app.mixed_order_read(LIST.to_owned(), None);
    at(&mut app, spotify_obs("a", 100_000));
    assert!(app.mixed_take_read().is_none());
    for orders in app.mixed.cache.iter_mut() {
      orders.at = Instant::now() - FAILURE_MEMORY - Duration::from_secs(1);
    }
    at(&mut app, spotify_obs("a", 100_000));
    assert_eq!(app.mixed_take_read().as_deref(), Some(LIST));
  }

  #[test]
  fn the_orders_of_several_playlists_are_kept_and_the_oldest_dropped() {
    let (mut app, _rx) = mixed_app();
    for at in 0..CACHE_MAX + 2 {
      app.mixed_order_read(
        format!("spotify:playlist:{at}"),
        Some(vec![sp("a"), lo("z")]),
      );
    }
    assert_eq!(app.mixed.cache.len(), CACHE_MAX);
    assert!(app.mixed.cached("spotify:playlist:0").is_none());
    assert!(app.mixed.cached("spotify:playlist:1").is_none());
    assert!(app.mixed.cached("spotify:playlist:2").is_some());
    assert!(app
      .mixed
      .cached(&format!("spotify:playlist:{}", CACHE_MAX + 1))
      .is_some());
  }

  #[test]
  fn switching_between_two_playlists_needs_no_second_read() {
    let (mut app, rx) = mixed_app();
    app.mixed_order_read(
      "spotify:playlist:a".to_owned(),
      Some(vec![lo("a"), sp("x")]),
    );
    app.mixed_order_read(
      "spotify:playlist:b".to_owned(),
      Some(vec![lo("b"), sp("y")]),
    );
    for list in ["spotify:playlist:a", "spotify:playlist:b"] {
      app.mixed_play(MixedPlay {
        playlist: list.to_owned(),
        order: None,
        shown: None,
        shuffle: Some(false),
        target: Target::First,
      });
    }
    let starts = drain(&rx);
    assert_eq!(starts.len(), 2, "both started at once, no wait for a read");
  }

  #[test]
  fn a_start_waits_no_longer_than_the_patience_for_the_order() {
    let (mut app, rx) = mixed_app();
    app.mixed_play(MixedPlay {
      playlist: LIST.to_owned(),
      order: None,
      shown: None,
      shuffle: Some(false),
      target: Target::First,
    });
    app.mixed_take_read();
    if let Some(pending) = app.mixed.pending.as_mut() {
      pending.since = Instant::now() - READ_PATIENCE - Duration::from_millis(50);
    }
    assert!(READ_PATIENCE <= Duration::from_millis(2_500));
    app.mixed_tick();
    assert!(matches!(
      drain(&rx)[0],
      IoEvent::StartPlayback(Some(ref context), None, None) if context == LIST
    ));
    // The late answer is still taken in, and the playing playlist is adopted from it.
    app.mixed_order_read(LIST.to_owned(), Some(vec![sp("a"), lo("z")]));
    at(&mut app, spotify_obs("a", 100_000));
    assert_eq!(app.mixed_context(), Some(LIST));
  }

  #[test]
  fn a_start_from_the_windows_page_reads_the_order_again_behind_the_start() {
    let (mut app, rx) = mixed_app();
    app.mixed_play(MixedPlay {
      playlist: LIST.to_owned(),
      order: Some(vec![sp("a"), lo("z")]),
      shown: None,
      shuffle: Some(false),
      target: Target::First,
    });
    assert!(is_context_start(&drain(&rx)[0], "a"));
    assert_eq!(app.mixed_take_read().as_deref(), Some(LIST));
  }

  #[test]
  fn a_start_from_a_stale_kept_order_reads_it_again_but_a_fresh_one_does_not() {
    let (mut app, rx) = mixed_app();
    app.mixed_order_read(LIST.to_owned(), Some(vec![sp("a"), lo("z")]));
    let play = || MixedPlay {
      playlist: LIST.to_owned(),
      order: None,
      shown: None,
      shuffle: Some(false),
      target: Target::First,
    };
    app.mixed_play(play());
    assert!(app.mixed_take_read().is_none());
    drain(&rx);
    for orders in app.mixed.cache.iter_mut() {
      orders.at = Instant::now() - STALE_AFTER - Duration::from_secs(1);
    }
    app.mixed_play(play());
    assert_eq!(app.mixed_take_read().as_deref(), Some(LIST));
  }

  #[test]
  fn a_previous_near_the_end_of_a_song_is_no_skipped_local_song() {
    let order = vec![sp("a"), sp("b"), lo("x"), sp("c"), sp("d")];
    let (mut app, rx) = adopted(order, "a");
    // Walk to d without boundaries acting (far from each end).
    for name in ["b", "c", "d"] {
      at(&mut app, spotify_obs(name, 100_000));
    }
    drain(&rx);
    // d is about to end, Previous is pressed and the player goes back to c.
    at(&mut app, spotify_obs("d", 900));
    app.song_progress_ms = 500;
    assert!(!app.mixed_transport(MixedTransport::Previous));
    at(&mut app, spotify_obs("c", 100_000));
    assert!(drain(&rx).is_empty(), "no file is started by a step back");
    assert_eq!(app.mixed_context(), Some(LIST));
  }

  #[test]
  fn a_step_back_is_no_skipped_stretch_even_without_a_press_we_saw() {
    let order = vec![sp("a"), sp("b"), lo("x"), sp("c"), sp("d")];
    let (mut app, rx) = adopted(order, "a");
    for name in ["b", "c", "d"] {
      at(&mut app, spotify_obs(name, 100_000));
    }
    drain(&rx);
    at(&mut app, spotify_obs("d", 900));
    at(&mut app, spotify_obs("c", 100_000));
    assert!(drain(&rx).is_empty());
  }

  #[test]
  fn a_queued_file_is_dropped_when_the_session_ends_under_soloist_and_the_queue_tab_follows() {
    let (mut app, _rx) = adopted(two_in_a_row(), "r1");
    app.mixed.soloist_for_test = true;
    app.native_queue.push(queued_track(&file("q"), "q"));
    app.native_queue.push(queued_track(&track("s"), "s"));
    let revision = app.display_revisions().get(DisplayDomain::Queue);
    app.dispatch(IoEvent::StartPlayback(
      Some("spotify:playlist:other".into()),
      None,
      None,
    ));
    assert!(app.mixed_context().is_none());
    let left: Vec<_> = app
      .native_queue
      .iter()
      .filter_map(|t| t.uri.clone())
      .collect();
    assert_eq!(
      left,
      [track("s")],
      "the Spotify song behind it is not blocked"
    );
    assert_ne!(app.display_revisions().get(DisplayDomain::Queue), revision);
    assert!(app
      .status_message()
      .is_some_and(|m| m.contains("Queued local songs")));
  }

  #[test]
  fn a_queued_file_stays_when_the_session_ends_under_another_engine() {
    let (mut app, _rx) = adopted(two_in_a_row(), "r1");
    // The engine changed to librespot meanwhile: the own queue plays files itself there.
    app.mixed.soloist_for_test = false;
    app.native_queue.push(queued_track(&file("q"), "q"));
    app.dispatch(IoEvent::StartPlayback(
      Some("spotify:playlist:other".into()),
      None,
      None,
    ));
    assert_eq!(app.native_queue.len(), 1);
  }

  #[test]
  fn starting_a_queued_file_tells_the_queue_tab() {
    let (mut app, _rx) = adopted(vec![sp("a"), sp("b"), lo("z")], "a");
    app.native_queue.push(queued_track(&file("q"), "q"));
    let revision = app.display_revisions().get(DisplayDomain::Queue);
    at(&mut app, spotify_obs("a", 300));
    assert_ne!(app.display_revisions().get(DisplayDomain::Queue), revision);
  }

  // One shuffle state for the whole playlist.

  /// `a` (Spotify), a file, then two Spotify songs: the session at song `a`, the player's
  /// shuffle `on`, and the context the window's button reads.
  fn shuffle_app(on: bool) -> (App, Receiver<IoEvent>) {
    let (mut app, rx) = mixed_app();
    let order = vec![sp("a"), lo("z"), sp("b"), sp("c")];
    let mut obs = spotify_obs("a", 120_000);
    obs.shuffle = on;
    at(&mut app, obs.clone());
    assert_eq!(app.mixed_take_read().as_deref(), Some(LIST));
    app.mixed_order_read(LIST.to_owned(), Some(order));
    obs.remaining_ms = Some(119_000);
    at(&mut app, obs);
    assert_eq!(app.mixed_context(), Some(LIST));
    app.current_playback_context = Some(player_context("a", on));
    // What the player holds while a file plays: the song before it.
    app.mixed.held_item_for_test = Some(Some(track("a")));
    drain(&rx);
    (app, rx)
  }

  fn player_context(name: &str, shuffle: bool) -> rspotify::model::CurrentPlaybackContext {
    use crate::core::app::test_support::{full_track, make_external_context};
    rspotify::model::CurrentPlaybackContext {
      item: Some(rspotify::model::PlayableItem::Track(full_track(
        &format!("{name:0>22}"),
        name,
      ))),
      shuffle_state: shuffle,
      ..make_external_context()
    }
  }

  /// The boundary of `a` starts the file `z`; returns once it plays.
  fn into_the_file(app: &mut App, rx: &Receiver<IoEvent>, shuffle: bool) {
    app.mixed.dice.script = vec![0.0, 0.0];
    let mut obs = spotify_obs("a", 300);
    obs.shuffle = shuffle;
    at(app, obs);
    let events = drain(rx);
    assert!(events.iter().any(|e| is_file_start(e, "z")));
    at(app, file_obs("z", false, false));
  }

  fn the_file_ends(app: &mut App) {
    at(app, file_obs("z", false, true));
  }

  fn the_player_says(app: &mut App, name: &str, shuffle: bool) {
    let mut obs = spotify_obs(name, 100_000);
    obs.shuffle = shuffle;
    at(app, obs);
  }

  fn snapshot_shuffle(app: &App) -> bool {
    crate::infra::media_metadata::current_playback_snapshot(app)
      .expect("a playing song")
      .shuffle
  }

  fn button_across_spotify_file_spotify(on: bool) {
    let (mut app, rx) = shuffle_app(on);
    assert_eq!(snapshot_shuffle(&app), on, "a Spotify song");
    into_the_file(&mut app, &rx, on);
    assert_eq!(
      app.mixed_shuffle_shown(),
      Some(on),
      "the file shows the playlist's state"
    );
    the_file_ends(&mut app);
    let events = drain(&rx);
    assert!(
      !events.iter().any(|e| matches!(e, IoEvent::Shuffle(_))),
      "nothing changed, nothing is sent"
    );
    assert_eq!(app.mixed_shuffle_shown(), None);
    the_player_says(&mut app, "b", on);
    assert_eq!(snapshot_shuffle(&app), on, "a Spotify song again");
  }

  #[test]
  fn the_shuffle_button_keeps_its_state_from_a_spotify_song_to_a_file_and_back_when_on() {
    button_across_spotify_file_spotify(true);
  }

  #[test]
  fn the_shuffle_button_keeps_its_state_from_a_spotify_song_to_a_file_and_back_when_off() {
    button_across_spotify_file_spotify(false);
  }

  #[test]
  fn the_local_files_flag_does_not_show_while_a_file_of_a_playlist_plays() {
    let (mut app, rx) = shuffle_app(true);
    app.decoded_shuffle = false;
    into_the_file(&mut app, &rx, true);
    assert_eq!(app.mixed_shuffle_shown(), Some(true));
  }

  #[test]
  fn a_shuffle_press_during_a_file_turns_the_playlists_shuffle_on_and_the_player_gets_it_with_the_resume(
  ) {
    let (mut app, rx) = shuffle_app(false);
    into_the_file(&mut app, &rx, false);
    app.shuffle();
    assert_eq!(app.mixed_shuffle_shown(), Some(true));
    assert!(!app.decoded_shuffle, "the Local files page keeps its own");
    assert!(app.runtime_state.shuffle_enabled);
    assert!(
      drain(&rx).is_empty(),
      "a paused player under a file takes nothing through the pump"
    );
    the_file_ends(&mut app);
    let events = drain(&rx);
    // The shuffle goes first, so the skip lands on a random song.
    assert!(matches!(events[0], IoEvent::Shuffle(true)));
    assert!(matches!(events[1], IoEvent::NextTrack));
    assert!(matches!(
      events[2],
      IoEvent::StartPlayback(None, None, None)
    ));
    assert_eq!(events.len(), 3);
  }

  #[test]
  fn a_shuffle_press_during_a_file_turns_it_off_and_the_entry_after_the_file_follows() {
    let (mut app, rx) = shuffle_app(true);
    into_the_file(&mut app, &rx, true);
    app.shuffle();
    assert_eq!(app.mixed_shuffle_shown(), Some(false));
    assert!(!app.runtime_state.shuffle_enabled);
    the_file_ends(&mut app);
    let events = drain(&rx);
    // Off before the context starts, so what follows the start song is in order.
    assert!(matches!(events[0], IoEvent::Shuffle(false)));
    assert!(is_context_start(&events[1], "b"));
    assert_eq!(events.len(), 2);
  }

  #[test]
  fn next_during_a_file_follows_a_shuffle_pressed_during_that_file() {
    let (mut app, rx) = shuffle_app(false);
    into_the_file(&mut app, &rx, false);
    app.shuffle();
    assert!(app.mixed_transport(MixedTransport::Next));
    let events = drain(&rx);
    assert!(matches!(events[0], IoEvent::Shuffle(true)));
    assert!(matches!(events[1], IoEvent::NextTrack));
  }

  #[test]
  fn the_players_old_state_after_the_resume_flips_neither_the_session_nor_the_button() {
    let (mut app, rx) = shuffle_app(false);
    into_the_file(&mut app, &rx, false);
    app.shuffle();
    the_file_ends(&mut app);
    drain(&rx);
    // The player still reports its old state for a moment.
    the_player_says(&mut app, "b", false);
    assert_eq!(app.mixed_shuffle_shown(), Some(true));
    assert!(app.mixed.session.as_ref().is_some_and(|s| s.shuffle));
    assert!(snapshot_shuffle(&app));
    // It echoes: the hold ends and the player's report is the truth again.
    the_player_says(&mut app, "b", true);
    assert_eq!(app.mixed_shuffle_shown(), None);
    assert!(app.mixed.session.as_ref().is_some_and(|s| s.shuffle));
  }

  #[test]
  fn a_player_that_never_takes_the_change_is_believed_after_a_while() {
    let (mut app, rx) = shuffle_app(false);
    into_the_file(&mut app, &rx, false);
    app.shuffle();
    the_file_ends(&mut app);
    drain(&rx);
    let mut obs = spotify_obs("b", 100_000);
    obs.shuffle = false;
    app.mixed_apply(&obs, Instant::now() + SHUFFLE_HOLD + Duration::from_secs(1));
    assert_eq!(app.mixed_shuffle_shown(), None);
    assert!(app.mixed.session.as_ref().is_some_and(|s| !s.shuffle));
  }

  #[test]
  #[cfg(all(feature = "mpris", target_os = "linux", feature = "audio-decode"))]
  fn mpris_set_shuffle_during_a_file_changes_the_playlist_and_not_the_local_page() {
    let (mut app, rx) = shuffle_app(false);
    into_the_file(&mut app, &rx, false);
    assert!(app.set_decoded_shuffle(true));
    assert_eq!(app.mixed_shuffle_shown(), Some(true));
    assert!(!app.decoded_shuffle);
    // The same value again changes nothing.
    assert!(app.set_decoded_shuffle(true));
    assert_eq!(app.mixed_shuffle_shown(), Some(true));
    the_file_ends(&mut app);
    assert!(matches!(drain(&rx)[0], IoEvent::Shuffle(true)));
  }

  #[test]
  fn a_shuffle_pressed_during_a_spotify_song_reaches_the_next_boundary_before_the_player_echoes() {
    let (mut app, rx) = adopted(vec![sp("a"), sp("b"), lo("z")], "a");
    // The press reaches the player as an event; its report still shows the old state.
    app.dispatch(IoEvent::Shuffle(true));
    drain(&rx);
    assert_eq!(app.mixed_shuffle_shown(), Some(true));
    app.mixed.dice.script = vec![0.0, 0.0];
    at(&mut app, spotify_obs("a", 300));
    let events = drain(&rx);
    assert!(
      is_file_start(&events[0], "z"),
      "a shuffle inserts the local song"
    );
  }

  #[test]
  fn with_no_session_a_shuffle_event_and_the_press_are_left_alone() {
    let (mut app, rx) = session_free_app();
    assert!(!app.mixed_set_shuffle(None));
    assert_eq!(app.mixed_shuffle_shown(), None);
    app.dispatch(IoEvent::Shuffle(true));
    assert!(matches!(rx.try_recv(), Ok(IoEvent::Shuffle(true))));
    assert!(rx.try_recv().is_err());
  }

  #[test]
  fn a_repeat_press_during_a_file_means_what_one_during_a_spotify_song_means() {
    // During a Spotify song the player's report is the mode, and a file shows it.
    let (mut app, rx) = shuffle_app(false);
    let mut obs = spotify_obs("a", 300);
    obs.repeat = Repeat::All;
    app.mixed.dice.script = vec![0.0, 0.0];
    at(&mut app, obs);
    drain(&rx);
    assert!(matches!(app.decoded_repeat, RepeatMode::Context));
    // A press during the file sets the mode the file shows; the resume gives it to the player.
    app.decoded_repeat = RepeatMode::Off;
    at(&mut app, file_obs("z", false, false));
    let mut done = file_obs("z", false, true);
    done.decoded_repeat = Repeat::Off;
    at(&mut app, done);
    let events = drain(&rx);
    assert!(events
      .iter()
      .any(|e| matches!(e, IoEvent::Repeat(RepeatState::Off))));
  }

  #[cfg(feature = "soloist")]
  fn soloist_app(
    on: bool,
  ) -> (
    App,
    Receiver<IoEvent>,
    tokio::sync::mpsc::UnboundedReceiver<crate::infra::soloist::link::QueuedCommand>,
  ) {
    use crate::infra::soloist::{link::SoloistLink, protocol::Event};
    let (mut app, rx) = shuffle_app(on);
    let (link, commands) = SoloistLink::test_pair("dev");
    link.apply(&Event::Auth {
      logged_in: true,
      is_active: true,
    });
    app.soloist_link = Some(link);
    (app, rx, commands)
  }

  #[cfg(feature = "soloist")]
  fn sent(
    commands: &mut tokio::sync::mpsc::UnboundedReceiver<crate::infra::soloist::link::QueuedCommand>,
  ) -> Vec<crate::infra::soloist::protocol::Command> {
    std::iter::from_fn(|| commands.try_recv().ok().map(|c| c.command)).collect()
  }

  #[test]
  #[cfg(feature = "soloist")]
  fn under_soloist_a_shuffle_press_during_a_file_reaches_the_player_at_once_and_again_with_the_resume(
  ) {
    use crate::infra::soloist::protocol::Command;
    let (mut app, rx, mut commands) = soloist_app(false);
    into_the_file(&mut app, &rx, false);
    sent(&mut commands);
    app.shuffle();
    assert_eq!(sent(&mut commands), vec![Command::SetShuffle(true)]);
    the_file_ends(&mut app);
    // Sent again at the resume, in case a paused player did not take it, and before the skip.
    assert_eq!(sent(&mut commands), vec![Command::SetShuffle(true)]);
    let events = drain(&rx);
    assert!(matches!(events[0], IoEvent::NextTrack));
  }

  #[test]
  #[cfg(feature = "soloist")]
  fn under_soloist_the_player_has_the_buttons_state_when_the_user_starts_something_else_in_a_file()
  {
    use crate::infra::soloist::protocol::Command;
    let (mut app, rx, mut commands) = soloist_app(false);
    into_the_file(&mut app, &rx, false);
    app.shuffle();
    app.decoded_repeat = RepeatMode::Context;
    sent(&mut commands);
    app.dispatch(IoEvent::StartPlayback(
      Some("spotify:playlist:other".into()),
      None,
      None,
    ));
    assert_eq!(app.mixed_context(), None);
    let commands = sent(&mut commands);
    assert!(commands.contains(&Command::SetShuffle(true)));
    assert!(commands.contains(&Command::SetRepeatContext(true)));
  }

  // The Queue tab's preview of what plays next.

  fn track_uris(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| track(name)).collect()
  }

  fn local_next(entry: usize, name: &str) -> MixedNext {
    MixedNext::Local {
      entry,
      uri: format!("spotify:local:{name}"),
      file: file(name),
    }
  }

  fn queue_revision(app: &App) -> u64 {
    app.display_revisions().get(DisplayDomain::Queue)
  }

  #[test]
  fn with_no_session_there_is_no_preview() {
    let (app, _rx) = mixed_app();
    assert_eq!(app.mixed_upcoming(&track_uris(&["r5"])), None);
  }

  #[test]
  fn playing_a_spotify_song_lists_the_local_songs_between_the_spotify_songs() {
    let (app, _rx) = adopted(two_in_a_row(), "r2");
    let next = app.mixed_upcoming(&track_uris(&["r5", "r6"])).unwrap();
    assert_eq!(
      next,
      [
        local_next(2, "r3"),
        local_next(3, "r4"),
        MixedNext::Spotify(0),
        MixedNext::Spotify(1)
      ]
    );
  }

  #[test]
  fn playing_a_local_song_lists_what_follows_it_even_when_spotifys_list_is_stale() {
    let (mut app, rx) = adopted(two_in_a_row(), "r2");
    assert!(app.mixed_transport(MixedTransport::Next));
    drain(&rx);
    at(&mut app, file_obs("r3", false, false));
    assert_eq!(
      app.mixed_upcoming(&track_uris(&["r5", "r6"])).unwrap(),
      [
        local_next(3, "r4"),
        MixedNext::Spotify(0),
        MixedNext::Spotify(1)
      ]
    );
    assert!(app.mixed_transport(MixedTransport::Next));
    drain(&rx);
    at(&mut app, file_obs("r4", false, false));
    // The list still starts at the song before the files.
    assert_eq!(
      app
        .mixed_upcoming(&track_uris(&["r2", "r5", "r6"]))
        .unwrap(),
      [MixedNext::Spotify(1), MixedNext::Spotify(2)]
    );
  }

  #[test]
  fn repeat_all_lists_the_front_of_the_playlist_after_its_end() {
    let order = vec![lo("l0"), sp("a"), sp("b")];
    let (mut app, _rx) = adopted(order, "b");
    app.mixed.session.as_mut().unwrap().repeat = Repeat::All;
    assert_eq!(
      app.mixed_upcoming(&track_uris(&["a"])).unwrap(),
      [local_next(0, "l0"), MixedNext::Spotify(0)]
    );
  }

  #[test]
  fn repeat_one_leaves_the_list_as_it_is() {
    let (mut app, _rx) = adopted(two_in_a_row(), "r2");
    app.mixed.session.as_mut().unwrap().repeat = Repeat::One;
    assert_eq!(app.mixed_upcoming(&track_uris(&["r5"])), None);
  }

  #[test]
  fn an_unplayable_local_entry_is_not_listed() {
    let order = vec![sp("a"), Entry::skipped("spotify:local:m"), lo("x"), sp("b")];
    let (app, _rx) = adopted(order, "a");
    assert_eq!(
      app.mixed_upcoming(&track_uris(&["b"])).unwrap(),
      [local_next(2, "x"), MixedNext::Spotify(0)]
    );
  }

  #[test]
  fn a_song_twice_in_the_playlist_is_found_at_its_next_place() {
    let order = vec![sp("a"), lo("x"), sp("a"), lo("y"), sp("b")];
    let (app, _rx) = adopted(order, "a");
    assert_eq!(
      app.mixed_upcoming(&track_uris(&["a", "b"])).unwrap(),
      [
        local_next(1, "x"),
        MixedNext::Spotify(0),
        local_next(3, "y"),
        MixedNext::Spotify(1)
      ]
    );
  }

  #[test]
  fn a_list_of_another_context_keeps_its_rows_and_shows_the_local_songs_that_follow_directly() {
    let (app, _rx) = adopted(two_in_a_row(), "r2");
    assert_eq!(
      app.mixed_upcoming(&track_uris(&["q", "w"])).unwrap(),
      [
        local_next(2, "r3"),
        local_next(3, "r4"),
        MixedNext::Spotify(0),
        MixedNext::Spotify(1)
      ]
    );
    // No list yet (not loaded): the same certain songs.
    assert_eq!(
      app.mixed_upcoming(&[]).unwrap(),
      [local_next(2, "r3"), local_next(3, "r4")]
    );
  }

  #[test]
  fn a_sorted_session_previews_in_the_shown_order() {
    let (mut app, _rx) = mixed_app();
    app.mixed_play(MixedPlay {
      playlist: LIST.to_owned(),
      order: Some(vec![sp("c"), lo("x"), sp("a"), sp("b")]),
      shown: Some(Some("title,ascending".to_owned())),
      shuffle: Some(false),
      target: Target::Entry {
        uri: track("c"),
        position: Some(0),
        file: None,
      },
    });
    assert_eq!(
      app.mixed_upcoming(&track_uris(&["a", "b"])).unwrap(),
      [
        local_next(1, "x"),
        MixedNext::Spotify(0),
        MixedNext::Spotify(1)
      ]
    );
  }

  #[test]
  fn an_edit_of_the_playlist_changes_the_preview_with_the_new_order() {
    let (mut app, _rx) = adopted(two_in_a_row(), "r2");
    app.mixed_order_read_in_test(vec![sp("r1"), sp("r2"), sp("r5"), lo("r4"), sp("r6")]);
    assert_eq!(
      app.mixed_upcoming(&track_uris(&["r5", "r6"])).unwrap(),
      [
        MixedNext::Spotify(0),
        local_next(3, "r4"),
        MixedNext::Spotify(1)
      ]
    );
  }

  impl App {
    /// A refreshed order of the session's playlist, as the runtime delivers it.
    fn mixed_order_read_in_test(&mut self, order: Vec<Entry>) {
      self.mixed.reading = Some(LIST.to_owned());
      self.mixed_order_read(LIST.to_owned(), Some(order));
    }
  }

  /// The Spotify songs of the shuffle test: the playlist's own order, and the order Spotify's
  /// shuffle plays them in (what its queue lists).
  fn shuffle_order() -> Vec<Entry> {
    vec![
      sp("s0"),
      sp("s1"),
      lo("x"),
      sp("s2"),
      sp("s3"),
      lo("y"),
      sp("s4"),
      sp("s5"),
      lo("z"),
      sp("s6"),
    ]
  }

  const SHUFFLED: [&str; 6] = ["s3", "s1", "s6", "s2", "s5", "s4"];

  /// Plays the whole shuffled list with a shuffle on, asserting at every boundary that the
  /// preview shown just before it is what the boundary then does. Returns how many local songs
  /// played.
  fn play_shuffle_and_compare(app: &mut App, rx: &Receiver<IoEvent>) -> usize {
    let mut remaining: Vec<&str> = SHUFFLED.to_vec();
    let mut current = "s0";
    let mut heard = 0;
    let mut obs = spotify_obs(current, 120_000);
    obs.shuffle = true;
    at(app, obs);
    loop {
      app.mixed.dice.fill();
      let list = track_uris(&remaining);
      let preview = app.mixed_upcoming(&list).unwrap();
      let mut obs = spotify_obs(current, 300);
      obs.shuffle = true;
      at(app, obs);
      let events = drain(rx);
      let started = events.iter().find_map(|event| match event {
        IoEvent::StartPlayback(None, Some(uris), Some(0)) => uris.first().cloned(),
        _ => None,
      });
      match started {
        Some(started) => {
          let MixedNext::Local { file, .. } = &preview[0] else {
            panic!("a file started, the preview said {:?}", preview[0]);
          };
          assert_eq!(&started, file);
          heard += 1;
          let name = file
            .rsplit('/')
            .next()
            .unwrap()
            .trim_end_matches(".mp3")
            .to_owned();
          at(app, file_obs(&name, false, false));
          at(app, file_obs(&name, false, true));
          drain(rx);
          if remaining.is_empty() {
            return heard;
          }
          assert_eq!(preview[1], MixedNext::Spotify(0));
        }
        None => {
          if remaining.is_empty() {
            assert!(preview.is_empty() || matches!(preview[0], MixedNext::Local { .. }));
            return heard;
          }
          assert_eq!(preview[0], MixedNext::Spotify(0));
        }
      }
      current = remaining.remove(0);
      let mut obs = spotify_obs(current, 120_000);
      obs.shuffle = true;
      at(app, obs);
    }
  }

  #[test]
  fn a_shuffle_preview_is_what_the_boundaries_do_with_a_scripted_dice() {
    let (mut app, rx) = adopted(shuffle_order(), "s0");
    // No insert, insert the first unplayed local song, no insert, insert, then high rolls.
    app.mixed_note_shuffle(true);
    app.mixed.dice.script = vec![
      0.99, 0.0, 0.0, 0.0, 0.99, 0.0, 0.0, 0.0, 0.99, 0.0, 0.99, 0.0,
    ];
    app.mixed.dice.fill();
    let list = track_uris(&SHUFFLED);
    let preview = app.mixed_upcoming(&list).unwrap();
    assert_eq!(
      &preview[..5],
      &[
        MixedNext::Spotify(0),
        local_next(2, "x"),
        MixedNext::Spotify(1),
        MixedNext::Spotify(2),
        local_next(5, "y"),
      ]
    );
    assert!(play_shuffle_and_compare(&mut app, &rx) >= 2);
  }

  #[test]
  fn a_shuffle_preview_is_what_the_boundaries_do_with_a_seeded_dice_over_many_rounds() {
    for seed in 1..40u64 {
      let (mut app, rx) = adopted(shuffle_order(), "s0");
      app.mixed.dice.state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
      play_shuffle_and_compare(&mut app, &rx);
    }
  }

  #[test]
  fn the_odds_of_an_insert_are_the_unplayed_local_share_with_or_without_the_rolls_drawn_ahead() {
    // The first boundary of a round: 3 local songs of 9 unplayed. Count inserts over many seeds.
    let mut inserts = 0;
    let rounds = 4000;
    for seed in 1..=rounds {
      let (mut app, _rx) = adopted(shuffle_order(), "s0");
      app.mixed.dice.state = (seed as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
      app.mixed.dice.fill();
      let (roll, pick) = app.mixed.dice.take();
      let session = app.mixed.session.as_ref().unwrap();
      if plan::shuffle_pick(&session.order, &session.played, roll, pick).is_some() {
        inserts += 1;
      }
    }
    // 3 local of 9 not played (s0 is): 1/3, within a wide margin of chance.
    let share = inserts as f64 / rounds as f64;
    assert!((share - 3.0 / 9.0).abs() < 0.04, "share {share}");
  }

  #[test]
  fn a_next_press_in_a_shuffle_takes_the_roll_the_preview_showed_for_it() {
    let (mut app, rx) = adopted(shuffle_order(), "s0");
    let mut obs = spotify_obs("s0", 120_000);
    obs.shuffle = true;
    at(&mut app, obs);
    app.mixed.dice.script = vec![0.0, 0.0, 0.99, 0.0];
    app.mixed.dice.fill();
    let preview = app.mixed_upcoming(&track_uris(&SHUFFLED)).unwrap();
    assert_eq!(preview[0], local_next(2, "x"));
    assert!(app.mixed_transport(MixedTransport::Next));
    assert!(is_file_start(&drain(&rx)[0], "x"));
  }

  #[test]
  fn a_next_press_that_misses_spends_the_roll_and_the_preview_moves_on() {
    let (mut app, rx) = adopted(shuffle_order(), "s0");
    let mut obs = spotify_obs("s0", 120_000);
    obs.shuffle = true;
    at(&mut app, obs);
    app.mixed.dice.script = vec![0.99, 0.0, 0.0, 0.0];
    app.mixed.dice.fill();
    let list = track_uris(&SHUFFLED);
    assert_eq!(app.mixed_upcoming(&list).unwrap()[0], MixedNext::Spotify(0));
    // The press rolls high: the player goes on by itself, no file starts.
    assert!(!app.mixed_transport(MixedTransport::Next));
    assert!(drain(&rx).is_empty());
    // The player lands on the next song; the second roll is now the one before the next.
    let mut obs = spotify_obs("s3", 120_000);
    obs.shuffle = true;
    at(&mut app, obs);
    let rest = track_uris(&SHUFFLED[1..]);
    assert_eq!(app.mixed_upcoming(&rest).unwrap()[0], local_next(2, "x"));
  }

  #[test]
  fn the_preview_after_an_acted_boundary_starts_with_the_next_listed_song() {
    let (mut app, rx) = adopted(shuffle_order(), "s0");
    app.mixed.dice.script = vec![0.99, 0.0, 0.0, 0.0];
    app.mixed.dice.fill();
    let mut obs = spotify_obs("s0", 300);
    obs.shuffle = true;
    at(&mut app, obs);
    assert!(drain(&rx).is_empty());
    // The boundary rolled high: s3 follows with no roll, and the second roll is before s1.
    let preview = app.mixed_upcoming(&track_uris(&SHUFFLED)).unwrap();
    assert_eq!(
      &preview[..3],
      &[
        MixedNext::Spotify(0),
        local_next(2, "x"),
        MixedNext::Spotify(1)
      ]
    );
  }

  #[test]
  fn the_queue_tab_is_told_when_the_plan_changes_and_not_while_it_stands() {
    let (mut app, rx) = adopted(shuffle_order(), "s0");
    app.mixed_note_preview();
    let before = queue_revision(&app);
    app.mixed_note_preview();
    app.mixed_note_preview();
    assert_eq!(queue_revision(&app), before, "nothing changed");
    // A shuffle toggle.
    app.mixed_note_shuffle(true);
    app.mixed_note_preview();
    let after_shuffle = queue_revision(&app);
    assert_ne!(after_shuffle, before);
    // A boundary that takes a roll.
    app.mixed.dice.script = vec![0.99, 0.0];
    let mut obs = spotify_obs("s0", 300);
    obs.shuffle = true;
    at(&mut app, obs);
    drain(&rx);
    app.mixed_note_preview();
    let after_boundary = queue_revision(&app);
    assert_ne!(after_boundary, after_shuffle);
    // An edit of the playlist.
    app.mixed_order_read_in_test(vec![sp("s0"), sp("s1"), lo("x")]);
    app.mixed_note_preview();
    assert_ne!(queue_revision(&app), after_boundary);
  }

  #[test]
  fn the_queue_tab_is_told_when_the_session_ends() {
    let (mut app, _rx) = adopted(two_in_a_row(), "r2");
    app.mixed_note_preview();
    let before = queue_revision(&app);
    app.mixed_end("test");
    app.mixed_note_preview();
    assert_ne!(queue_revision(&app), before);
    assert_eq!(app.mixed_upcoming(&track_uris(&["r5"])), None);
  }

  #[test]
  fn play_now_on_a_local_song_starts_the_playlist_at_that_entry_and_goes_on() {
    let (mut app, rx) = adopted(two_in_a_row(), "r1");
    assert!(app.mixed_play_entry(3, "spotify:local:r4"));
    let events = drain(&rx);
    assert_eq!(events.len(), 1);
    assert!(is_file_start(&events[0], "r4"));
    at(&mut app, file_obs("r4", false, false));
    at(&mut app, file_obs("r4", false, true));
    assert!(is_context_start(&drain(&rx)[0], "r5"));
  }

  #[test]
  fn play_now_on_a_local_song_finds_its_entry_when_the_order_moved() {
    let (mut app, rx) = adopted(two_in_a_row(), "r1");
    // The row said entry 0; the order has the song at 3.
    assert!(app.mixed_play_entry(0, "spotify:local:r4"));
    assert!(is_file_start(&drain(&rx)[0], "r4"));
    // A song that is gone, or one that is not a local song, starts nothing.
    let (mut app, rx) = adopted(two_in_a_row(), "r1");
    assert!(!app.mixed_play_entry(3, "spotify:local:gone"));
    assert!(!app.mixed_play_entry(4, "spotify:track:r5"));
    assert!(drain(&rx).is_empty());
    assert_eq!(app.mixed_context(), Some(LIST));
  }

  #[test]
  fn play_now_on_a_local_song_with_no_session_starts_nothing() {
    let (mut app, rx) = mixed_app();
    assert!(!app.mixed_play_entry(0, "spotify:local:x"));
    assert!(drain(&rx).is_empty());
  }

  #[test]
  fn play_now_on_a_spotify_row_after_the_local_songs_keeps_the_session_in_step() {
    let (mut app, rx) = adopted(two_in_a_row(), "r1");
    // The player skips to r5 on the user's say; the files before it are not started late.
    at(&mut app, spotify_obs("r5", 200_000));
    assert!(drain(&rx).is_empty());
    assert_eq!(
      app.mixed_upcoming(&track_uris(&["r6"])).unwrap(),
      [MixedNext::Spotify(0)]
    );
  }

  // ---- row 125: playback review fixes ----

  fn first_of(order: Option<Vec<Entry>>) -> MixedPlay {
    MixedPlay {
      playlist: LIST.to_owned(),
      order,
      shown: None,
      shuffle: Some(false),
      target: Target::First,
    }
  }

  /// A session of two_in_a_row() with the file r3 started at the boundary of r2.
  fn on_file_r3() -> (App, Receiver<IoEvent>) {
    let (mut app, rx) = adopted(two_in_a_row(), "r2");
    at(&mut app, spotify_obs("r2", 300));
    assert!(is_file_start(&drain(&rx)[0], "r3"));
    (app, rx)
  }

  #[test]
  fn a_playlist_whose_order_is_unknown_is_not_known_to_hold_local_songs_and_adoption_starts_nothing(
  ) {
    let (mut app, rx) = mixed_app();
    // The runtime starts such a playlist plainly (it waits only for a known one).
    assert!(!app.mixed_known_with_local(LIST));
    // It plays; the tick asks for the order, the answer adopts the session, and nothing is sent.
    at(&mut app, spotify_obs("r1", 120_000));
    assert_eq!(app.mixed_take_read().as_deref(), Some(LIST));
    app.mixed_order_read(LIST.to_owned(), Some(two_in_a_row()));
    at(&mut app, spotify_obs("r1", 119_000));
    assert_eq!(app.mixed_context(), Some(LIST));
    assert!(
      drain(&rx).is_empty(),
      "the song that plays is not started again"
    );
    assert!(app.mixed_known_with_local(LIST));
    // A playlist read with no local song is known not to need the wait.
    app.mixed_order_read("spotify:playlist:plain".to_owned(), Some(vec![sp("a")]));
    assert!(!app.mixed_known_with_local("spotify:playlist:plain"));
  }

  #[test]
  fn nothing_waits_or_is_read_when_soloist_is_not_the_engine() {
    let (mut app, rx) = mixed_app();
    app.mixed.soloist_for_test = false;
    assert!(!app.mixed_library_ready());
    assert!(!app.mixed_known_with_local(LIST));
    app.mixed_play(first_of(None));
    assert!(app.mixed.pending.is_none(), "no start waits");
    assert_eq!(app.mixed_take_read(), None, "no order is read");
    assert!(matches!(
      drain(&rx)[0],
      IoEvent::StartPlayback(Some(ref context), None, None) if context == LIST
    ));
    // The tick adopts nothing and asks for nothing.
    app.mixed_tick();
    assert_eq!(app.mixed_take_read(), None);
    assert_eq!(app.mixed_context(), None);
    // A click on a local row has nothing to play it with: it says so and starts nothing.
    app.mixed_play(MixedPlay {
      order: Some(two_in_a_row()),
      target: Target::Entry {
        uri: "spotify:local:r3".to_owned(),
        position: Some(2),
        file: Some(file("r3")),
      },
      ..first_of(None)
    });
    assert!(drain(&rx).is_empty());
    assert!(app.status_message().is_some_and(|m| m.contains("Soloist")));
  }

  #[test]
  fn a_session_ends_cleanly_when_the_engine_stops_being_soloist() {
    let (mut app, _rx) = on_file_r3();
    app.claim_decoded_sink(Source::Local);
    app.mixed.soloist_for_test = false;
    app.mixed_tick();
    assert_eq!(app.mixed_context(), None);
    assert!(!app.decoded_sink_claimed(), "the file is released");
    assert_eq!(app.mixed_take_read(), None);
  }

  #[test]
  fn ending_the_session_during_a_file_releases_the_sink() {
    let (mut app, _rx) = on_file_r3();
    app.claim_decoded_sink(Source::Local);
    app.mixed_set_library(false);
    assert_eq!(app.mixed_context(), None);
    assert!(!app.decoded_sink_claimed());
    // Any other end does the same: another start, here.
    let (mut app, _rx) = on_file_r3();
    app.claim_decoded_sink(Source::Local);
    app.dispatch(IoEvent::StartPlayback(
      Some("spotify:playlist:other".into()),
      None,
      None,
    ));
    assert_eq!(app.mixed_context(), None);
    assert!(!app.decoded_sink_claimed());
  }

  #[test]
  fn another_source_in_the_queue_after_a_file_ends_the_session_and_the_queue_goes_on() {
    let (mut app, rx) = on_file_r3();
    app.claim_decoded_sink(Source::Local);
    app
      .native_queue
      .push(queued_track("spotify:episode:e", "e"));
    at(&mut app, file_obs("r3", false, false));
    at(&mut app, file_obs("r3", false, true));
    assert_eq!(app.mixed_context(), None);
    assert!(!app.decoded_sink_claimed());
    assert!(drain(&rx)
      .iter()
      .any(|event| matches!(event, IoEvent::AdvanceNativeQueue)));
  }

  #[test]
  fn a_queued_file_under_repeat_one_plays_again_and_the_session_stays() {
    let (mut app, rx) = adopted(two_in_a_row(), "r1");
    app.native_queue.push(queued_track(&file("q"), "q"));
    at(&mut app, spotify_obs("r1", 300));
    assert!(is_file_start(&drain(&rx)[0], "q"));
    at(&mut app, file_obs("q", false, false));
    let mut ended = file_obs("q", false, true);
    ended.decoded_repeat = Repeat::One;
    at(&mut app, ended);
    let events = drain(&rx);
    assert_eq!(events.len(), 1);
    assert!(is_file_start(&events[0], "q"));
    assert_eq!(app.mixed_context(), Some(LIST));
  }

  #[test]
  fn a_refused_start_file_does_not_make_the_playlist_restart_a_song_that_plays() {
    let (mut app, rx) = on_file_r3();
    // The start was refused at once: the player was never paused and plays r2's last moment.
    let mut refused = spotify_obs("r2", 100);
    refused.local_failures = 1;
    at(&mut app, refused);
    assert!(drain(&rx).is_empty(), "no restart, no waiting 6 s");
    // The player steps on to r5 by itself: the entries after the refused file are judged as at
    // any change (r4 is due and starts), nothing replays r2.
    at(&mut app, spotify_obs("r5", 100_000));
    let events = drain(&rx);
    assert_eq!(events.len(), 1);
    assert!(is_file_start(&events[0], "r4"));
  }

  #[test]
  fn a_start_file_that_failed_after_the_claim_goes_on_with_the_next_entry_at_once() {
    let (mut app, rx) = on_file_r3();
    // Nothing of ours plays (the Spotify side was parked for the file): the report is enough.
    let mut failed = Observation::default();
    failed.local_failures = 1;
    at(&mut app, failed);
    assert!(is_file_start(&drain(&rx)[0], "r4"));
  }

  #[test]
  fn a_refused_read_is_remembered_until_an_edit_or_a_library_change() {
    let (mut app, rx) = mixed_app();
    app.mixed_play(first_of(None));
    assert_eq!(app.mixed_take_read().as_deref(), Some(LIST));
    app.mixed_order_refused(LIST.to_owned());
    assert!(matches!(
      drain(&rx)[0],
      IoEvent::StartPlayback(Some(_), None, None)
    ));
    // Long after the failure memory, nothing is read again.
    if let Some(orders) = app.mixed.cache.iter_mut().find(|o| o.playlist == LIST) {
      orders.at = Instant::now()
        .checked_sub(FAILURE_MEMORY * 4)
        .expect("a clock far enough in");
    }
    at(&mut app, spotify_obs("r1", 100_000));
    assert_eq!(app.mixed_take_read(), None);
    // An edit lifts it.
    app.mixed_playlist_edited(LIST);
    // (The edit's own delayed re-read is for a running session; the tick clears it when due.)
    app.mixed.refresh_after = None;
    at(&mut app, spotify_obs("r1", 100_000));
    assert_eq!(app.mixed_take_read().as_deref(), Some(LIST));
    // So does a library change.
    app.mixed_order_refused(LIST.to_owned());
    app.mixed_set_library(true);
    at(&mut app, spotify_obs("r1", 100_000));
    assert_eq!(app.mixed_take_read().as_deref(), Some(LIST));
  }

  #[test]
  fn any_other_failed_read_is_asked_again_after_the_failure_memory() {
    let (mut app, _rx) = mixed_app();
    at(&mut app, spotify_obs("r1", 100_000));
    assert_eq!(app.mixed_take_read().as_deref(), Some(LIST));
    app.mixed_order_read(LIST.to_owned(), None);
    if let Some(orders) = app.mixed.cache.iter_mut().find(|o| o.playlist == LIST) {
      orders.at = Instant::now()
        .checked_sub(FAILURE_MEMORY * 2)
        .expect("a clock far enough in");
    }
    at(&mut app, spotify_obs("r1", 100_000));
    assert_eq!(app.mixed_take_read().as_deref(), Some(LIST));
  }

  #[test]
  fn a_read_that_began_before_an_edit_does_not_overwrite_what_the_edit_taught() {
    let (mut app, rx) = mixed_app();
    app.mixed_play(first_of(None));
    assert_eq!(app.mixed_take_read().as_deref(), Some(LIST));
    app.mixed_playlist_edited(LIST);
    // The old list arrives: it is dropped, the waiting start asks again.
    app.mixed_order_read(LIST.to_owned(), Some(vec![sp("a"), lo("x")]));
    assert!(app.mixed.cached(LIST).is_none());
    assert!(
      drain(&rx).is_empty(),
      "the start still waits for a fresh order"
    );
    assert_eq!(app.mixed_take_read().as_deref(), Some(LIST));
    app.mixed_order_read(LIST.to_owned(), Some(vec![sp("a"), sp("b")]));
    assert!(app.mixed.cached(LIST).is_some());
    assert!(matches!(
      drain(&rx)[0],
      IoEvent::StartPlayback(Some(_), None, None)
    ));
  }

  #[test]
  fn a_read_that_never_reports_stops_holding_later_reads_back() {
    let (mut app, _rx) = mixed_app();
    app.mixed.want_read = Some(LIST.to_owned());
    assert_eq!(app.mixed_take_read().as_deref(), Some(LIST));
    app.mixed.want_read = Some("spotify:playlist:other".to_owned());
    assert_eq!(app.mixed_take_read(), None, "one read at a time");
    app.mixed.reading_since = Instant::now().checked_sub(READ_TIMEOUT * 2);
    assert_eq!(
      app.mixed_take_read().as_deref(),
      Some("spotify:playlist:other")
    );
  }

  #[test]
  fn a_session_lays_its_repeat_over_the_local_files_pages_and_gives_it_back() {
    let (mut app, _rx) = adopted(two_in_a_row(), "r2");
    app.decoded_repeat = RepeatMode::Context;
    at(&mut app, spotify_obs("r2", 300));
    assert_eq!(
      app.decoded_repeat,
      RepeatMode::Off,
      "the session's repeat while the file plays"
    );
    // The playlist goes on with Spotify: the page's mode is back.
    at(&mut app, file_obs("r3", false, false));
    at(&mut app, file_obs("r3", false, true));
    at(&mut app, file_obs("r4", false, false));
    at(&mut app, file_obs("r4", false, true));
    assert_eq!(app.decoded_repeat, RepeatMode::Context);
    // And when the session ends during a file.
    let (mut app, _rx) = adopted(two_in_a_row(), "r2");
    app.decoded_repeat = RepeatMode::Track;
    at(&mut app, spotify_obs("r2", 300));
    app.mixed_set_library(false);
    assert_eq!(app.decoded_repeat, RepeatMode::Track);
  }

  #[test]
  fn queued_files_wait_for_the_session_that_replaces_the_old_one() {
    let (mut app, _rx) = adopted(two_in_a_row(), "r1");
    app.native_queue.push(queued_track(&file("q"), "q"));
    app.mixed_play(first_of(Some(vec![sp("a"), lo("x"), sp("b")])));
    assert_eq!(app.mixed_context(), Some(LIST));
    assert_eq!(app.native_queue.len(), 1, "the new session carries it");
    // A start that ends the session for good drops it (nothing can play it any more).
    app.dispatch(IoEvent::StartPlayback(
      Some("spotify:playlist:z".into()),
      None,
      None,
    ));
    assert!(app.native_queue.is_empty());
  }

  // ---- failed starts: never repeated, bounded ----

  /// A session of `order` started at its entry `at` (a click), the shuffle as given.
  fn clicked(order: Vec<Entry>, at: usize, shuffle: bool) -> (App, Receiver<IoEvent>) {
    let (mut app, rx) = mixed_app();
    let name = order[at].uri.clone();
    let file = order[at].file.clone();
    app.mixed_play(MixedPlay {
      playlist: LIST.to_owned(),
      order: Some(order),
      shown: None,
      shuffle: Some(shuffle),
      target: Target::Entry {
        uri: name,
        position: Some(at),
        file,
      },
    });
    app.claim_decoded_sink(Source::Local);
    (app, rx)
  }

  /// The file that plays now fails to start (reported), the repeat mode as given.
  fn fail_start(app: &mut App, repeat: Repeat) {
    app.mixed_note_local_start_failed();
    let obs = Observation {
      local_failures: app.mixed.local_failures,
      decoded_repeat: repeat,
      ..Observation::default()
    };
    at(app, obs);
  }

  fn file_starts(events: &[IoEvent]) -> usize {
    events
      .iter()
      .filter(|e| matches!(e, IoEvent::StartPlayback(None, Some(uris), Some(0)) if uris[0].starts_with("file:")))
      .count()
  }

  #[test]
  fn a_failed_file_under_repeat_one_is_stepped_over_to_the_next_song() {
    let (mut app, rx) = clicked(vec![sp("r1"), lo("r3"), sp("r5")], 1, false);
    drain(&rx);
    fail_start(&mut app, Repeat::One);
    let events = drain(&rx);
    assert_eq!(
      file_starts(&events),
      0,
      "the broken file is not started again"
    );
    assert!(events.iter().any(|e| is_context_start(e, "r5")));
    assert_eq!(app.mixed_context(), Some(LIST));
  }

  #[test]
  fn a_failed_file_that_times_out_under_repeat_one_is_stepped_over_too() {
    let (mut app, rx) = clicked(vec![sp("r1"), lo("r3"), sp("r5")], 1, false);
    drain(&rx);
    let obs = Observation {
      decoded_repeat: Repeat::One,
      ..Observation::default()
    };
    app.mixed_apply(
      &obs,
      Instant::now() + FILE_PATIENCE + Duration::from_secs(1),
    );
    let events = drain(&rx);
    assert_eq!(file_starts(&events), 0);
    assert!(events.iter().any(|e| is_context_start(e, "r5")));
  }

  #[test]
  fn a_failed_last_file_under_repeat_one_ends_the_session_and_releases_the_sink() {
    let (mut app, rx) = clicked(vec![sp("r1"), lo("r3")], 1, false);
    drain(&rx);
    fail_start(&mut app, Repeat::One);
    assert_eq!(file_starts(&drain(&rx)), 0);
    assert_eq!(app.mixed_context(), None);
    assert!(!app.decoded_sink_claimed());
  }

  #[test]
  fn a_healthy_file_under_repeat_one_still_repeats() {
    let (mut app, rx) = clicked(vec![sp("r1"), lo("r3"), sp("r5")], 1, false);
    drain(&rx);
    at(&mut app, file_obs("r3", false, false));
    let mut ended = file_obs("r3", false, true);
    ended.decoded_repeat = Repeat::One;
    at(&mut app, ended);
    let events = drain(&rx);
    assert_eq!(events.len(), 1);
    assert!(is_file_start(&events[0], "r3"));
  }

  #[test]
  fn repeat_all_over_only_broken_files_ends_after_one_round_with_one_message() {
    let (mut app, rx) = clicked(vec![lo("a"), lo("b")], 0, false);
    drain(&rx);
    fail_start(&mut app, Repeat::All);
    let events = drain(&rx);
    assert!(is_file_start(&events[0], "b"));
    assert_eq!(app.mixed_context(), Some(LIST));
    fail_start(&mut app, Repeat::All);
    assert_eq!(file_starts(&drain(&rx)), 0, "no third start");
    assert_eq!(app.mixed_context(), None);
    assert!(!app.decoded_sink_claimed());
    assert!(app
      .status_message()
      .is_some_and(|m| m.contains("None of the local songs")));
    // Later ticks start nothing.
    fail_start(&mut app, Repeat::All);
    assert!(drain(&rx).is_empty());
  }

  #[test]
  fn broken_files_never_cut_off_a_spotify_song_that_can_be_reached() {
    let (mut app, rx) = clicked(vec![lo("a"), lo("b"), sp("s")], 0, false);
    drain(&rx);
    fail_start(&mut app, Repeat::All);
    assert!(is_file_start(&drain(&rx)[0], "b"));
    fail_start(&mut app, Repeat::All);
    assert!(drain(&rx).iter().any(|e| is_context_start(e, "s")));
    assert_eq!(app.mixed_context(), Some(LIST));
  }

  #[test]
  fn a_shuffle_with_only_broken_files_ends_the_session_and_releases_the_sink() {
    let (mut app, rx) = clicked(vec![lo("a"), lo("b")], 0, true);
    drain(&rx);
    fail_start(&mut app, Repeat::Off);
    assert_eq!(app.mixed_context(), None);
    assert!(!app.decoded_sink_claimed());
    assert!(app
      .status_message()
      .is_some_and(|m| m.contains("None of the local songs")));
    assert!(drain(&rx).is_empty());
  }

  #[test]
  fn a_shuffle_with_a_broken_file_and_a_spotify_song_goes_on_with_spotify() {
    let (mut app, rx) = clicked(vec![lo("a"), sp("s")], 0, true);
    drain(&rx);
    fail_start(&mut app, Repeat::Off);
    assert_eq!(app.mixed_context(), Some(LIST));
    assert_eq!(file_starts(&drain(&rx)), 0);
  }

  #[test]
  fn a_broken_queued_file_under_repeat_one_is_dropped_and_the_playlist_goes_on() {
    let (mut app, rx) = adopted(two_in_a_row(), "r1");
    app.native_queue.push(queued_track(&file("q"), "q"));
    at(&mut app, spotify_obs("r1", 300));
    assert!(is_file_start(&drain(&rx)[0], "q"));
    fail_start(&mut app, Repeat::One);
    let events = drain(&rx);
    assert_eq!(
      file_starts(&events),
      0,
      "the queued file is not started again"
    );
    assert!(events.iter().any(|e| is_context_start(e, "r2")));
  }

  mod history;
  mod shown;

  #[test]
  fn next_during_a_song_file_of_a_mixed_playlist_takes_the_queue_first_then_the_pending_switch() {
    let (mut app, rx) = adopted(two_in_a_row(), "r2");
    at(&mut app, spotify_obs("r2", 300));
    drain(&rx);
    assert!(app.request_context_switch("spotify:album:n".into(), "N".into()));
    app.native_queue.push(queued_track(&file("q"), "q"));
    app.next_track();
    assert!(is_file_start(&drain(&rx)[0], "q"), "the queue first");
    assert!(app.pending_context_switch().is_some());
    app.native_queue.clear();
    app.next_track();
    assert!(drain(&rx).iter().any(|event| matches!(
      event,
      IoEvent::StartPlayback(Some(context), None, None) if context == "spotify:album:n"
    )));
    assert!(app.pending_context_switch().is_none() && app.mixed_context().is_none());
  }
}
