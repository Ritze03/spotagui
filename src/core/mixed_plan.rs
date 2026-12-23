//! The pure decisions of a Spotify playlist that mixes Spotify songs with local files (the
//! `spotify:local:` entries): which entry follows or precedes another, when a boundary asks for a
//! local song, which local song a shuffle inserts, and where a track change landed.
//!
//! No `App`, no clock, no audio: everything takes plain values, so every mix is testable. The
//! `App` side is `core/app/mixed_playlist.rs`.
//!
//! Why this shape ("watch and insert"): the Spotify player keeps playing the real playlist
//! context, which skips the local entries by itself; spotagui only knows the playlist's order
//! (every entry, in order) and inserts the local files where they belong. An own list of songs
//! would replace Spotify's queue view, its shuffle, its repeat and other devices' view of the
//! context.

use std::collections::HashSet;

/// What an entry of the playlist is for playback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
  /// A Spotify track or episode: Spotify's player plays it.
  Spotify,
  /// A local entry that matched a file: spotagui plays the file.
  Local,
  /// A local entry with no file (or an ambiguous one): Spotify skips it and so do we.
  Skip,
}

/// One entry of the playlist, in playlist order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
  /// The entry as the playlist holds it: a Spotify uri, or `spotify:local:...`.
  pub uri: String,
  pub kind: Kind,
  /// The `file://` uri of the matched file (kind `Local` only).
  pub file: Option<String>,
}

// The constructors are the runtime's (the window's frontend); the engine reads the fields.
#[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
impl Entry {
  pub fn spotify(uri: impl Into<String>) -> Self {
    Self {
      uri: uri.into(),
      kind: Kind::Spotify,
      file: None,
    }
  }

  pub fn local(entry: impl Into<String>, file: impl Into<String>) -> Self {
    Self {
      uri: entry.into(),
      kind: Kind::Local,
      file: Some(file.into()),
    }
  }

  pub fn skipped(entry: impl Into<String>) -> Self {
    Self {
      uri: entry.into(),
      kind: Kind::Skip,
      file: None,
    }
  }

  pub fn is_local(&self) -> bool {
    self.kind == Kind::Local
  }

  pub fn is_playable(&self) -> bool {
    self.kind != Kind::Skip
  }

  /// Whether the item the player reports (a Spotify uri, or a `file://` uri) is this entry.
  pub fn is_playing(&self, playing: &str) -> bool {
    match self.kind {
      Kind::Spotify => self.uri == playing,
      Kind::Local => self.file.as_deref() == Some(playing),
      Kind::Skip => false,
    }
  }
}

/// How the playing item repeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Repeat {
  #[default]
  Off,
  /// The whole playlist, wrapping at its ends.
  All,
  /// The current song, again and again.
  One,
}

/// Whether the playlist holds a local song that can play: only then is anything inserted.
pub fn has_local(order: &[Entry]) -> bool {
  order.iter().any(Entry::is_local)
}

/// The index of the entry `playing` names, looking forward from `start` and then wrapping to the
/// front. Why forward: a playlist may hold a song twice, and the search starts where the last
/// known position was, so the next copy is found, not the first.
pub fn find_from(order: &[Entry], playing: &str, start: usize) -> Option<usize> {
  let start = start.min(order.len());
  order[start..]
    .iter()
    .position(|entry| entry.is_playing(playing))
    .map(|at| start + at)
    .or_else(|| {
      order[..start]
        .iter()
        .position(|entry| entry.is_playing(playing))
    })
}

/// The next playable entry after `from`; with `wrap` the search continues at the front and may
/// come back to `from` itself (a playlist of one song).
pub fn next_after(order: &[Entry], from: usize, wrap: bool) -> Option<usize> {
  let after = order
    .iter()
    .enumerate()
    .skip(from + 1)
    .find(|(_, entry)| entry.is_playable())
    .map(|(at, _)| at);
  if after.is_some() || !wrap {
    return after;
  }
  order
    .iter()
    .enumerate()
    .take(from + 1)
    .find(|(_, entry)| entry.is_playable())
    .map(|(at, _)| at)
}

/// The previous playable entry before `from`; with `wrap` the search continues at the back.
pub fn prev_before(order: &[Entry], from: usize, wrap: bool) -> Option<usize> {
  let before = order[..from.min(order.len())]
    .iter()
    .rposition(Entry::is_playable);
  if before.is_some() || !wrap {
    return before;
  }
  order
    .iter()
    .enumerate()
    .skip(from)
    .rev()
    .find(|(_, entry)| entry.is_playable())
    .map(|(at, _)| at)
}

/// Where the entry that sat at `at` in `old` sits in `new` (a playlist was edited), found by its
/// uri; a song that appears twice is the copy nearest to the old place. `None` when it is gone.
pub fn relocate(old: &[Entry], new: &[Entry], at: usize) -> Option<usize> {
  let uri = &old.get(at)?.uri;
  new
    .iter()
    .enumerate()
    .filter(|(_, entry)| &entry.uri == uri)
    .min_by_key(|(place, _)| place.abs_diff(at))
    .map(|(place, _)| place)
}

/// Where the first playable entry after `at` of `old` that is still in `new` sits there: what
/// follows an entry that was removed.
pub fn relocate_after(old: &[Entry], new: &[Entry], at: usize) -> Option<usize> {
  (at + 1..old.len())
    .filter(|&place| old[place].is_playable())
    .find_map(|place| relocate(old, new, place))
    .filter(|&place| new[place].is_playable())
}

/// The first playable entry.
pub fn first_playable(order: &[Entry]) -> Option<usize> {
  order.iter().position(Entry::is_playable)
}

/// What comes after the current song.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
  /// This entry plays next.
  To(usize),
  /// The same song again (repeat one, at a natural end).
  Same,
  /// Nothing: the playlist is over.
  End,
}

/// The step at a natural end of the song at `cur`. Repeat one repeats it; repeat all wraps.
pub fn step_forward(order: &[Entry], cur: usize, repeat: Repeat) -> Step {
  match repeat {
    Repeat::One => Step::Same,
    Repeat::All => next_after(order, cur, true).map_or(Step::End, Step::To),
    Repeat::Off => next_after(order, cur, false).map_or(Step::End, Step::To),
  }
}

/// The step of a Next press: repeat one is only for the natural end, a press moves on.
pub fn step_next_pressed(order: &[Entry], cur: usize, repeat: Repeat) -> Step {
  step_forward(
    order,
    cur,
    if repeat == Repeat::One {
      Repeat::Off
    } else {
      repeat
    },
  )
}

/// The entry a Previous press goes back to (past the restart window of a song): the previous
/// entry, wrapping with repeat all. `None` at the front with no wrap.
pub fn step_back_pressed(order: &[Entry], cur: usize, repeat: Repeat) -> Option<usize> {
  prev_before(order, cur, repeat == Repeat::All)
}

/// Whether the song with `remaining_ms` left asks for its boundary action now: it plays, and the
/// end is closer than `threshold_ms`. An unknown remaining time never fires.
pub fn boundary_due(remaining_ms: Option<u64>, threshold_ms: u64, playing: bool) -> bool {
  playing && remaining_ms.is_some_and(|remaining| remaining <= threshold_ms)
}

/// The first local entry the player stepped over between a song at `was` and one at `now` (in the
/// playlist's order, wrapping at the end): what a track change that skipped a due local song left
/// out. `None` when nothing local lies between them.
pub fn skipped_local(order: &[Entry], was: usize, now: usize) -> Option<usize> {
  let len = order.len();
  if len == 0 || was >= len || now >= len {
    return None;
  }
  let mut at = (was + 1) % len;
  while at != now && at != was {
    if order[at].is_local() {
      return Some(at);
    }
    at = (at + 1) % len;
  }
  None
}

/// How many playable entries and how many local songs have not been played in this round.
pub fn unplayed(order: &[Entry], played: &HashSet<usize>) -> (usize, usize) {
  let mut all = 0;
  let mut local = 0;
  for (at, entry) in order.iter().enumerate() {
    if entry.is_playable() && !played.contains(&at) {
      all += 1;
      if entry.is_local() {
        local += 1;
      }
    }
  }
  (all, local)
}

/// The local song a shuffle inserts at a boundary, or `None` to let the player go on.
///
/// Spotify's shuffled order is not ours to know, and it holds no local song. At each boundary a
/// local song is inserted with the probability (local songs not played yet) / (all songs not
/// played yet): a fair shuffle that never replaces Spotify's order, and over a round every local
/// song plays exactly once. `roll` and `pick` are uniform in `[0, 1)`: the first decides whether
/// to insert, the second which of the unplayed local songs.
pub fn shuffle_pick(
  order: &[Entry],
  played: &HashSet<usize>,
  roll: f64,
  pick: f64,
) -> Option<usize> {
  let (all, local) = unplayed(order, played);
  if local == 0 || all == 0 {
    return None;
  }
  if roll >= local as f64 / all as f64 {
    return None;
  }
  let nth = ((pick.clamp(0.0, 0.999_999) * local as f64) as usize).min(local - 1);
  order
    .iter()
    .enumerate()
    .filter(|(at, entry)| entry.is_local() && !played.contains(at))
    .nth(nth)
    .map(|(at, _)| at)
}

/// One upcoming song of the Queue tab's continuation, in the order it will play.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
  /// The item of Spotify's upcoming list at this index.
  Spotify(usize),
  /// The local entry at this index of the order.
  Local(usize),
}

/// How many local songs a preview names. Past it the preview ends: a preview is always the front
/// of what plays, never a list with a hole in it.
pub const PREVIEW_LOCAL_MAX: usize = 100;

/// The playable entries that follow `at`, in the order they play: with repeat all the walk
/// wraps to the front and ends with `at` itself.
pub fn walk_after(order: &[Entry], at: usize, wrap: bool) -> Vec<usize> {
  let after = (at + 1..order.len()).filter(|&e| order[e].is_playable());
  if !wrap {
    return after.collect();
  }
  after
    .chain((0..=at.min(order.len().saturating_sub(1))).filter(|&e| order[e].is_playable()))
    .collect()
}

/// The local songs at the head of `walk`, up to the first Spotify one.
fn leading_locals(order: &[Entry], walk: &[usize]) -> Vec<Next> {
  walk
    .iter()
    .take_while(|&&e| order[e].is_local())
    .take(PREVIEW_LOCAL_MAX)
    .map(|&e| Next::Local(e))
    .collect()
}

/// What plays after the song at `at` with no shuffle: the order's walk, where each item of
/// Spotify's upcoming `list` (uris, the tail after the own queue) sits, with the local songs the
/// order holds between them.
///
/// Spotify's list is the only source of the Spotify rows (title, cover), so the walk is driven by
/// it: each item is looked up forward in the order, and the local songs passed on the way come
/// before it. The list is never reordered or extended, so what the preview shows is a front of
/// what plays:
/// - `on_file` (a local song plays): the list may still start at an older place, so its first
///   items that the order does not hold after `at` are stale and dropped, up to the first one
///   that matches.
/// - Nothing matches, or an item stops matching after one did (a foreign or a sorted context,
///   Spotify's own pick): the items from there on stay as they are with no local song among
///   them; with no match at all, only the local songs that follow `at` directly are added.
/// - After the last item, the local songs up to the next Spotify entry (the list is shorter
///   than the playlist, or the playlist ends with local songs).
pub fn upcoming_in_order(
  order: &[Entry],
  at: usize,
  on_file: bool,
  repeat: Repeat,
  list: &[String],
) -> Vec<Next> {
  let walk = walk_after(order, at, repeat == Repeat::All);
  let holds = |uri: &str| {
    walk
      .iter()
      .any(|&e| order[e].kind == Kind::Spotify && order[e].uri == uri)
  };
  let unchanged = |from: usize| (from..list.len()).map(Next::Spotify);
  let mut j = 0;
  if on_file {
    match (0..list.len()).find(|&k| holds(&list[k])) {
      Some(first) => j = first,
      None => {
        let mut out = leading_locals(order, &walk);
        out.extend(unchanged(0));
        return out;
      }
    }
  }
  let mut out = Vec::new();
  let mut locals = 0;
  let mut w = 0;
  while j < list.len() {
    let found = walk[w..]
      .iter()
      .position(|&e| order[e].kind == Kind::Spotify && order[e].uri == list[j]);
    let Some(found) = found else {
      if out.is_empty() {
        out = leading_locals(order, &walk);
      }
      out.extend(unchanged(j));
      return out;
    };
    for &e in &walk[w..w + found] {
      if order[e].is_local() {
        if locals == PREVIEW_LOCAL_MAX {
          return out;
        }
        out.push(Next::Local(e));
        locals += 1;
      }
    }
    out.push(Next::Spotify(j));
    w += found + 1;
    j += 1;
  }
  let room = PREVIEW_LOCAL_MAX.saturating_sub(locals);
  out.extend(
    walk[w..]
      .iter()
      .take_while(|&&e| order[e].is_local())
      .take(room)
      .map(|&e| Next::Local(e)),
  );
  out
}

/// What plays after the song at `at` in a shuffle, with the rolls the boundaries will use.
///
/// The Spotify player's shuffled order is the list; what a shuffle adds is the local songs
/// `shuffle_pick` inserts at a boundary, and the boundary draws its `roll` and `pick` from a
/// queue that is drawn ahead (`rolls`, one pair per boundary, in order). This runs the same
/// `shuffle_pick` over the list with the same rolls and a played set that gains each song as the
/// playback would add it, so the preview is what the boundaries then do, by construction.
///
/// `roll_first`: the boundary of the song at `at` is still to come, so its roll is the first
/// one (it is spent when that boundary already acted). The preview ends where the rolls end.
/// After the last list item one more boundary's insert is shown: the song after it is unknown,
/// but the local song before it is not.
pub fn upcoming_shuffled(
  order: &[Entry],
  at: usize,
  played: &HashSet<usize>,
  roll_first: bool,
  list: &[String],
  rolls: &[(f64, f64)],
) -> Vec<Next> {
  let mut played = played.clone();
  let mut place = at;
  let mut out = Vec::new();
  let mut locals = 0;
  let mut spent = 0;
  // The boundary before list item `k` (a boundary after the last item when `k == list.len()`).
  let mut boundary = |played: &mut HashSet<usize>, place: &mut usize| -> Option<Option<usize>> {
    if unplayed(order, played).0 == 0 {
      played.clear();
    }
    let &(roll, pick) = rolls.get(spent)?;
    spent += 1;
    let entry = shuffle_pick(order, played, roll, pick);
    if let Some(entry) = entry {
      played.insert(entry);
      *place = entry;
    }
    Some(entry)
  };
  for (k, uri) in list.iter().enumerate() {
    if k > 0 || roll_first {
      match boundary(&mut played, &mut place) {
        None => return out,
        Some(Some(entry)) => {
          if locals == PREVIEW_LOCAL_MAX {
            return out;
          }
          out.push(Next::Local(entry));
          locals += 1;
        }
        Some(None) => {}
      }
    }
    match find_from(order, uri, place + 1) {
      Some(found) => {
        played.insert(found);
        place = found;
        out.push(Next::Spotify(k));
      }
      None => {
        // The player left the playlist: the session ends there, and what follows is Spotify's.
        out.extend((k..list.len()).map(Next::Spotify));
        return out;
      }
    }
  }
  // The last song's boundary (or the present one's, with no list): only when it is still ahead.
  if (!list.is_empty() || roll_first) && locals < PREVIEW_LOCAL_MAX {
    if let Some(Some(entry)) = boundary(&mut played, &mut place) {
      out.push(Next::Local(entry));
    }
  }
  out
}

/// One song of the line of what played: a Spotify song by its uri, a local one by its entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Played {
  Spotify(String),
  Local(usize),
}

/// How many songs the line keeps.
pub const HISTORY_MAX: usize = 64;

/// How the Spotify player itself gets from one song of the line to another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
  Next,
  Previous,
}

/// What played, oldest first, with a cursor on the song that plays now: the line Back and Next
/// walk in a shuffle (where the playlist's order says nothing). The part after the cursor is what
/// Back left behind: Next goes through exactly those songs again, and only at the newest end
/// does it pick something new.
///
/// Besides the songs it knows two things about the Spotify player, which keeps its own shuffled
/// order we never see: `player`, the song of the line it holds (it holds the last Spotify song
/// while one of our files plays), and `run`, the stretch of the line whose Spotify songs followed
/// each other in the player's own order (local songs left out), so a step inside it is the
/// player's own skip. A start of the playlist at a song begins a new order, hence a new run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Line {
  items: Vec<Played>,
  at: usize,
  player: Option<usize>,
  run: Option<(usize, usize)>,
}

impl Line {
  /// A line of one song, which the player holds if it is a Spotify song.
  pub fn starting_with(item: Played) -> Self {
    let mut line = Self::default();
    line.arrive(item);
    line
  }

  /// The song that plays now.
  pub fn current(&self) -> Option<&Played> {
    self.items.get(self.at)
  }

  /// The cursor's place in the line.
  pub fn position(&self) -> usize {
    self.at
  }

  pub fn len(&self) -> usize {
    self.items.len()
  }

  /// What lies ahead of the cursor, in the order Next goes through it.
  pub fn ahead(&self) -> &[Played] {
    self.items.get(self.at + 1..).unwrap_or(&[])
  }

  /// Whether the line holds this song anywhere.
  pub fn contains(&self, item: &Played) -> bool {
    self.items.contains(item)
  }

  /// Moves the cursor one song back; `None` at the oldest end.
  pub fn step_back(&mut self) -> Option<Played> {
    let at = self.at.checked_sub(1)?;
    self.at = at;
    self.items.get(at).cloned()
  }

  /// Moves the cursor one song forward; `None` at the newest end.
  pub fn step_forward(&mut self) -> Option<Played> {
    let item = self.items.get(self.at + 1)?.clone();
    self.at += 1;
    Some(item)
  }

  /// Forgets what lies ahead of the cursor: whatever plays next is new.
  pub fn cut_ahead(&mut self) {
    if self.items.is_empty() {
      return;
    }
    self.items.truncate(self.at + 1);
    if self.player.is_some_and(|p| p > self.at) {
      self.player = None;
    }
    self.run = self
      .run
      .and_then(|(a, b)| (a <= self.at).then(|| (a, b.min(self.at))));
  }

  /// A song plays that the line did not lead to by a step: it becomes the newest, and what lay
  /// ahead is forgotten. A song that is already where the cursor is changes nothing (our own step
  /// reaching its goal).
  pub fn arrive(&mut self, item: Played) {
    if self.current() == Some(&item) {
      return;
    }
    self.cut_ahead();
    let spotify = matches!(item, Played::Spotify(_));
    let before = self.player;
    self.items.push(item);
    self.at = self.items.len() - 1;
    if spotify {
      // The player's own move extends the run it was in; a song it came to otherwise begins one.
      self.run = match (self.run, before) {
        (Some((a, b)), Some(p)) if b == p => Some((a, self.at)),
        _ => Some((self.at, self.at)),
      };
      self.player = Some(self.at);
    }
    if self.items.len() > HISTORY_MAX {
      self.items.remove(0);
      self.at = self.at.saturating_sub(1);
      self.player = self.player.and_then(|p| p.checked_sub(1));
      self.run = self
        .run
        .and_then(|(a, b)| b.checked_sub(1).map(|b| (a.saturating_sub(1), b)));
    }
  }

  /// The player plays `item` and that is where the line goes on: the cursor moves to the nearest
  /// copy in the line, or, when it is not in it, the song is the newest. What lay ahead is
  /// forgotten either way (the player did not follow the line).
  pub fn land(&mut self, item: Played) {
    let nearest = self
      .items
      .iter()
      .enumerate()
      .filter(|(_, played)| **played == item)
      .min_by_key(|(at, _)| at.abs_diff(self.at))
      .map(|(at, _)| at);
    match nearest {
      Some(at) => {
        self.at = at;
        self.cut_ahead();
        if matches!(item, Played::Spotify(_)) {
          self.player = Some(at);
        }
      }
      None => self.arrive(item),
    }
  }

  /// The playlist was started at the song under the cursor: the player's order begins here.
  pub fn context_started(&mut self) {
    if matches!(self.current(), Some(Played::Spotify(_))) {
      self.run = Some((self.at, self.at));
      self.player = Some(self.at);
    }
  }

  /// The player was told to skip to the song under the cursor.
  pub fn player_moved_here(&mut self) {
    if matches!(self.current(), Some(Played::Spotify(_))) {
      self.player = Some(self.at);
    }
  }

  /// Whether the player's own skip gets from the song it holds to the one under the cursor: both
  /// are in one run, with no other Spotify song of the line between them.
  pub fn skip_to_here(&self) -> Option<Skip> {
    let (from, to) = (self.player?, self.at);
    let (a, b) = self.run?;
    if from == to || from < a || to < a || from > b || to > b {
      return None;
    }
    let spotify = |at: usize| matches!(self.items.get(at), Some(Played::Spotify(_)));
    if !spotify(from) || !spotify(to) {
      return None;
    }
    let (low, high) = (from.min(to), from.max(to));
    if (low + 1..high).any(spotify) {
      return None;
    }
    Some(if to > from {
      Skip::Next
    } else {
      Skip::Previous
    })
  }

  /// The song the player holds, if the line knows.
  pub fn player_song(&self) -> Option<&Played> {
    self.player.and_then(|p| self.items.get(p))
  }

  /// Applies an edit of the playlist: `keep` maps each song to what it is now, `None` when it is
  /// gone. The cursor, the player's place and the run stay on the songs they were on (a removed
  /// cursor song leaves the cursor on the song before it).
  pub fn remap(&mut self, keep: impl Fn(&Played) -> Option<Played>) {
    let mut kept = Vec::with_capacity(self.items.len());
    let mut map = Vec::with_capacity(self.items.len());
    for item in &self.items {
      match keep(item) {
        Some(new) => {
          kept.push(new);
          map.push(Some(kept.len() - 1));
        }
        None => map.push(None),
      }
    }
    let upto = |at: usize| map.iter().take(at + 1).flatten().count();
    self.at = upto(self.at).saturating_sub(1);
    self.player = self.player.and_then(|p| map.get(p).copied().flatten());
    self.run = self.run.and_then(|(a, b)| {
      let low = map.iter().skip(a).flatten().next().copied()?;
      let high = map.iter().take(b + 1).flatten().last().copied()?;
      (low <= high).then_some((low, high))
    });
    self.items = kept;
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn sp(name: &str) -> Entry {
    Entry::spotify(format!("spotify:track:{name}"))
  }

  fn lo(name: &str) -> Entry {
    Entry::local(
      format!("spotify:local:{name}"),
      format!("file:///music/{name}.mp3"),
    )
  }

  fn missing(name: &str) -> Entry {
    Entry::skipped(format!("spotify:local:{name}"))
  }

  /// Two Spotify songs, two local ones in a row, then Spotify songs.
  fn two_in_a_row() -> Vec<Entry> {
    vec![sp("a"), sp("b"), lo("c"), lo("d"), sp("e"), sp("f")]
  }

  #[test]
  fn the_next_entry_follows_the_playlist_across_both_kinds() {
    let order = two_in_a_row();
    assert_eq!(next_after(&order, 1, false), Some(2));
    assert_eq!(next_after(&order, 2, false), Some(3));
    assert_eq!(next_after(&order, 3, false), Some(4));
    assert_eq!(next_after(&order, 5, false), None);
  }

  #[test]
  fn a_local_song_first_or_last_is_found_like_any_other() {
    let order = vec![lo("a"), sp("b"), lo("c")];
    assert_eq!(first_playable(&order), Some(0));
    assert_eq!(next_after(&order, 1, false), Some(2));
    assert_eq!(next_after(&order, 2, false), None);
    assert_eq!(next_after(&order, 2, true), Some(0));
  }

  #[test]
  fn a_playlist_of_only_local_songs_walks_and_wraps() {
    let order = vec![lo("a"), lo("b")];
    assert_eq!(next_after(&order, 0, false), Some(1));
    assert_eq!(prev_before(&order, 1, false), Some(0));
    assert_eq!(prev_before(&order, 0, true), Some(1));
    assert_eq!(step_forward(&order, 1, Repeat::All), Step::To(0));
  }

  #[test]
  fn a_local_entry_without_a_file_is_stepped_over_both_ways() {
    let order = vec![sp("a"), missing("x"), sp("b")];
    assert_eq!(next_after(&order, 0, false), Some(2));
    assert_eq!(prev_before(&order, 2, false), Some(0));
    let all_missing = vec![missing("x"), missing("y")];
    assert_eq!(first_playable(&all_missing), None);
    assert_eq!(next_after(&all_missing, 0, true), None);
  }

  #[test]
  fn a_playlist_of_one_song_wraps_to_itself() {
    let order = vec![lo("a")];
    assert_eq!(next_after(&order, 0, true), Some(0));
    assert_eq!(next_after(&order, 0, false), None);
  }

  #[test]
  fn repeat_all_wraps_and_off_ends() {
    let order = two_in_a_row();
    assert_eq!(step_forward(&order, 5, Repeat::Off), Step::End);
    assert_eq!(step_forward(&order, 5, Repeat::All), Step::To(0));
    let ends_local = vec![sp("a"), lo("b")];
    assert_eq!(step_forward(&ends_local, 1, Repeat::All), Step::To(0));
    assert_eq!(step_forward(&ends_local, 1, Repeat::Off), Step::End);
  }

  #[test]
  fn repeat_one_repeats_the_song_at_a_natural_end_but_a_press_moves_on() {
    let order = two_in_a_row();
    assert_eq!(step_forward(&order, 2, Repeat::One), Step::Same);
    assert_eq!(step_next_pressed(&order, 2, Repeat::One), Step::To(3));
    assert_eq!(step_next_pressed(&order, 5, Repeat::One), Step::End);
  }

  #[test]
  fn previous_goes_back_across_kinds_and_wraps_only_with_repeat_all() {
    let order = two_in_a_row();
    assert_eq!(step_back_pressed(&order, 4, Repeat::Off), Some(3));
    assert_eq!(step_back_pressed(&order, 3, Repeat::Off), Some(2));
    assert_eq!(step_back_pressed(&order, 2, Repeat::Off), Some(1));
    assert_eq!(step_back_pressed(&order, 0, Repeat::Off), None);
    assert_eq!(step_back_pressed(&order, 0, Repeat::All), Some(5));
  }

  #[test]
  fn an_entry_is_found_again_after_an_edit_nearest_to_its_old_place() {
    let old = vec![sp("a"), sp("b"), lo("c"), sp("b"), sp("d")];
    // A row above was removed: everything moves up one.
    let new = vec![sp("b"), lo("c"), sp("b"), sp("d")];
    assert_eq!(relocate(&old, &new, 2), Some(1));
    assert_eq!(relocate(&old, &new, 4), Some(3));
    // A song twice: the copy nearest to where it was.
    assert_eq!(relocate(&old, &new, 3), Some(2));
    assert_eq!(relocate(&old, &new, 0), None);
  }

  #[test]
  fn a_removed_entry_continues_with_what_followed_it() {
    let old = vec![sp("a"), lo("c"), sp("d"), sp("e")];
    let new = vec![sp("a"), sp("d"), sp("e")];
    assert_eq!(relocate(&old, &new, 1), None);
    assert_eq!(relocate_after(&old, &new, 1), Some(1));
    assert_eq!(relocate_after(&old, &new, 3), None);
  }

  #[test]
  fn the_playing_song_is_found_forward_from_the_last_known_index() {
    let order = vec![sp("a"), lo("b"), sp("a"), sp("c")];
    assert_eq!(find_from(&order, "spotify:track:a", 0), Some(0));
    assert_eq!(find_from(&order, "spotify:track:a", 1), Some(2));
    // Past the last copy it wraps to the first.
    assert_eq!(find_from(&order, "spotify:track:a", 3), Some(0));
    assert_eq!(find_from(&order, "file:///music/b.mp3", 0), Some(1));
    assert_eq!(find_from(&order, "spotify:track:zzz", 0), None);
  }

  #[test]
  fn a_file_that_matches_no_entry_is_not_found() {
    let order = vec![sp("a"), missing("x")];
    assert_eq!(find_from(&order, "file:///music/x.mp3", 0), None);
  }

  #[test]
  fn the_boundary_asks_only_near_the_end_while_playing() {
    assert!(boundary_due(Some(250), 400, true));
    assert!(boundary_due(Some(400), 400, true));
    assert!(!boundary_due(Some(401), 400, true));
    assert!(!boundary_due(Some(100), 400, false));
    assert!(!boundary_due(None, 400, true));
  }

  #[test]
  fn a_change_that_stepped_over_local_songs_names_the_first_one() {
    let order = two_in_a_row();
    // Song b ended and Spotify went to e: c and d were skipped.
    assert_eq!(skipped_local(&order, 1, 4), Some(2));
    // A plain step has nothing between.
    assert_eq!(skipped_local(&order, 0, 1), None);
    assert_eq!(skipped_local(&order, 4, 5), None);
  }

  #[test]
  fn a_change_across_the_wrap_finds_a_local_song_at_the_front() {
    let order = vec![lo("a"), sp("b"), sp("c")];
    assert_eq!(skipped_local(&order, 2, 1), Some(0));
    assert_eq!(skipped_local(&order, 2, 0), None);
  }

  #[test]
  fn a_missing_file_is_not_a_skipped_local_song() {
    let order = vec![sp("a"), missing("x"), sp("b")];
    assert_eq!(skipped_local(&order, 0, 2), None);
  }

  #[test]
  fn shuffle_inserts_with_the_share_of_local_songs_left() {
    let order = vec![sp("a"), sp("b"), sp("c"), lo("d")];
    let played = HashSet::new();
    // 1 local of 4 unplayed: a roll under a quarter inserts, above does not.
    assert_eq!(shuffle_pick(&order, &played, 0.24, 0.0), Some(3));
    assert_eq!(shuffle_pick(&order, &played, 0.26, 0.0), None);
  }

  #[test]
  fn shuffle_picks_among_the_unplayed_local_songs_only() {
    let order = vec![lo("a"), lo("b"), lo("c"), sp("d")];
    let mut played = HashSet::new();
    played.insert(1);
    // Unplayed local: 0 and 2.
    assert_eq!(shuffle_pick(&order, &played, 0.0, 0.0), Some(0));
    assert_eq!(shuffle_pick(&order, &played, 0.0, 0.99), Some(2));
  }

  #[test]
  fn shuffle_plays_each_local_song_exactly_once_per_round() {
    let order = vec![
      sp("a"),
      lo("b"),
      sp("c"),
      lo("d"),
      sp("e"),
      sp("f"),
      lo("g"),
    ];
    // A scripted source that always says "insert" and walks the picks.
    let mut played = HashSet::new();
    let mut inserted = Vec::new();
    for step in 0..3 {
      let pick = shuffle_pick(&order, &played, 0.0, step as f64 * 0.4).expect("one is left");
      assert!(!inserted.contains(&pick));
      inserted.push(pick);
      played.insert(pick);
    }
    inserted.sort_unstable();
    assert_eq!(inserted, [1, 3, 6]);
    // All local songs played: nothing is inserted until the round restarts.
    assert_eq!(shuffle_pick(&order, &played, 0.0, 0.0), None);
  }

  #[test]
  fn a_round_over_a_whole_playlist_inserts_every_local_song_once() {
    // Walk a round the way the app does: Spotify songs play in some order, a boundary comes
    // after each, and the dice come up with every value over many seeds.
    let order = vec![sp("a"), sp("b"), lo("c"), sp("d"), lo("e"), sp("f")];
    for seed in 0..50u32 {
      let mut dice = (seed as f64 * 0.137 + 0.01) % 1.0;
      let mut roll = || {
        dice = (dice * 7.31 + 0.211) % 1.0;
        dice
      };
      let mut played = HashSet::new();
      let mut inserted = Vec::new();
      let mut spotify_left: Vec<usize> = vec![0, 1, 3, 5];
      while let Some(next) = spotify_left.pop() {
        played.insert(next);
        if let Some(local) = shuffle_pick(&order, &played, roll(), roll()) {
          played.insert(local);
          inserted.push(local);
        }
      }
      // By the end of the round, the unplayed local songs are exactly those never inserted, so
      // no song was inserted twice and none was lost to the count.
      let mut unique = inserted.clone();
      unique.sort_unstable();
      unique.dedup();
      assert_eq!(unique.len(), inserted.len());
      let (all, local) = unplayed(&order, &played);
      assert_eq!(local, 2 - inserted.len());
      assert_eq!(all, local);
    }
  }

  #[test]
  fn shuffle_with_no_local_song_left_inserts_nothing() {
    let order = vec![sp("a"), sp("b")];
    assert_eq!(shuffle_pick(&order, &HashSet::new(), 0.0, 0.0), None);
    let all_played: HashSet<usize> = [0, 1].into();
    assert_eq!(shuffle_pick(&order, &all_played, 0.0, 0.0), None);
  }

  fn spo(name: &str) -> Played {
    Played::Spotify(name.into())
  }

  fn line_of(items: &[Played]) -> Line {
    let mut line = Line::default();
    for item in items {
      line.arrive(item.clone());
    }
    line
  }

  #[test]
  fn the_history_steps_back_to_the_song_before() {
    let mut history = Line::default();
    history.arrive(spo("a"));
    history.arrive(Played::Local(3));
    history.arrive(Played::Local(3));
    history.arrive(spo("b"));
    assert_eq!(history.len(), 3);
    assert_eq!(history.step_back(), Some(Played::Local(3)));
    assert_eq!(history.step_back(), Some(spo("a")));
    assert_eq!(history.step_back(), None);
  }

  #[test]
  fn the_history_stays_bounded() {
    let mut history = Line::default();
    for at in 0..(HISTORY_MAX + 10) {
      history.arrive(Played::Local(at));
    }
    assert_eq!(history.len(), HISTORY_MAX);
    assert_eq!(history.current(), Some(&Played::Local(HISTORY_MAX + 9)));
    assert_eq!(history.position(), HISTORY_MAX - 1);
  }

  #[test]
  fn stepping_back_keeps_what_lay_ahead_and_forward_goes_through_the_same_songs() {
    let mut line = line_of(&[spo("a"), Played::Local(1), spo("b"), Played::Local(3)]);
    assert_eq!(line.step_back(), Some(spo("b")));
    assert_eq!(line.step_back(), Some(Played::Local(1)));
    assert_eq!(line.ahead(), &[spo("b"), Played::Local(3)]);
    assert_eq!(line.step_forward(), Some(spo("b")));
    assert_eq!(line.step_forward(), Some(Played::Local(3)));
    assert_eq!(line.step_forward(), None);
    assert_eq!(line.position(), 3);
  }

  #[test]
  fn a_song_that_arrives_by_itself_cuts_what_lay_ahead() {
    let mut line = line_of(&[spo("a"), Played::Local(1), spo("b")]);
    line.step_back();
    line.step_back();
    line.arrive(spo("z"));
    assert_eq!(line.ahead(), &[] as &[Played]);
    assert_eq!(line.current(), Some(&spo("z")));
    assert_eq!(line.len(), 2);
  }

  #[test]
  fn arriving_at_the_song_the_cursor_is_on_changes_nothing() {
    let mut line = line_of(&[spo("a"), Played::Local(1), spo("b")]);
    line.step_back();
    let before = line.clone();
    line.arrive(Played::Local(1));
    assert_eq!(line, before);
  }

  #[test]
  fn landing_on_a_song_of_the_line_moves_the_cursor_there_and_cuts_ahead() {
    let mut line = line_of(&[spo("a"), spo("b"), spo("c"), spo("d")]);
    line.step_back();
    line.step_back();
    line.step_back();
    line.step_forward();
    line.land(spo("d"));
    assert_eq!(line.current(), Some(&spo("d")));
    assert_eq!(line.ahead(), &[] as &[Played]);
    let mut line = line_of(&[spo("a"), spo("b"), spo("c")]);
    line.step_back();
    line.land(spo("x"));
    assert_eq!(line.current(), Some(&spo("x")));
    assert_eq!(line.len(), 3);
  }

  #[test]
  fn the_players_own_neighbour_is_a_skip_and_a_song_after_a_fresh_start_is_not() {
    // a, a local song, b, c followed each other in the player's order.
    let mut line = line_of(&[spo("a"), Played::Local(1), spo("b"), spo("c")]);
    // The player holds c: b is its previous song, a (past b) is not.
    line.step_back();
    assert_eq!(line.skip_to_here(), Some(Skip::Previous));
    line.step_back();
    line.step_back();
    assert_eq!(line.skip_to_here(), None);
    // The playlist started again at c: the old order is gone.
    let mut line = line_of(&[spo("a"), spo("b")]);
    line.arrive(spo("c"));
    line.context_started();
    line.step_back();
    assert_eq!(line.skip_to_here(), None);
  }

  #[test]
  fn a_local_song_between_two_spotify_songs_does_not_break_the_players_neighbourhood() {
    let mut line = line_of(&[spo("a"), Played::Local(1), spo("b")]);
    // The player holds b; stepping back to a is its previous skip across the local song.
    line.step_back();
    line.step_back();
    line.player_moved_here();
    assert_eq!(line.skip_to_here(), None);
    let mut line = line_of(&[spo("a"), Played::Local(1), spo("b")]);
    line.step_back();
    line.step_back();
    assert_eq!(line.skip_to_here(), Some(Skip::Previous));
  }

  #[test]
  fn an_edit_that_removes_songs_keeps_the_cursor_on_its_song() {
    let mut line = line_of(&[spo("a"), Played::Local(5), spo("b"), Played::Local(7)]);
    line.step_back();
    line.step_back();
    // A row above is gone: entry 5 is now 4, and song "a" was removed.
    line.remap(|played| match played {
      Played::Spotify(name) if name == "a" => None,
      Played::Local(at) => Some(Played::Local(at - 1)),
      other => Some(other.clone()),
    });
    assert_eq!(line.current(), Some(&Played::Local(4)));
    assert_eq!(line.ahead(), &[spo("b"), Played::Local(6)]);
    // The song under the cursor itself is removed: the cursor sits on the one before.
    let mut line = line_of(&[spo("a"), spo("b"), spo("c")]);
    line.step_back();
    line.remap(|played| (*played != spo("b")).then(|| played.clone()));
    assert_eq!(line.current(), Some(&spo("a")));
    assert_eq!(line.ahead(), &[spo("c")]);
  }

  // The preview of what follows the song at a place.

  fn uris(names: &[&str]) -> Vec<String> {
    names
      .iter()
      .map(|name| format!("spotify:track:{name}"))
      .collect()
  }

  /// r1 r2 (Spotify), r3 r4 (local), r5 r6 (Spotify).
  fn r_order() -> Vec<Entry> {
    vec![sp("r1"), sp("r2"), lo("r3"), lo("r4"), sp("r5"), sp("r6")]
  }

  use Next::{Local as L, Spotify as S};

  #[test]
  fn playing_the_song_before_two_local_songs_lists_them_between_the_spotify_songs() {
    let list = uris(&["r5", "r6"]);
    let next = upcoming_in_order(&r_order(), 1, false, Repeat::Off, &list);
    assert_eq!(next, [L(2), L(3), S(0), S(1)]);
  }

  #[test]
  fn playing_a_local_song_lists_what_follows_it_and_not_what_passed() {
    let list = uris(&["r5", "r6"]);
    assert_eq!(
      upcoming_in_order(&r_order(), 2, true, Repeat::Off, &list),
      [L(3), S(0), S(1)]
    );
    assert_eq!(
      upcoming_in_order(&r_order(), 3, true, Repeat::Off, &list),
      [S(0), S(1)]
    );
  }

  #[test]
  fn a_stale_list_head_is_dropped_while_a_local_song_plays() {
    // Spotify still lists the songs of before the file started.
    let list = uris(&["r2", "r5", "r6"]);
    assert_eq!(
      upcoming_in_order(&r_order(), 3, true, Repeat::Off, &list),
      [S(1), S(2)]
    );
  }

  #[test]
  fn a_list_that_matches_nothing_after_a_file_keeps_its_rows_and_adds_only_the_certain_songs() {
    let list = uris(&["x", "y"]);
    // r3 plays: r4 follows directly, whatever Spotify lists.
    assert_eq!(
      upcoming_in_order(&r_order(), 2, true, Repeat::Off, &list),
      [L(3), S(0), S(1)]
    );
  }

  #[test]
  fn a_list_that_does_not_match_the_order_gets_no_local_song_among_its_rows() {
    // r5 matches, then Spotify goes somewhere the playlist does not (a pick of its own).
    let list = uris(&["r5", "zz", "r6"]);
    let order = vec![sp("r1"), sp("r5"), lo("l"), sp("r6")];
    assert_eq!(
      upcoming_in_order(&order, 0, false, Repeat::Off, &list),
      [S(0), S(1), S(2)]
    );
  }

  #[test]
  fn an_empty_list_still_shows_the_local_songs_that_follow_directly() {
    assert_eq!(
      upcoming_in_order(&r_order(), 1, false, Repeat::Off, &[]),
      [L(2), L(3)]
    );
  }

  #[test]
  fn local_songs_after_the_last_listed_song_are_shown_up_to_the_next_spotify_entry() {
    let order = vec![sp("a"), sp("b"), lo("x"), lo("y"), sp("c"), lo("z")];
    let list = uris(&["b"]);
    assert_eq!(
      upcoming_in_order(&order, 0, false, Repeat::Off, &list),
      [S(0), L(2), L(3)]
    );
    // The playlist ends with a local song.
    let list = uris(&["c"]);
    assert_eq!(
      upcoming_in_order(&order, 3, true, Repeat::Off, &list),
      [S(0), L(5)]
    );
  }

  #[test]
  fn repeat_all_wraps_to_the_front_of_the_playlist() {
    let order = vec![lo("x"), sp("a"), sp("b")];
    let list = uris(&["a"]);
    // b plays last, then the playlist starts again with x, then a.
    assert_eq!(
      upcoming_in_order(&order, 2, false, Repeat::All, &list),
      [L(0), S(0)]
    );
    // Without repeat the wrapped part is not part of what follows: the list stays as it is.
    assert_eq!(
      upcoming_in_order(&order, 2, false, Repeat::Off, &list),
      [S(0)]
    );
  }

  #[test]
  fn a_song_twice_in_the_playlist_is_found_at_its_next_place_each_time() {
    let order = vec![sp("a"), lo("x"), sp("a"), lo("y"), sp("b")];
    let list = uris(&["a", "b"]);
    assert_eq!(
      upcoming_in_order(&order, 0, false, Repeat::Off, &list),
      [L(1), S(0), L(3), S(1)]
    );
  }

  #[test]
  fn a_local_entry_with_no_file_is_not_listed() {
    let order = vec![sp("a"), missing("m"), lo("x"), sp("b")];
    let list = uris(&["b"]);
    assert_eq!(
      upcoming_in_order(&order, 0, false, Repeat::Off, &list),
      [L(2), S(0)]
    );
  }

  #[test]
  fn a_long_local_stretch_is_cut_where_the_preview_ends_not_with_a_hole() {
    let mut order = vec![sp("a")];
    order.extend((0..PREVIEW_LOCAL_MAX + 20).map(|n| lo(&format!("l{n}"))));
    order.push(sp("b"));
    let next = upcoming_in_order(&order, 0, false, Repeat::Off, &uris(&["b"]));
    assert_eq!(next.len(), PREVIEW_LOCAL_MAX);
    assert!(next.iter().all(|item| matches!(item, L(_))));
    let empty = upcoming_in_order(&order, 0, false, Repeat::Off, &[]);
    assert_eq!(empty.len(), PREVIEW_LOCAL_MAX);
  }

  fn sh_order() -> Vec<Entry> {
    vec![sp("a"), sp("b"), sp("c"), lo("x"), lo("y")]
  }

  #[test]
  fn a_shuffle_inserts_where_the_rolls_say_and_with_the_same_odds_as_a_boundary() {
    let order = sh_order();
    let played: HashSet<usize> = [0].into();
    let list = uris(&["b", "c"]);
    // Boundary 1 rolls high (nothing), 2 rolls low and picks the first local song.
    let rolls = [(0.99, 0.0), (0.0, 0.0), (0.99, 0.0)];
    let next = upcoming_shuffled(&order, 0, &played, true, &list, &rolls);
    // After c the one local song left is certain to come (one of one unplayed songs).
    assert_eq!(next, [S(0), L(3), S(1), L(4)]);
  }

  #[test]
  fn a_shuffle_whose_boundary_already_acted_starts_with_the_listed_song() {
    let order = sh_order();
    let played: HashSet<usize> = [0].into();
    let list = uris(&["b"]);
    // roll_first false: the first roll belongs to the boundary after b.
    let rolls = [(0.0, 0.0), (0.99, 0.0)];
    let next = upcoming_shuffled(&order, 0, &played, false, &list, &rolls);
    assert_eq!(next, [S(0), L(3)]);
  }

  #[test]
  fn a_shuffle_preview_ends_where_the_rolls_end() {
    let order = sh_order();
    let played: HashSet<usize> = [0].into();
    let list = uris(&["b", "c"]);
    let next = upcoming_shuffled(&order, 0, &played, true, &list, &[(0.99, 0.0)]);
    assert_eq!(next, [S(0)]);
  }

  #[test]
  fn a_shuffle_never_lists_a_local_song_twice_in_a_round() {
    let order = sh_order();
    let played: HashSet<usize> = [0].into();
    let list = uris(&["b", "c"]);
    // Every boundary rolls "insert" and picks the first unplayed local song.
    let rolls = [(0.0, 0.0); 8];
    let next = upcoming_shuffled(&order, 0, &played, true, &list, &rolls);
    // Then the round is over, and the boundary after c starts a new one.
    assert_eq!(next, [L(3), S(0), L(4), S(1), L(3)]);
  }

  #[test]
  fn a_shuffle_preview_equals_what_the_boundaries_do_with_the_same_rolls() {
    // Run the boundary rule by hand over many seeded rolls and compare.
    let order = vec![
      sp("a"),
      sp("b"),
      sp("c"),
      sp("d"),
      sp("e"),
      lo("x"),
      lo("y"),
      lo("z"),
    ];
    let list = uris(&["b", "c", "d", "e"]);
    let mut state = 12345u64;
    let mut roll = move || {
      state ^= state >> 12;
      state ^= state << 25;
      state ^= state >> 27;
      (state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    };
    for _ in 0..200 {
      let rolls: Vec<(f64, f64)> = (0..16).map(|_| (roll(), roll())).collect();
      let played: HashSet<usize> = [0].into();
      let shown = upcoming_shuffled(&order, 0, &played, true, &list, &rolls);
      // Playback: one boundary per song, then the player's next song.
      let mut played = played;
      let mut place = 0;
      let mut real = Vec::new();
      let mut spent = 0;
      for (k, uri) in list.iter().enumerate() {
        if unplayed(&order, &played).0 == 0 {
          played.clear();
        }
        let (r, p) = rolls[spent];
        spent += 1;
        if let Some(entry) = shuffle_pick(&order, &played, r, p) {
          played.insert(entry);
          place = entry;
          real.push(L(entry));
        }
        let found = find_from(&order, uri, place + 1).unwrap();
        played.insert(found);
        place = found;
        real.push(S(k));
      }
      if unplayed(&order, &played).0 == 0 {
        played.clear();
      }
      let (r, p) = rolls[spent];
      if let Some(entry) = shuffle_pick(&order, &played, r, p) {
        real.push(L(entry));
      }
      assert_eq!(shown, real);
    }
  }
}
