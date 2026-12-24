//! The scenarios, each written once and run on both backends. A step is what the user does and
//! what must show and sound afterwards; whatever it does not name stays as it was.
//!
//! Songs are places, not names: `Row(n)` is the n-th row from the point of the playlist under
//! test where the rows match `LAYOUT` (the simulated playlist is exactly that layout).

/// What the rows of the playlist under test must be from the chosen place on: a Spotify song or
/// a Local file.
pub const LAYOUT: &str = "SLSLLSS";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Song {
  Row(usize),
  /// The first and the last row of the whole playlist.
  First,
  Last,
  /// A Spotify song to queue (rows 5 to 8 of the Spotify-only playlist).
  Extra(usize),
  /// A row of the Spotify-only playlist, which the context switch goes to.
  Other(usize),
  /// A local file to queue that the playlist does not hold.
  Local,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Want {
  Is(Song),
  /// A song of the playlist not heard since the step began counting.
  Fresh,
  /// The song heard before this one.
  Back,
}

/// What a click or a wait does.
#[derive(Clone, Copy, Debug)]
pub enum Do {
  /// A click on row `n` of the playlist page.
  Play(usize),
  /// The same on the last row of the whole playlist.
  PlayLast,
  Next,
  Previous,
  Toggle,
  Seek(u64),
  /// The playing song runs to its end (seeks near it, then measures from the end).
  End,
  Shuffle,
  Repeat,
  Add(Song),
  PlayNext(Song),
  /// The queue's rows by their place.
  Remove(usize),
  Move(usize, usize),
  Clear,
  PlayQueued(usize),
  Switch,
  /// The pause between two quick clicks.
  Gap(u64),
}

/// How long the sound may take, by what the code has to do for it (see `limits`).
#[derive(Clone, Copy, Debug)]
pub enum Sound {
  /// Only the local player.
  Local,
  /// Only Soloist's socket.
  Socket,
  /// One Spotify Web API request.
  Web,
  /// A song's end with the next one already in hand, or a local file.
  Gapless,
  /// A song's end that needs a Web API request.
  EndWeb,
}

#[derive(Clone, Debug, Default)]
pub struct Expect {
  pub now: Option<Want>,
  pub playing: Option<bool>,
  /// The "Next in queue" rows.
  pub queue: Option<Vec<Song>>,
  /// The place in the song, in ms.
  pub position: Option<(u64, u64)>,
  pub shuffle: Option<bool>,
  /// Off, all, this song.
  pub repeat: Option<u8>,
}

#[derive(Clone, Debug)]
pub struct Step {
  pub name: &'static str,
  pub run: Vec<Do>,
  pub expect: Expect,
  pub sound: Sound,
}

#[derive(Clone)]
pub struct Scenario {
  pub name: &'static str,
  /// The simulated answer profiles; the live run has only the real one.
  #[cfg_attr(not(test), allow(dead_code))]
  pub profiles: &'static [&'static str],
  pub steps: Vec<Step>,
}

use Do::*;
use Song::{Extra, First, Last, Local, Other, Row};

fn step(name: &'static str, run: impl IntoIterator<Item = Do>, sound: Sound) -> Step {
  Step {
    name,
    run: run.into_iter().collect(),
    expect: Expect::default(),
    sound,
  }
}

impl Step {
  fn now(mut self, song: Song) -> Self {
    self.expect.now = Some(Want::Is(song));
    self
  }
  fn want(mut self, want: Want) -> Self {
    self.expect.now = Some(want);
    self
  }
  fn playing(mut self, playing: bool) -> Self {
    self.expect.playing = Some(playing);
    self
  }
  fn queue<const N: usize>(mut self, rows: [Song; N]) -> Self {
    self.expect.queue = Some(rows.to_vec());
    self
  }
  fn at(mut self, from: u64, to: u64) -> Self {
    self.expect.position = Some((from, to));
    self
  }
  fn shuffle(mut self, on: bool) -> Self {
    self.expect.shuffle = Some(on);
    self
  }
  fn repeat(mut self, mode: u8) -> Self {
    self.expect.repeat = Some(mode);
    self
  }
}

/// The first step of most scenarios.
fn start(row: usize) -> Step {
  step("click a playlist row", [Play(row)], Sound::Web)
    .now(Row(row))
    .playing(true)
}

pub fn all() -> Vec<Scenario> {
  use Sound::{EndWeb, Gapless, Socket, Web};
  let local = Sound::Local;
  vec![
    Scenario {
      name: "order",
      profiles: &["fast", "slow", "veryslow", "late", "disorder"],
      steps: vec![
        start(0),
        step("song ends: online to local", [End], Gapless).now(Row(1)),
        step("song ends: local to online", [End], EndWeb).now(Row(2)),
        step("song ends: online to local", [End], Gapless).now(Row(3)),
        step("song ends: local to local", [End], Gapless).now(Row(4)),
        step("song ends: local to online", [End], EndWeb).now(Row(5)),
        step("song ends: online to online", [End], Gapless).now(Row(6)),
      ],
    },
    Scenario {
      name: "next-previous",
      profiles: &["fast", "slow"],
      steps: vec![
        start(0),
        step("Next: online to local", [Next], local).now(Row(1)),
        step("Next: local to online", [Next], Web).now(Row(2)),
        step("Next: online to local", [Next], local).now(Row(3)),
        step("Next: local to local", [Next], local).now(Row(4)),
        step("Next: local to online", [Next], Web).now(Row(5)),
        step("Previous: online to local", [Previous], local).now(Row(4)),
        step("Previous: local to local", [Previous], local).now(Row(3)),
        step("Previous: local to online", [Previous], Web).now(Row(2)),
        step("Previous: online to local", [Previous], local).now(Row(1)),
        step("Previous: local to online", [Previous], Web).now(Row(0)),
      ],
    },
    Scenario {
      name: "previous-restart",
      profiles: &["fast", "veryslow"],
      steps: vec![
        start(1),
        step("seek a local song to 10 s", [Seek(10_000)], local).at(10_000, 13_000),
        step("Previous past 3 s restarts (local)", [Previous], local)
          .now(Row(1))
          .at(0, 2_500),
        step("seek again", [Seek(10_000)], local).at(10_000, 13_000),
        step(
          "Previous twice goes back (local)",
          [Previous, Gap(200), Previous],
          Web,
        )
        .now(Row(0)),
        step("Next, Next to an online song", [Next, Gap(600), Next], Web).now(Row(2)),
        step("seek an online song to 10 s", [Seek(10_000)], Socket).at(10_000, 13_000),
        step("Previous past 3 s restarts (online)", [Previous], Socket)
          .now(Row(2))
          .at(0, 2_500),
        step("seek again", [Seek(10_000)], Socket).at(10_000, 13_000),
        step(
          "Previous twice goes back (online)",
          [Previous, Gap(200), Previous],
          local,
        )
        .now(Row(1)),
      ],
    },
    Scenario {
      name: "pause-resume-seek",
      profiles: &["fast", "slow", "veryslow"],
      steps: vec![
        start(0),
        step("pause (online)", [Toggle], Socket).playing(false),
        step("resume (online)", [Toggle], Socket).playing(true),
        step("seek (online)", [Seek(30_000)], Socket).at(30_000, 33_000),
        step("pause again", [Toggle], Socket).playing(false),
        step("seek while paused", [Seek(60_000)], Socket).at(60_000, 60_500),
        step("resume", [Toggle], Socket).playing(true),
        step("Next to a local song", [Next], local).now(Row(1)),
        step("pause (local)", [Toggle], local).playing(false),
        step("resume (local)", [Toggle], local).playing(true),
        step("seek (local)", [Seek(12_000)], local).at(12_000, 15_000),
        step(
          "pause, seek while paused (local)",
          [Toggle, Gap(300), Seek(5_000)],
          local,
        )
        .playing(false)
        .at(5_000, 5_600),
      ],
    },
    Scenario {
      name: "shuffle",
      profiles: &["fast"],
      steps: vec![
        start(0),
        step("shuffle on", [Shuffle], Socket).shuffle(true),
        step("Next: a song not heard yet", [Next], Web).want(Want::Fresh),
        step("Next: a song not heard yet", [Next], Web).want(Want::Fresh),
        step("Next: a song not heard yet", [Next], Web).want(Want::Fresh),
        step("Next: a song not heard yet", [Next], Web).want(Want::Fresh),
        step("Previous: the song before", [Previous], Web).want(Want::Back),
        step("shuffle off", [Shuffle], Socket).shuffle(false),
      ],
    },
    Scenario {
      name: "repeat",
      profiles: &["fast"],
      steps: vec![
        step("click the last row", [PlayLast], Web)
          .now(Last)
          .playing(true),
        step("repeat all", [Repeat], Socket).repeat(1),
        step("song ends: the playlist starts over", [End], EndWeb).now(First),
        step("repeat one", [Repeat], Socket).repeat(2),
        step("song ends: the same online song", [End], Gapless)
          .now(First)
          .at(0, 2_500),
        step("Next with repeat one", [Next], local).now(Row(1)),
        step("song ends: the same local song", [End], Gapless)
          .now(Row(1))
          .at(0, 2_500),
        step("repeat off", [Repeat], local).repeat(0),
        step("song ends: the playlist goes on", [End], EndWeb).now(Row(2)),
      ],
    },
    Scenario {
      name: "queue-edit",
      profiles: &["fast", "slow", "veryslow", "refused", "late", "disorder"],
      steps: vec![
        start(0),
        step(
          "add three songs quickly",
          [Add(Extra(0)), Add(Extra(1)), Add(Extra(2))],
          Socket,
        )
        .queue([Extra(0), Extra(1), Extra(2)]),
        step("Play next", [PlayNext(Extra(3))], Socket).queue([
          Extra(3),
          Extra(0),
          Extra(1),
          Extra(2),
        ]),
        step("reorder: last row to the top", [Move(3, 0)], Socket).queue([
          Extra(2),
          Extra(3),
          Extra(0),
          Extra(1),
        ]),
        step("remove the second row", [Remove(1)], Socket).queue([Extra(2), Extra(0), Extra(1)]),
        step("add the same song again", [Add(Extra(0))], Socket).queue([
          Extra(2),
          Extra(0),
          Extra(1),
          Extra(0),
        ]),
        step("Clear", [Clear], Socket).queue([]),
      ],
    },
    Scenario {
      name: "queue-play-now",
      profiles: &["fast", "veryslow", "refused"],
      steps: vec![
        start(0),
        step(
          "add three songs",
          [Add(Extra(0)), Add(Extra(1)), Add(Extra(2))],
          Socket,
        )
        .queue([Extra(0), Extra(1), Extra(2)]),
        // As upstream does, the rows above the clicked one are skipped.
        step("Play now on the second row", [PlayQueued(1)], Web)
          .now(Extra(1))
          .queue([Extra(2)]),
        step("song ends: the queue goes on", [End], EndWeb)
          .now(Extra(2))
          .queue([]),
        step("song ends: the playlist at its place", [End], Gapless).now(Row(1)),
      ],
    },
    Scenario {
      name: "queue-across",
      profiles: &["fast", "slow", "veryslow", "refused"],
      steps: vec![
        start(0),
        step(
          "queue a local song during an online one",
          [Add(Local)],
          Socket,
        )
        .queue([Local]),
        step("song ends: the queued local song", [End], Gapless)
          .now(Local)
          .queue([]),
        step("song ends: the playlist at its place", [End], Gapless).now(Row(1)),
        step(
          "queue an online song during a local one",
          [Add(Extra(0))],
          Socket,
        )
        .queue([Extra(0)]),
        step("song ends: the queued online song", [End], EndWeb)
          .now(Extra(0))
          .queue([]),
        step("song ends: the playlist at its place", [End], Gapless).now(Row(2)),
      ],
    },
    Scenario {
      name: "next-after-add",
      profiles: &["fast", "slow", "veryslow", "refused", "late"],
      steps: vec![
        start(0),
        step("Next right after an add", [Add(Extra(0)), Next], Web)
          .now(Extra(0))
          .queue([]),
        step("Next: the playlist goes on", [Next], local).now(Row(1)),
        step("Next three times quickly", [Next, Next, Next], Web).now(Row(4)),
        step(
          "add two, Next three times quickly",
          [Add(Extra(1)), Add(Extra(2)), Next, Next, Next],
          Web,
        )
        .now(Row(5))
        .queue([]),
      ],
    },
    Scenario {
      name: "switch-context",
      profiles: &["fast", "slow", "veryslow"],
      steps: vec![
        start(0),
        step("add one song", [Add(Extra(0))], Socket).queue([Extra(0)]),
        step("Switch context to the other playlist", [Switch], Socket),
        step("song ends: the queue first", [End], Gapless)
          .now(Extra(0))
          .queue([]),
        step("song ends: the new playlist", [End], EndWeb).now(Other(0)),
        step("song ends: it goes on there", [End], Gapless).now(Other(1)),
      ],
    },
  ]
}
