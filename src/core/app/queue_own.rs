use super::context_switch;
use super::*;
use crate::core::queue_plan::{self, Fix, Started};
use crate::infra::media_metadata::PlaybackSnapshot;

/// A push is not compared against the cluster for this long: it has not echoed yet.
const PUSH_SETTLE: Duration = Duration::from_secs(3);
/// A start spotagui asked for explains track changes for at most this long.
const START_PATIENCE: Duration = Duration::from_secs(12);
/// ... and holds a push back for at most this long (the start replaces what a push would edit).
const START_HOLD: Duration = Duration::from_secs(5);
/// Once as many songs started as starts were asked for, the one that was asked for may still come
/// this much later (a player that names another song first).
const START_TAIL: Duration = Duration::from_secs(3);
/// Pushes in a row the cluster may refuse to take over before the reconcile step gives up
/// (an edit or a track change starts it again).
const PUSH_RETRIES: u8 = 2;
/// The waits before a refused push goes out again.
const REFUSED_WAITS: [Duration; 3] = [
  Duration::from_secs(1),
  Duration::from_secs(3),
  Duration::from_secs(10),
];
/// A push held up by entries of someone else this often in a row replaces them anyway.
const FOREIGN_WAITS: u8 = 3;
/// A Next that was asked for explains a song starting again for this long.
const NEXT_PATIENCE: Duration = Duration::from_secs(5);
/// A song this close to its end when another one starts has ended by itself.
const NATURAL_END_MS: u64 = 3_000;
/// A skip to the own queue's head explains another press for this long.
const SKIP_ON_ITS_WAY: Duration = Duration::from_secs(5);
/// How long before a song's end the own queue acts, on top of one tick (as the sorted list).
const LEAD_MS: u64 = 150;
/// At most this many handed songs are remembered.
const OURS_MAX: usize = 40;

/// Where the hand-over of the own queue's head stands. `App::queue_pushed` says which song.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Stage {
  /// Nothing handed, or what the player holds is not known.
  #[default]
  Wanted,
  /// The push went out (or was taken by Spotify); no queue read has shown it yet.
  Sent,
  /// A queue read showed it.
  Confirmed,
  /// The push was refused, or the player did not take it over.
  Failed,
}

/// How Spotify answered a push.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandAnswer {
  Taken,
  /// The player's queue holds songs spotagui does not know: nothing was sent.
  Foreign,
  Refused,
}

/// A start spotagui asked for and has not seen yet.
#[derive(Debug, Clone)]
struct Asked {
  /// The Spotify track it aims at, when the request names one.
  target: Option<String>,
  /// How many song changes the requests so far explain.
  changes: u8,
  at: Instant,
  until: Instant,
  /// It starts the own queue's head.
  head: bool,
  /// Its song already left the own queue: showing takes no further one.
  taken: bool,
}

/// The place of the playing song at the last tick.
#[derive(Debug, Clone, Copy)]
struct SongPlace {
  position_ms: u64,
  duration_ms: u64,
  at: Instant,
}

impl SongPlace {
  /// The song has ended by now, or is about to.
  fn at_end(&self) -> bool {
    self.position_ms + self.at.elapsed().as_millis() as u64 + NATURAL_END_MS >= self.duration_ms
  }
}

/// The bookkeeping of the hand-over (private to `core/app/`).
#[derive(Debug, Default)]
pub(super) struct HandOver {
  stage: Stage,
  /// Songs spotagui put into Spotify's queue (or took over from it) that it may still list:
  /// never someone else's, and hidden in the Queue tab.
  ours: Vec<String>,
  /// The next push goes out even when it equals the last one: what the player holds is unknown.
  force: bool,
  /// Refused pushes in a row, and when the next try goes out.
  refused: u8,
  retry_at: Option<Instant>,
  /// Pushes in a row held up by someone else's entries.
  foreign: u8,
  /// A queue read is wanted then (a push has settled).
  recheck_at: Option<Instant>,
  /// "Play now": skip to this song as soon as the player has it.
  play_when_taken: Option<String>,
  /// The head a skip went out for, and when; it leaves the queue when it shows.
  skipping: Option<(String, Instant)>,
  /// A head a further press took off the queue before it showed: its report is ours.
  passed: Option<String>,
  asked: Option<Asked>,
  /// A song change was seen since the last start was asked for.
  start_shown: bool,
  /// The song of a start of ours that showed, and when.
  shown: Option<(String, Instant)>,
  next_at: Option<Instant>,
  /// The start being dispatched is the own queue's: it ends no list.
  own_start: bool,
  /// The playlist (or album) a start of the queue's head replaced, and its song to go on with.
  resume: Option<(String, String)>,
  /// The song seen playing last.
  seen: Option<String>,
  place: Option<SongPlace>,
  /// The end of the playing song was acted on.
  acted: bool,
  /// The playing song came from the own queue: the playlist around it does not hold it.
  queued: Option<String>,
}

impl HandOver {
  fn know(&mut self, uris: &[String]) {
    for uri in uris {
      if !self.ours.contains(uri) {
        self.ours.push(uri.clone());
      }
    }
    let excess = self.ours.len().saturating_sub(OURS_MAX);
    self.ours.drain(..excess);
  }

  fn asked_now(&self) -> Option<&Asked> {
    self
      .asked
      .as_ref()
      .filter(|asked| asked.until > Instant::now())
  }

  /// A start is on its way and nothing of it has shown.
  fn start_is_pending(&self) -> bool {
    !self.start_shown
      && self
        .asked_now()
        .is_some_and(|asked| asked.at.elapsed() < START_HOLD)
  }

  fn next_was_asked(&self) -> bool {
    self.next_at.is_some_and(|at| at.elapsed() < NEXT_PATIENCE)
  }

  fn asks(&mut self, target: Option<String>, head: bool) {
    let before = self.asked_now().map_or(0, |asked| asked.changes);
    // The same song from its start is no song change, so nothing is to be waited for.
    if before == 0 && target.is_some() && target == self.seen {
      self.asked = None;
      return;
    }
    self.asked = Some(Asked {
      target,
      changes: before.saturating_add(1),
      at: Instant::now(),
      until: Instant::now() + START_PATIENCE,
      head,
      taken: false,
    });
    self.start_shown = false;
  }

  /// `uri` started: whether a start spotagui asked for explains it, and that start when `uri` is
  /// what it aimed at (or `swapped`: the player's other version of it).
  fn explains(&mut self, uri: &str, swapped: bool) -> (bool, Option<Asked>) {
    self.start_shown = true;
    let Some(mut asked) = self.asked.take().filter(|a| a.until > Instant::now()) else {
      return (false, None);
    };
    if asked.target.as_deref() == Some(uri) || swapped {
      return (true, Some(asked));
    }
    asked.changes = asked.changes.saturating_sub(1);
    if asked.changes == 0 {
      if asked.target.is_none() {
        return (true, None);
      }
      asked.until = asked.until.min(Instant::now() + START_TAIL);
    }
    self.asked = Some(asked);
    (true, None)
  }
}

/// The app-owned queue: `App::native_queue` is the master copy and lives only in spotagui.
/// Spotify's Connect queue (librespot's or Soloist's) is handed at most ONE entry, the head when
/// it is a Spotify track, so the playing context stays and the change is gapless. Decisions are
/// the pure functions of `core/queue_plan.rs`.
///
/// Why: "I can see that it tries to move the queue around, but it doesn't manage to actually
/// reorder it ... the best thing we can do is just have our own fake queue, but still watch for
/// the queue on like if a phone, for example, adds a song, we can still pick that up, remove it
/// from the Spotify queue, and add it to the queue in Spota GUI. But that means that queue edits
/// aren't possible, but that's fine" (user, 2026-12-06).
impl App {
  /// The window hands the leading Spotify run of the own queue to Spotify's queue from now on.
  /// Not called by the terminal frontend, whose queue keeps its suspend/resume behaviour.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn enable_queue_delegation(&mut self) {
    self.queue_delegation = true;
  }

  /// Whether the own queue's Spotify run goes through Spotify's queue now: asked for, and the
  /// Spotify player that takes it is ours, or one spotagui drives (a list in the window's order,
  /// a party guest). A phone that plays by itself keeps its queue.
  ///
  /// Why: handed to any active device, songs queued on a phone were pulled out of the phone's
  /// queue into spotagui's, and were gone from it once spotagui closed.
  pub(crate) fn queue_delegating(&self) -> bool {
    self.queue_delegation
      && self.spotify_queue_is_editable()
      && (!self.another_device_is_active()
        || self.sorted_runs()
        || self.party_parked_queue().is_some())
  }

  /// The uris handed to Spotify's queue: the own queue's head when it is a Spotify track (at most
  /// one). Empty unless delegation is asked for.
  pub fn delegated_queue_uris(&self) -> Vec<String> {
    if !self.queue_delegation {
      return Vec::new();
    }
    // A list spotagui controls hands its one next song when the own queue holds nothing.
    if self.native_queue.is_empty() {
      return self.sorted_handed_next().into_iter().collect();
    }
    let prefix = queue_plan::handed_count(&self.native_queue);
    self.native_queue[..prefix]
      .iter()
      .filter_map(|track| track.uri.clone())
      .collect()
  }

  /// The entries of Spotify's queue group that spotagui put there: what it hands now and what an
  /// earlier hand-over left. The Queue tab and the party's list hide them; they are listed as own
  /// rows or as the list's continuation.
  ///
  /// Why not only the wanted one: right after an add the group still holds the song handed
  /// before, which then showed twice until the push and the next read were through.
  pub fn handed_queue_uris(&self) -> Vec<String> {
    let mut uris = self.hand.ours.clone();
    for uri in self.delegated_queue_uris().iter().chain(&self.queue_pushed) {
      if !uris.contains(uri) {
        uris.push(uri.clone());
      }
    }
    uris
  }

  /// The entries of Spotify's queue group a push may replace; `None` when it replaces whatever is
  /// there (a party guest's player, or entries that would not leave).
  pub(crate) fn queue_known_entries(&self) -> Option<Vec<String>> {
    if self.party_parked_queue().is_some() || self.hand.foreign >= FOREIGN_WAITS {
      return None;
    }
    Some(self.handed_queue_uris())
  }

  /// Whether the next entry of the own queue is one Spotify's player plays by itself, so the
  /// end of a context track must not suspend the context.
  pub(crate) fn queue_head_is_delegated(&self) -> bool {
    self.queue_delegating() && queue_plan::handed_count(&self.native_queue) > 0
  }

  /// The own queue changed by hand: the push goes out with the next tick.
  pub(super) fn note_user_queue_edit(&mut self) {
    self.queue_push_pending = true;
    self.queue_push_retries = 0;
    self.hand.refused = 0;
  }

  /// A start of ours went out: what the player keeps of its queue group is not known, so the next
  /// push is sent whatever it holds (an empty one too). Only when something may be there.
  pub(super) fn queue_group_is_unknown(&mut self) {
    self.hand.force |= !self.queue_pushed.is_empty();
    self.queue_pushed.clear();
    self.hand.stage = Stage::Wanted;
    self.queue_push_pending = true;
  }

  /// The own queue is emptied by hand: what Spotify's queue lists goes with it.
  pub(super) fn queue_clears_the_group(&mut self) {
    if !self.queue_delegating() || self.queue_manual_count == 0 {
      return;
    }
    let group = self.queue_group_uris();
    self.hand.know(&group);
    self.hand.force = true;
  }

  /// The uris of the hand-queued entries the last read of Spotify's queue listed.
  fn queue_group_uris(&self) -> Vec<String> {
    let entries = self.queue.iter().flat_map(|state| state.queue.iter());
    entries
      .take(self.queue_manual_count.min(queue_plan::QUEUE_WINDOW))
      .map(|item| match item {
        PlayableInfo::Track(t) => t.uri.clone().unwrap_or_default(),
        PlayableInfo::Episode(e) => e.uri.clone().unwrap_or_default(),
      })
      .collect()
  }

  /// Sends the wanted push, once per tick however many edits came. Called by the driver.
  pub fn flush_user_queue(&mut self) {
    if self.hand.recheck_at.is_some_and(|at| at <= Instant::now()) {
      self.hand.recheck_at = None;
      self.request_up_next();
    }
    if self.hand.retry_at.is_some_and(|at| at <= Instant::now()) {
      self.hand.retry_at = None;
      self.queue_push_pending = true;
    }
    if !self.queue_push_pending {
      return;
    }
    // A guest's player holds the host's next song: `party_keep_next` hands it.
    if self.party_parked_queue().is_some() {
      self.queue_push_pending = false;
      return;
    }
    // The wish stays: it goes out once the player can take it.
    if !self.queue_delegating() || self.hand.start_is_pending() || self.sorted_is_moving() {
      return;
    }
    if self.queue_waits_for_the_cluster() {
      return;
    }
    if self.soloist_is_target() && self.soloist_reported_uri().is_none() {
      return;
    }
    let uris = self.delegated_queue_uris();
    // The head is being started by name: handed over too, it would play twice. A player that
    // held a file reports its old song first, which looks like the start having shown.
    if self.hand.asked_now().is_some_and(|asked| {
      !asked.taken && asked.target.is_some() && asked.target.as_ref() == uris.first()
    }) {
      return;
    }
    self.queue_push_pending = false;
    // An edit that leaves the head alone (an add at the end) changes nothing for Spotify.
    if uris == self.queue_pushed && !self.hand.force {
      return;
    }
    let before = std::mem::replace(&mut self.queue_pushed, uris.clone());
    self.hand.know(&before);
    self.hand.know(&uris);
    self.hand.force = false;
    self.hand.retry_at = None;
    self.hand.stage = Stage::Sent;
    self.queue_push_settle_until = Some(Instant::now() + PUSH_SETTLE);
    self.dispatch(IoEvent::SetUserQueue(uris));
  }

  /// A start of ours shows in Soloist's report, but the poll still names the song before it.
  ///
  /// Why: a push keeps what Spotify last knew to follow, which is then still the old playlist: its
  /// songs would play after the song that just started.
  fn queue_waits_for_the_cluster(&mut self) -> bool {
    let Some((song, since)) = self.hand.shown.clone() else {
      return false;
    };
    let polled = crate::infra::media_metadata::raw_playback_snapshot(self).and_then(|s| s.item_uri);
    let waits = polled.is_some_and(|polled| polled != song)
      && self.hand.seen.as_ref() == Some(&song)
      && since.elapsed() < START_HOLD;
    if !waits {
      self.hand.shown = None;
    }
    waits
  }

  /// Takes the handed song out of Spotify's queue now, on a device that will not be spotagui's
  /// to drive any more.
  pub(super) fn queue_take_back(&mut self) {
    if self.queue_pushed.is_empty() || self.party_parked_queue().is_some() {
      return;
    }
    let before = std::mem::take(&mut self.queue_pushed);
    self.hand.know(&before);
    self.hand.stage = Stage::Wanted;
    self.dispatch(IoEvent::SetUserQueue(Vec::new()));
  }

  /// A start spotagui asked for has not shown yet.
  pub(super) fn queue_start_is_pending(&self) -> bool {
    self.hand.start_is_pending()
  }

  /// Spotify answered the push of `sent`. A refused one is not taken for done: it goes out again
  /// after a moment, a few times, and the head is started by us at the song's end when none
  /// worked (`queue_boundary`).
  pub(crate) fn queue_push_answered(&mut self, sent: &[String], answer: HandAnswer) {
    // A newer push is on its way, or the player is a guest's.
    if sent != self.queue_pushed || self.party_parked_queue().is_some() {
      return;
    }
    let plays_now = self
      .hand
      .play_when_taken
      .as_ref()
      .is_some_and(|uri| sent.first() == Some(uri));
    match answer {
      HandAnswer::Taken => {
        self.hand.foreign = 0;
        self.queue_push_settle_until = Some(Instant::now() + PUSH_SETTLE);
        self.hand.recheck_at = Some(Instant::now() + PUSH_SETTLE);
        if plays_now {
          self.hand.play_when_taken = None;
          self.queue_skip_to_head();
        }
      }
      HandAnswer::Foreign => {
        // The read that follows brings them into the own queue, and the push goes out then; the
        // retry is for a read that fails.
        self.hand.foreign += 1;
        self.queue_pushed.clear();
        self.hand.stage = Stage::Wanted;
        self.hand.force = true;
        self.hand.retry_at = Some(Instant::now() + PUSH_SETTLE);
        self.queue_push_settle_until = None;
        self.queue_push_retries = 0;
        self.request_up_next();
      }
      HandAnswer::Refused => {
        self.queue_pushed.clear();
        self.hand.stage = Stage::Failed;
        self.hand.force = true;
        self.queue_push_settle_until = None;
        if let Some(wait) = REFUSED_WAITS.get(usize::from(self.hand.refused)) {
          self.hand.refused += 1;
          self.hand.retry_at = Some(Instant::now() + *wait);
        }
        if plays_now {
          self.hand.play_when_taken = None;
          self.start_queue_head("");
        }
      }
    }
  }

  /// Play next: puts `tracks` in front of the own queue, keeping their order (a later press
  /// plays before an earlier one). Returns how many were queued.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn queue_next_many(&mut self, tracks: Vec<TrackInfo>) -> usize {
    // A party guest sends the whole selection as one request.
    if self.party_guest_ask(GuestAsk::Queue {
      uris: tracks
        .iter()
        .filter_map(|track| track.uri.clone())
        .collect(),
      front: true,
    }) {
      return 0;
    }
    let mut tracks = tracks;
    // Last to first at the front: the selection ends up in row order. Another device's queue only
    // takes songs at its end, first to last.
    if !tracks
      .iter()
      .all(|track| self.queue_add_goes_to_the_device(track.uri.as_deref().unwrap_or_default()))
    {
      tracks.reverse();
    }
    let mut queued = 0;
    for track in tracks {
      if self.queue_next(track) {
        queued += 1;
      }
    }
    queued
  }

  /// Once per tick, before the lists' own watchers: follows the song that plays. `snapshot` is
  /// what the poll knows; Soloist's own report goes first when it is the player.
  ///
  /// Why: the queue was popped by the poll while the queue read hung on Soloist's report, a
  /// quarter of a second earlier. The read then missed the song that had just started and handed
  /// it over a second time while it played.
  pub fn queue_watch(&mut self, snapshot: Option<&PlaybackSnapshot>) {
    if !self.queue_delegation {
      return;
    }
    let polled = snapshot.and_then(|s| s.item_uri.clone());
    let Some(uri) = self.soloist_reported_uri().or_else(|| polled.clone()) else {
      self.hand.seen = None;
      self.hand.place = None;
      return;
    };
    self.queue_song_seen(&uri);
    let Some(snapshot) = snapshot.filter(|_| polled.as_deref() == Some(&uri)) else {
      return;
    };
    let duration_ms = u64::from(snapshot.metadata.duration_ms);
    if duration_ms == 0 {
      return;
    }
    let position_ms = self
      .soloist_position_ms()
      .unwrap_or(snapshot.progress_ms as u64);
    let repeats_one = snapshot.repeat == Some(rspotify::model::enums::RepeatState::Track);
    // The same song from its start again, after its end or a Next: it was next in the queue.
    let again = self.hand.place.is_some_and(|before| {
      position_ms < 5_000
        && position_ms + 1_000 < before.position_ms
        && (before.position_ms + NATURAL_END_MS >= before.duration_ms || self.hand.next_was_asked())
    });
    if again && !repeats_one {
      self.queue_song_again(&uri);
    }
    self.hand.place = Some(SongPlace {
      position_ms,
      duration_ms,
      at: Instant::now(),
    });
    self.queue_boundary(
      duration_ms.saturating_sub(position_ms),
      snapshot.is_playing && self.soloist_position_is_sound(),
      repeats_one,
    );
  }

  /// Soloist named the song it plays (`new`: as a track that started, not in a state report).
  /// Taken at once: a song it plays only for a moment (Next, Next) is seen too.
  #[cfg_attr(not(feature = "soloist"), allow(dead_code))]
  pub(crate) fn queue_note_report(&mut self, new: bool) {
    let Some(uri) = self
      .soloist_reported_uri()
      .filter(|_| self.queue_delegation)
    else {
      return;
    };
    if self.hand.seen.as_ref() != Some(&uri) {
      self.queue_song_seen(&uri);
      return;
    }
    let ended = self.hand.place.is_some_and(|place| place.at_end()) || self.hand.next_was_asked();
    let repeats_one = crate::infra::media_metadata::raw_playback_snapshot(self)
      .is_some_and(|s| s.repeat == Some(rspotify::model::enums::RepeatState::Track));
    if new && ended && !repeats_one {
      #[cfg(feature = "soloist")]
      if let Some(link) = self.soloist_link() {
        // The report names no new place: without one the song would look ended for a second time.
        link.note_seek(0);
      }
      self.queue_song_again(&uri);
    }
  }

  fn queue_song_seen(&mut self, uri: &str) {
    if self.hand.seen.as_deref() != Some(uri) {
      let was_playing = self.hand.seen.is_some();
      self.queue_track_started(uri, was_playing);
    }
  }

  /// The playing song started once more: the next entry of the queue (or of a controlled list)
  /// when that is the same song.
  fn queue_song_again(&mut self, uri: &str) {
    let queued = self
      .native_queue
      .first()
      .is_some_and(|track| track.uri.as_deref() == Some(uri));
    if queued {
      self.queue_track_started(uri, true);
    } else if self.native_queue.is_empty() && self.sorted_next() == Some(uri) {
      self.sorted_note_song_again();
      self.queue_track_started(uri, true);
      // The queue read for the first time it played names the same song: it would pass for this one's.
      self.refresh_up_next();
    }
  }

  /// The song that plays is about to end. Acts once per song, and only where the player will not
  /// go on by itself: the hand-over failed, or the queue's song replaced the playlist.
  fn queue_boundary(&mut self, remaining_ms: u64, playing: bool, repeats_one: bool) {
    let lead = LEAD_MS + self.user_config.behavior.tick_rate_milliseconds;
    if self.hand.acted
      || self.hand.start_is_pending()
      || !crate::core::mixed_plan::boundary_due(Some(remaining_ms), lead, playing)
    {
      return;
    }
    self.hand.acted = true;
    if !repeats_one && self.native_queue.is_empty() && self.context_switch.is_some() {
      // Not left to the next song change: after the last song of a list there is none, and a
      // list that starts its next song itself would hide it.
      self.queue_hush();
      self.start_pending_context_switch();
      return;
    }
    if repeats_one || !self.queue_delegating() {
      return;
    }
    if self.queue_head_is_delegated() {
      if self.hand.stage == Stage::Failed {
        log::info!("own queue: the player did not take the next song, starting it");
        self.start_queue_head("");
      }
      return;
    }
    if self.native_queue.is_empty() {
      self.queue_resume_context();
    }
  }

  /// Silences the player just before a song of another list is asked for: the start takes a
  /// request, and the old list's next song would be heard meanwhile.
  fn queue_hush(&mut self) {
    #[cfg(feature = "soloist")]
    if let Some(link) = self
      .soloist_link
      .as_ref()
      .filter(|_| self.soloist_is_target())
    {
      link.pause();
    }
  }

  /// Goes on with the playlist a start of the queue's head replaced. Returns whether it started.
  ///
  /// Why: a player given one song (or a list of songs, of which Soloist plays only the first) has
  /// left the playlist, so nothing would follow the queue.
  fn queue_resume_context(&mut self) -> bool {
    let Some((context, next)) = self.hand.resume.take() else {
      return false;
    };
    if self.context_switch.is_some() {
      self.start_pending_context_switch();
      return true;
    }
    let player_next = self.hand.seen.as_deref().and_then(|current| {
      super::sorted_play::player_next_of(self.queue.as_ref(), self.queue_manual_count, current)
    });
    if super::sorted_play::player_follows(player_next, &next) {
      return false;
    }
    log::info!("own queue: done, the playlist goes on at {next}");
    self.hand.own_start = true;
    self.start_playback_track_in_context(context, next);
    self.hand.own_start = false;
    self.queue_group_is_unknown();
    true
  }

  /// A track change was seen (`uri` plays now; `was_playing` when another track played before).
  /// Pops what was played off the own queue; when something else than the expected entry started
  /// at a boundary (the engine dropped the queue, skipped wrong, or went its own way), starts the
  /// right track ourselves, accepting a short cut. Never trusts Spotify's queue as truth.
  pub fn queue_track_started(&mut self, uri: &str, was_playing: bool) {
    if !self.queue_delegation || self.queue_owns_playback() {
      return;
    }
    let swapped = self.queue_head_was_swapped(uri);
    self.hand.seen = Some(uri.to_owned());
    self.hand.queued = None;
    let ended =
      self.hand.place.take().is_some_and(|place| place.at_end()) || self.hand.next_was_asked();
    self.hand.next_at = None;
    self.hand.acted = false;
    let (asked, shown) = self.hand.explains(uri, swapped);
    if shown.is_some() {
      self.hand.shown = Some((uri.to_owned(), Instant::now()));
    }
    if self
      .hand
      .skipping
      .as_ref()
      .is_some_and(|(head, _)| head == uri)
    {
      self.hand.skipping = None;
    }
    let passed = self.hand.passed.take_if(|head| head == uri).is_some();
    let muted = asked || passed || self.party_pick_settles();
    self.queue_push_retries = 0;
    self.hand.refused = 0;
    self.queue_push_pending |= self.hand.stage == Stage::Failed;
    let queued = self.delegated_queue_uris();
    let queue_was_empty = self.native_queue.is_empty();
    // The handed song is a controlled list's next, not an own queue entry: the list's session
    // judges it (and hands the one after); nothing is popped or corrected here.
    let queued = if queue_was_empty { Vec::new() } else { queued };
    if queue_was_empty && !self.queue_pushed.is_empty() {
      // Our own start leaves the player's copy of the song where it was.
      self.hand.force |= shown.is_some();
      self.queue_pushed.retain(|pushed| pushed != uri);
      self.queue_push_pending = true;
    }
    let taken = shown.as_ref().is_some_and(|asked| asked.taken);
    let started = if taken {
      Started::Nothing
    } else if swapped && !queued.is_empty() {
      Started::Pop(0)
    } else if !self.queue_delegating() && !self.queue_pushed.iter().any(|pushed| pushed == uri) {
      // A device that plays by itself owes the own queue nothing.
      Started::Nothing
    } else {
      queue_plan::check_started(&queued, uri, muted)
    };
    match started {
      Started::Nothing => {
        let resumes = self.hand.resume.as_ref().map(|(_, next)| next == uri);
        if resumes == Some(true) {
          self.hand.resume = None;
        } else if resumes.is_some() && queue_was_empty && ended && !muted && was_playing {
          self.queue_resume_context();
        }
      }
      Started::Pop(at) => {
        // Only the played entry leaves: an out-of-order start must not drop the ones before it.
        let played = self.native_queue.remove(at);
        // Its title and cover are known to the window before the poll names it.
        self.remember_played_track(played);
        self.hand.queued = Some(uri.to_owned());
        if shown.is_some() || swapped {
          // Started by us, or under another uri: the player may still hold its copy.
          self.queue_group_is_unknown();
        } else if let Some(pos) = self.queue_pushed.iter().position(|u| u == uri) {
          self.queue_pushed.remove(pos);
        }
        // The next head goes to Spotify now (nothing when the queue is empty).
        self.queue_push_pending = true;
        self.hand.play_when_taken = None;
        // A mixed playlist and a sorted list keep their place while the queued song plays.
        self.mixed_note_queued_start(uri);
        self.sorted_note_queued_start(uri);
        #[cfg(feature = "ai-dj")]
        self.dj.reset_refill_backoff();
        self
          .plugin_data_generations
          .bump(crate::core::app::PluginDataKind::Queue);
      }
      Started::Correct => {
        if was_playing && self.queue_delegating() {
          crate::core::skip_trace::note("own queue: corrective start", Some(uri));
          self.start_queue_head(uri);
        }
      }
    }
    if context_switch::fires(
      self.context_switch.is_some(),
      queue_was_empty,
      muted,
      was_playing,
    ) {
      self.start_pending_context_switch();
    }
  }

  /// Whether `uri` is the own queue's head under another uri: Spotify plays another version of a
  /// song it cannot play here. True for a song nobody listed that starts exactly where the head
  /// was due: after the song before it ended with the head in the player's queue, or on our own
  /// start of the head.
  ///
  /// Why: compared by uri alone such a song never left the queue and started again after every
  /// song. A song that starts in the middle of another was picked by someone (a phone), so it is
  /// not taken for the head.
  fn queue_head_was_swapped(&self, uri: &str) -> bool {
    let Some(head) = self.native_queue.first().and_then(|t| t.uri.as_deref()) else {
      return false;
    };
    let (Some(before), Some(state)) = (self.hand.seen.as_deref(), self.queue.as_ref()) else {
      return false;
    };
    let is = |item: &PlayableInfo, uri: &str| match item {
      PlayableInfo::Track(t) => t.uri.as_deref() == Some(uri),
      PlayableInfo::Episode(e) => e.uri.as_deref() == Some(uri),
    };
    let listed = self
      .native_queue
      .iter()
      .take(queue_plan::QUEUE_WINDOW)
      .any(|t| t.uri.as_deref() == Some(uri))
      || state.queue.iter().any(|item| is(item, uri))
      || self.sorted_holds(uri);
    if listed || before == uri {
      return false;
    }
    let ours = self
      .hand
      .asked_now()
      .is_some_and(|asked| asked.head && asked.target.as_deref() == Some(head));
    let due = self.hand.stage == Stage::Confirmed
      && self.queue_pushed.first().map(String::as_str) == Some(head)
      && state
        .currently_playing
        .as_ref()
        .is_some_and(|item| is(item, before))
      && (self.hand.place.is_some_and(|place| place.at_end()) || self.hand.next_was_asked());
    ours || (due && self.hand.asked_now().is_none())
  }

  /// The player holds exactly the own queue's head as its next song, as far as is known.
  fn queue_head_is_held(&self) -> bool {
    !self.hand.force
      && !self.queue_pushed.is_empty()
      && self.queue_pushed == self.delegated_queue_uris()
      && self.hand.stage != Stage::Failed
  }

  /// Plays the own queue's head now: the player gets it as its next song and skips to it, so the
  /// playlist or list that runs is not replaced and goes on after the queue. Without a player
  /// that plays, or one that refuses the song, it is started instead.
  pub(super) fn queue_play_head_now(&mut self) {
    if self.hand.seen.is_none() {
      self.start_queue_head("");
    } else if self.queue_head_is_held() {
      self.queue_skip_to_head();
    } else {
      self.hand.play_when_taken = self.delegated_queue_uris().pop();
      self.hand.force = true;
      self.hand.asked = None;
      self.note_user_queue_edit();
      // Out now, not at the next tick: the skip waits for its answer.
      self.flush_user_queue();
    }
  }

  fn queue_note_skip(&mut self) {
    self.hand.skipping = self
      .delegated_queue_uris()
      .pop()
      .map(|uri| (uri, Instant::now()));
  }

  /// Next again while the own queue's head is still on its way: that song counts as passed, and
  /// the one after it is started by name (a second skip would reach the playlist, the player
  /// holds only one song of the queue). Returns whether the press is done with that.
  ///
  /// Why: "it should be fast in the GUI and handle the rest in the back": quick presses add up.
  pub(super) fn queue_next_passes_head(&mut self) -> bool {
    if self.playback_owner() != PlaybackOwner::Spotify || !self.queue_delegating() {
      return false;
    }
    let Some(head) = self.native_queue.first().and_then(|t| t.uri.clone()) else {
      return false;
    };
    let skipped = self
      .hand
      .skipping
      .as_ref()
      .is_some_and(|(uri, at)| *uri == head && at.elapsed() < SKIP_ON_ITS_WAY);
    let awaited = self.hand.play_when_taken.as_ref() == Some(&head);
    let started = !self.hand.start_shown
      && self
        .hand
        .asked_now()
        .is_some_and(|asked| !asked.taken && asked.target.as_ref() == Some(&head));
    if !(skipped || awaited || started) {
      return false;
    }
    let passed = self.native_queue.remove(0);
    self.remember_played_track(passed);
    self.hand.skipping = None;
    self.hand.play_when_taken = None;
    if let Some(asked) = self.hand.asked.as_mut() {
      asked.taken = true;
    }
    self.hand.queued = Some(head.clone());
    self.hand.passed = Some(head.clone());
    self.mixed_note_queued_start(&head);
    self.sorted_note_queued_start(&head);
    self.queue_push_pending = true;
    self
      .plugin_data_generations
      .bump(crate::core::app::PluginDataKind::Queue);
    self.display_revisions.bump(DisplayDomain::Queue);
    if !self.queue_head_is_delegated() {
      // Given the passed song by name, the player has left the playlist: go on with it from here.
      if started && self.native_queue.is_empty() && self.hand.resume.is_some() {
        self.hand.seen = Some(head);
        return self.queue_resume_context();
      }
      return false;
    }
    let Some(next) = self.delegated_queue_uris().pop() else {
      return false;
    };
    if self.mixed_context().is_some() {
      self.mixed_play_queue_head(next);
    } else {
      self.start_queue_head("");
    }
    true
  }

  fn queue_skip_to_head(&mut self) {
    self.queue_note_skip();
    let paused = crate::infra::media_metadata::raw_playback_snapshot(self)
      .is_some_and(|snapshot| !snapshot.is_playing);
    self.dispatch(IoEvent::NextTrack);
    if paused {
      // A paused player may stay paused after a skip.
      self.dispatch(IoEvent::StartPlayback(None, None, None));
    }
  }

  /// Next pressed under a Spotify player: the head is handed first when the player does not hold
  /// it yet, and after the queue the replaced playlist goes on. Returns whether it was handled.
  pub(super) fn queue_transport_next(&mut self) -> bool {
    if self.playback_owner() != PlaybackOwner::Spotify || !self.queue_delegating() {
      return false;
    }
    if self.queue_head_is_delegated() {
      if self.hand.seen.is_none() {
        return false;
      }
      if self.queue_head_is_held() {
        // The usual skip goes out: it plays the head.
        self.queue_note_skip();
        return false;
      }
      self.queue_play_head_now();
      return true;
    }
    self.native_queue.is_empty() && self.queue_resume_context()
  }

  /// Starts the first entry of the own queue now (the correction of a wrong start, or a player
  /// that refused it): that track plus the context's continuation as one `PlayUris` list, because
  /// Spotify's player holds no way to start a single track and keep its context. The rest of the
  /// own queue reaches Spotify's queue by the push that follows once the start has shown. The
  /// playlist it replaces is noted and goes on after the queue. `avoid` is the uri that must not
  /// come again in the continuation (the wrong track that started).
  pub(super) fn start_queue_head(&mut self, avoid: &str) {
    let queued = self.delegated_queue_uris();
    let Some(head) = queued.first() else {
      return;
    };
    let upcoming: Vec<String> = self
      .queue
      .as_ref()
      .map(|state| {
        state
          .queue
          .iter()
          .skip(self.queue_manual_count)
          .filter_map(|item| match item {
            PlayableInfo::Track(t) => t.uri.clone(),
            PlayableInfo::Episode(_) => None,
          })
          .collect()
      })
      .unwrap_or_default();
    // A mixed or sorted list keeps its own place and goes on from it.
    if self.hand.resume.is_none() && self.mixed_context().is_none() && !self.sorted_runs() {
      let context = crate::infra::media_metadata::raw_playback_snapshot(self)
        .and_then(|snapshot| snapshot.context_uri)
        .filter(|uri| uri.starts_with("spotify:") && !uri.starts_with("spotify:track:"));
      self.hand.resume = context.zip(upcoming.first().cloned());
    }
    let continuation: Vec<String> = if self.sorted_handed_next().is_some() {
      // Its session gives the player one song at a time.
      Vec::new()
    } else {
      upcoming
        .into_iter()
        .filter(|uri| uri != avoid && uri != head)
        .collect()
    };
    let uris = queue_plan::correction_uris(&queued[..1], &continuation);
    self.sorted_note_queue_start(head);
    // Our own start is no hand-made one: it must not cancel a pending context switch.
    let pending = self.context_switch.take();
    let own = self.mixed_enter_own();
    self.hand.own_start = true;
    self.dispatch(IoEvent::StartPlayback(None, Some(uris), Some(0)));
    self.hand.own_start = false;
    self.mixed_leave_own(own);
    self.context_switch = pending;
    self.queue_group_is_unknown();
  }

  /// A start of the app's own begins: it ends no list and drops no playlist to go on with.
  #[cfg_attr(not(feature = "soloist"), allow(dead_code))]
  pub(super) fn queue_enter_own(&mut self) -> bool {
    std::mem::replace(&mut self.hand.own_start, true)
  }

  #[cfg_attr(not(feature = "soloist"), allow(dead_code))]
  pub(super) fn queue_leave_own(&mut self, before: bool) {
    self.hand.own_start = before;
  }

  /// Whether `song`, about to start again, is one of the own queue's that played inside
  /// `context`: then it starts alone, and the playlist is noted to go on after the queue.
  #[cfg_attr(not(feature = "soloist"), allow(dead_code))]
  pub(super) fn queue_song_goes_on_alone(&mut self, song: &str, context: &str) -> bool {
    if self.hand.queued.as_deref() != Some(song) {
      return false;
    }
    if self.hand.resume.is_none() && self.mixed_context().is_none() && !self.sorted_runs() {
      let next = self.queue.as_ref().and_then(|state| {
        let mut after = state.queue.iter().skip(self.queue_manual_count);
        after.find_map(|item| match item {
          PlayableInfo::Track(t) => t.uri.clone().filter(|uri| uri != song),
          PlayableInfo::Episode(_) => None,
        })
      });
      self.hand.resume = next.map(|next| (context.to_owned(), next));
    }
    true
  }

  /// The own queue's Spotify song `uri` is due (it was taken off the queue) while no librespot
  /// player exists to play it in the queue slot: the window under Soloist, after a song file
  /// ended. It starts as an ordinary start of that one song; the own queue's next is handed to
  /// the player after it. `false` (nothing done) outside the window's own queue or without
  /// Soloist, where the queue slot's old path answers.
  ///
  /// Why: the queue slot needs librespot, so under Soloist a song queued while a file played was
  /// skipped with "Native streaming isn't connected" at the file's end.
  #[cfg_attr(not(feature = "streaming"), allow(dead_code))]
  pub(crate) fn queue_start_on_soloist(&mut self, uri: &str, soloist: bool) -> bool {
    if !self.queue_delegation || !soloist {
      return false;
    }
    log::info!("queued {uri} starts on Soloist (no queue slot without librespot)");
    let pending = self.context_switch.take();
    let own = self.mixed_enter_own();
    self.dispatch(IoEvent::StartPlayback(
      None,
      Some(vec![uri.to_owned()]),
      None,
    ));
    self.mixed_leave_own(own);
    self.context_switch = pending;
    if let Some(asked) = self.hand.asked.as_mut() {
      asked.taken = true;
    }
    self.queue_group_is_unknown();
    true
  }

  /// A fetched Spotify queue is stored: compares its queue group with the handed head. An entry
  /// that is not ours (a phone added it) goes to the end of the own queue and the push that
  /// follows takes it out of Spotify's queue; a vanished head is handed again, unless it is the
  /// song that plays. Bounded, and silent while a hand-over has not echoed yet.
  pub(crate) fn reconcile_user_queue(&mut self) {
    if !self.queue_delegating() || self.queue_push_pending || self.hand.start_is_pending() {
      return;
    }
    // While a guest follows its host, Spotify's queue holds the host's next song, not an own one.
    if self.party_parked_queue().is_some() {
      return;
    }
    let Some(state) = self.queue.as_ref() else {
      return;
    };
    // Nothing plays: there is no cluster queue to compare, a push would find no device.
    let playing = match state.currently_playing.as_ref() {
      Some(PlayableInfo::Track(t)) => t.uri.clone(),
      Some(PlayableInfo::Episode(e)) => e.uri.clone(),
      None => return,
    };
    let publishes = !state.queue.is_empty();
    let cluster = self.queue_group_uris();
    let handed = self.delegated_queue_uris();
    if self
      .queue_push_settle_until
      .is_some_and(|until| until > Instant::now())
    {
      // Only good news counts this early: a read may still show the state before the push.
      if !handed.is_empty() && cluster == handed && self.queue_pushed == handed {
        self.hand.stage = Stage::Confirmed;
      }
      return;
    }
    // The head is what plays and its start was not seen here yet: it is played, not lost.
    if handed.first() == playing.as_ref() && self.hand.seen != playing && !handed.is_empty() {
      return;
    }
    self
      .hand
      .ours
      .retain(|uri| cluster.contains(uri) || handed.contains(uri));
    match queue_plan::reconcile(&handed, &cluster, &self.hand.ours) {
      Fix::Nothing => {
        self.hand.know(&handed);
        self.hand.stage = if handed.is_empty() {
          Stage::Wanted
        } else {
          Stage::Confirmed
        };
        self.queue_pushed = handed;
        self.hand.force = false;
        self.hand.refused = 0;
        self.hand.retry_at = None;
        self.queue_push_retries = 0;
      }
      Fix::Push => {
        // A refused push has its own clock.
        if self.hand.stage == Stage::Failed {
          return;
        }
        if self.queue_push_retries < PUSH_RETRIES {
          self.queue_push_retries += 1;
          self.hand.force = true;
          self.queue_push_pending = true;
        } else if publishes && handed.first().is_some_and(|head| !cluster.contains(head)) {
          // A player that lists nothing at all proves nothing.
          self.hand.stage = Stage::Failed;
        }
      }
      Fix::Import(at) => {
        let group: Vec<PlayableInfo> = self
          .queue
          .iter()
          .flat_map(|state| state.queue.iter().take(cluster.len()).cloned())
          .collect();
        for index in at {
          // Known from now on: a player that keeps the entry does not bring it in twice.
          self.hand.know(&cluster[index..=index]);
          // An episode cannot join the own queue: it is only taken out of Spotify's.
          if let Some(PlayableInfo::Track(track)) = group.get(index) {
            self.native_queue.push(track.clone());
          }
        }
        self.hand.force = true;
        self.hand.retry_at = None;
        self.queue_push_pending = true;
        self
          .plugin_data_generations
          .bump(crate::core::app::PluginDataKind::Queue);
      }
    }
  }

  /// Notes a start spotagui asks for, so the track change it causes is no divergence (called from
  /// `dispatch`). The song it aims at is remembered, not a time: with two quick starts the first
  /// one's song may show before the second's.
  pub(super) fn mute_queue_check_for(&mut self, event: &IoEvent) {
    self.party_log_start(event);
    // A start that is not spotagui's own ends a mixed playlist session.
    self.mixed_note_dispatch(event);
    let replaces = matches!(event, IoEvent::StartPlayback(context, uris, _) if context.is_some() || uris.is_some())
      || matches!(event, IoEvent::ResumeSpotifyContext(..));
    if !self.hand.own_start {
      self.party_note_start(event);
      // And one that is not a sorted list's own ends that list's session.
      self.sorted_note_dispatch(event);
      if replaces || matches!(event, IoEvent::TransferPlaybackToDevice(..)) {
        self.hand.resume = None;
        self.hand.play_when_taken = None;
      }
    }
    // Playing something else by hand drops the switch (`PlayQueueEntry` and previous stay in the
    // context, so they keep it).
    if replaces {
      self.cancel_context_switch();
    }
    if !self.queue_delegation {
      return;
    }
    let target = match event {
      IoEvent::StartPlayback(_, Some(uris), offset) => uris.get(offset.unwrap_or(0)).cloned(),
      IoEvent::ResumeSpotifyContext(_, track) => track.clone(),
      IoEvent::PlayQueueEntry(uri, _) => Some(uri.clone()),
      IoEvent::StartPlayback(Some(_), None, _)
      | IoEvent::PreviousTrack
      | IoEvent::ForcePreviousTrack => None,
      IoEvent::NextTrack => {
        self.hand.next_at = Some(Instant::now());
        return;
      }
      _ => return,
    };
    // A song file is named by its path, not as the player reports it.
    let target = target.filter(|uri| uri.starts_with("spotify:track:"));
    let head = self.hand.own_start
      && self
        .native_queue
        .first()
        .is_some_and(|track| track.uri == target);
    self.hand.asks(target, head);
  }

  /// The timers a later moment would have run out, and the playing song's place near its end.
  #[cfg(test)]
  pub(crate) fn queue_time_passes(&mut self) {
    let now = Instant::now();
    self.queue_push_settle_until = None;
    self.up_next_after = None;
    self.hand.asked = None;
    self.hand.next_at = None;
    self.hand.recheck_at = self.hand.recheck_at.map(|_| now);
    self.hand.retry_at = self.hand.retry_at.map(|_| now);
  }

  #[cfg(all(test, feature = "soloist"))]
  pub(crate) fn queue_goes_back_to(&self, context: &str, song: &str) -> bool {
    self.hand.resume == Some((context.to_owned(), song.to_owned()))
  }

  /// What a poll says, for the tests outside `core/app/`.
  #[cfg(all(test, feature = "soloist"))]
  pub(crate) fn poll_for_test(&mut self, context: rspotify::model::CurrentPlaybackContext) {
    self.current_playback_context = Some(context);
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::app::test_support::session_free_app;
  use crate::core::test_helpers::queued_track;

  fn app_with_queue() -> (App, std::sync::mpsc::Receiver<IoEvent>) {
    let (mut app, rx) = session_free_app();
    app.spotify_connected = true;
    app.enable_queue_delegation();
    (app, rx)
  }

  fn spotify(uri: &str) -> TrackInfo {
    queued_track(uri, uri)
  }

  #[test]
  fn a_queued_song_after_a_file_starts_as_a_plain_start_under_soloist_only() {
    let (mut app, rx) = app_with_queue();
    assert!(!app.queue_start_on_soloist("spotify:track:a", false));
    assert!(
      rx.try_recv().is_err(),
      "librespot keeps its queue slot path"
    );
    assert!(app.queue_start_on_soloist("spotify:track:a", true));
    assert!(matches!(
      rx.try_recv(),
      Ok(IoEvent::StartPlayback(None, Some(uris), None)) if uris == ["spotify:track:a"]
    ));
    let (mut app, rx) = session_free_app();
    assert!(
      !app.queue_start_on_soloist("spotify:track:a", true),
      "without the own queue nothing changes"
    );
    assert!(rx.try_recv().is_err());
  }

  #[test]
  fn delegation_off_hands_nothing_over() {
    let mut app = App::default();
    app.native_queue.push(spotify("spotify:track:a"));
    assert!(app.delegated_queue_uris().is_empty());
  }

  #[test]
  fn only_the_head_is_handed_over() {
    let mut app = App::default();
    app.enable_queue_delegation();
    app.native_queue = vec![spotify("spotify:track:a"), spotify("spotify:track:b")];
    assert_eq!(app.delegated_queue_uris(), ["spotify:track:a"]);
    app.native_queue = vec![spotify("file:///x"), spotify("spotify:track:b")];
    assert!(app.delegated_queue_uris().is_empty());
  }

  #[test]
  fn the_expected_track_starting_leaves_the_own_queue_and_hands_the_next() {
    let (mut app, rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a"), spotify("spotify:track:b")];
    app.queue_pushed = vec!["spotify:track:a".into()];
    app.queue_track_started("spotify:track:a", true);
    assert_eq!(app.delegated_queue_uris(), ["spotify:track:b"]);
    assert!(app.queue_pushed.is_empty());
    app.flush_user_queue();
    assert!(matches!(
      rx.try_recv(),
      Ok(IoEvent::SetUserQueue(uris)) if uris == ["spotify:track:b"]
    ));
  }

  #[test]
  fn a_started_context_is_not_corrected_and_keeps_the_queue() {
    let mut app = App::default();
    app.enable_queue_delegation();
    app.native_queue = vec![spotify("spotify:track:a")];
    app.start_playback_context("spotify:playlist:p".to_owned(), None);
    app.queue_track_started("spotify:track:ctx", true);
    assert_eq!(app.native_queue.len(), 1);
  }

  #[test]
  fn play_next_of_a_selection_keeps_row_order() {
    let mut app = App::default();
    app.enable_queue_delegation();
    app.native_queue = vec![spotify("spotify:track:old")];
    // Without a Spotify owner the tracks still land in the own queue.
    app.queue_next_many(vec![spotify("spotify:track:a"), spotify("spotify:track:b")]);
    let order: Vec<_> = app
      .native_queue
      .iter()
      .filter_map(|t| t.uri.as_deref())
      .collect();
    assert_eq!(
      order,
      ["spotify:track:a", "spotify:track:b", "spotify:track:old"]
    );
  }

  #[test]
  fn no_push_goes_out_while_not_delegating() {
    let (mut app, rx) = session_free_app();
    app.enable_queue_delegation();
    app.native_queue = vec![spotify("spotify:track:a")];
    app.note_user_queue_edit();
    app.flush_user_queue();
    assert!(rx.try_recv().is_err());
  }

  fn cluster_with(app: &mut App, group: &[&str]) {
    app.queue = Some(QueueState {
      currently_playing: Some(PlayableInfo::Track(spotify("spotify:track:now"))),
      queue: group
        .iter()
        .map(|u| PlayableInfo::Track(spotify(u)))
        .chain([PlayableInfo::Track(spotify("spotify:track:ctx"))])
        .collect(),
    });
    app.set_queue_manual_count(group.len());
    app.queue_push_settle_until = None;
  }

  fn pushes(rx: &std::sync::mpsc::Receiver<IoEvent>) -> Vec<Vec<String>> {
    std::iter::from_fn(|| rx.try_recv().ok())
      .filter_map(|e| match e {
        IoEvent::SetUserQueue(uris) => Some(uris),
        _ => None,
      })
      .collect()
  }

  fn uri_list(app: &App) -> Vec<&str> {
    app
      .native_queue
      .iter()
      .filter_map(|t| t.uri.as_deref())
      .collect()
  }

  #[test]
  fn an_edit_hands_only_the_head_once_per_flush() {
    let (mut app, rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a"), spotify("spotify:track:b")];
    app.note_user_queue_edit();
    app.note_user_queue_edit();
    app.flush_user_queue();
    app.flush_user_queue();
    assert_eq!(pushes(&rx), [["spotify:track:a"]]);
  }

  #[test]
  fn an_edit_that_leaves_the_head_alone_sends_nothing() {
    let (mut app, rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a")];
    app.note_user_queue_edit();
    app.flush_user_queue();
    app.native_queue.push(spotify("spotify:track:y"));
    app.note_user_queue_edit();
    app.flush_user_queue();
    assert_eq!(pushes(&rx).len(), 1);
  }

  #[test]
  fn play_next_while_a_head_is_handed_swaps_the_handed_entry() {
    let (mut app, rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a")];
    app.note_user_queue_edit();
    app.flush_user_queue();
    app.queue_next(spotify("spotify:track:b"));
    app.flush_user_queue();
    assert_eq!(uri_list(&app), ["spotify:track:b", "spotify:track:a"]);
    // Replacing the group by [b] takes a out of Spotify's queue and hands b in one command.
    assert_eq!(pushes(&rx), [["spotify:track:a"], ["spotify:track:b"]]);
  }

  #[test]
  fn clearing_the_head_takes_it_out_of_spotifys_queue() {
    let (mut app, rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a")];
    app.note_user_queue_edit();
    app.flush_user_queue();
    app.native_queue.clear();
    app.note_user_queue_edit();
    app.flush_user_queue();
    let sent = pushes(&rx);
    assert_eq!(sent.len(), 2);
    assert!(sent[1].is_empty());
  }

  #[test]
  fn a_phones_track_goes_to_the_end_and_leaves_spotifys_queue() {
    let (mut app, rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a"), spotify("spotify:track:b")];
    app.queue_pushed = vec!["spotify:track:a".into()];
    cluster_with(&mut app, &["spotify:track:a", "spotify:track:phone"]);
    app.reconcile_user_queue();
    assert_eq!(
      uri_list(&app),
      ["spotify:track:a", "spotify:track:b", "spotify:track:phone"]
    );
    app.flush_user_queue();
    assert_eq!(pushes(&rx), [["spotify:track:a"]]);
  }

  #[test]
  fn our_own_handed_head_is_not_imported() {
    let (mut app, rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a")];
    app.queue_pushed = vec!["spotify:track:a".into()];
    cluster_with(&mut app, &["spotify:track:a"]);
    app.reconcile_user_queue();
    assert_eq!(app.native_queue.len(), 1);
    assert!(!app.queue_push_pending);
    assert!(pushes(&rx).is_empty());
  }

  #[test]
  fn imports_are_bounded_when_spotify_keeps_the_entry() {
    let (mut app, _rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a")];
    app.queue_pushed = vec!["spotify:track:a".into()];
    for _ in 0..6 {
      cluster_with(&mut app, &["spotify:track:a", "spotify:track:phone"]);
      app.reconcile_user_queue();
      app.flush_user_queue();
    }
    assert!(app.native_queue.len() <= 1 + PUSH_RETRIES as usize);
  }

  #[test]
  fn a_vanished_head_is_handed_again_a_bounded_number_of_times() {
    let (mut app, rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a")];
    app.queue_pushed = vec!["spotify:track:a".into()];
    for _ in 0..5 {
      cluster_with(&mut app, &[]);
      app.reconcile_user_queue();
      app.flush_user_queue();
    }
    assert_eq!(pushes(&rx).len(), PUSH_RETRIES as usize);
  }

  #[test]
  fn a_stale_fetch_right_after_a_hand_over_is_ignored() {
    let (mut app, _rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a")];
    app.note_user_queue_edit();
    app.flush_user_queue();
    cluster_with(&mut app, &["spotify:track:z"]);
    app.queue_push_settle_until = Some(Instant::now() + Duration::from_secs(2));
    app.reconcile_user_queue();
    assert_eq!(app.native_queue.len(), 1);
  }

  #[test]
  fn the_old_head_echoed_after_play_next_is_not_imported() {
    let (mut app, _rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a")];
    app.note_user_queue_edit();
    app.flush_user_queue();
    app.queue_next(spotify("spotify:track:b"));
    app.flush_user_queue();
    cluster_with(&mut app, &["spotify:track:a"]);
    app.reconcile_user_queue();
    assert_eq!(app.native_queue.len(), 2);
  }

  #[test]
  fn a_wrong_start_at_a_boundary_is_corrected_with_the_head() {
    let (mut app, rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a"), spotify("spotify:track:b")];
    app.queue_pushed = vec!["spotify:track:a".into()];
    app.queue_track_started("spotify:track:ctx", true);
    assert!(matches!(
      rx.try_recv(),
      Ok(IoEvent::StartPlayback(None, Some(uris), Some(0))) if uris[0] == "spotify:track:a"
    ));
    assert!(app.queue_pushed.is_empty());
    assert_eq!(app.native_queue.len(), 2);
  }

  #[test]
  fn the_corrective_start_plays_the_head_then_the_continuation() {
    let (mut app, rx) = app_with_queue();
    app.native_queue = vec![spotify("spotify:track:a"), spotify("spotify:track:b")];
    app.queue = Some(QueueState {
      currently_playing: None,
      queue: vec![
        PlayableInfo::Track(spotify("spotify:track:wrong")),
        PlayableInfo::Track(spotify("spotify:track:c")),
      ],
    });
    app.start_queue_head("spotify:track:wrong");
    match rx.try_recv() {
      Ok(IoEvent::StartPlayback(None, Some(uris), Some(0))) => {
        assert_eq!(uris, ["spotify:track:a", "spotify:track:c"]);
      }
      _ => panic!("expected a PlayUris start"),
    }
    assert!(app.queue_push_pending);
  }
}
