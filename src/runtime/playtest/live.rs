//! What the live run (`run.rs`) shares with the engine, and every decision it makes, as plain
//! functions: they are tested here, since the run itself may only be started by the user.
#![cfg_attr(not(all(feature = "playtest", not(test))), allow(dead_code))]

use super::scenarios::{Scenario, Song, Want};
use super::Line;
use crate::core::app::App;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use tokio::sync::Mutex;

/// Set once by the live run: the engine's `App`, and the signals are ours.
pub(super) static LIVE: AtomicBool = AtomicBool::new(false);
pub(super) static ENGINE_APP: OnceLock<Arc<Mutex<App>>> = OnceLock::new();

pub fn note_app(app: &Arc<Mutex<App>>) {
  if LIVE.load(Ordering::Relaxed) {
    let _ = ENGINE_APP.set(Arc::clone(app));
  }
}

pub fn owns_signals() -> bool {
  LIVE.load(Ordering::Relaxed)
}

/// What Soloist reports: the song's uri and title, whether it runs, its place, shuffle and repeat.
pub(super) fn heard(app: &App) -> Option<(String, String, bool, u64, bool, Repeat)> {
  let link = app.soloist_link()?;
  let report = link.snapshot();
  let uri = report.item_uri.clone()?;
  // The title of the report's uri, from what the engine knows of it.
  let title = crate::infra::media_metadata::tracking_playback_snapshot(app)
    .filter(|item| item.item_uri.as_deref() == Some(uri.as_str()))
    .map_or_else(String::new, |item| item.metadata.title);
  Some((
    uri,
    title,
    report.status.is_playing(),
    report
      .position_at(chrono::Utc::now().timestamp_millis())
      .unwrap_or(0),
    report.shuffle,
    report.repeat,
  ))
}

use crate::infra::soloist::protocol::Repeat;

/// The length of the song or file that plays.
pub(super) fn duration_ms(app: &Arc<Mutex<App>>) -> u64 {
  crate::infra::media_metadata::tracking_playback_snapshot(&app.blocking_lock())
    .map(|item| u64::from(item.metadata.duration_ms))
    .filter(|ms| *ms > 0)
    .unwrap_or(180_000)
}

pub(super) const USAGE: &str =
  "usage: tools/playtest.sh --live --spotify URI [--mixed URI] [--volume N]

  --spotify URI  a playlist of at least 8 Spotify songs
  --mixed URI    a playlist with local files in it (without it those steps are skipped)
  --volume N     the app's volume during the run, 0 to 100 (default 0)

It uses your real Spotify login. Close spotagui first.";

#[derive(Debug, PartialEq)]
pub(super) struct Args {
  pub mixed: Option<String>,
  pub spotify: String,
  pub volume: u8,
  /// Where the report and the run's private folders go.
  pub out: PathBuf,
}

/// The id of a playlist from its uri, link or id.
fn playlist_id(text: &str) -> Option<String> {
  let id = text
    .split('?')
    .next()?
    .rsplit([':', '/'])
    .next()?
    .to_owned();
  (id.len() == 22 && id.chars().all(|c| c.is_ascii_alphanumeric())).then_some(id)
}

/// Reads the arguments (without the program name). Nothing starts without `--live`.
pub(super) fn parse_args(args: &[String]) -> Result<Args, String> {
  let (mut live, mut mixed, mut spotify, mut out) = (false, None, None, None);
  let mut volume = 0;
  let mut args = args.iter();
  while let Some(arg) = args.next() {
    let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
    let list = |text: &String| {
      playlist_id(text).ok_or_else(|| format!("{arg} needs a playlist uri or link"))
    };
    match arg.as_str() {
      "--live" => live = true,
      "--mixed" => mixed = Some(list(value()?)?),
      "--spotify" => spotify = Some(list(value()?)?),
      "--volume" => {
        volume = value()?
          .parse()
          .ok()
          .filter(|v| *v <= 100)
          .ok_or("--volume needs 0 to 100")?;
      }
      "--out" => out = Some(PathBuf::from(value()?)),
      other => return Err(format!("unknown argument: {other}")),
    }
  }
  if !live {
    return Err("the live playtest needs --live".to_owned());
  }
  Ok(Args {
    mixed,
    spotify: spotify.ok_or("--spotify is missing")?,
    volume,
    out: out.ok_or("--out is missing")?,
  })
}

/// Whether the single-instance lock lets the run go on. `locked` is what `instance::acquire` said:
/// the lock, no way to lock, or why not.
pub(super) fn lock_refusal<T>(locked: Result<Option<T>, String>) -> Result<T, String> {
  match locked {
    Ok(Some(lock)) => Ok(lock),
    Ok(None) => {
      Err("cannot take the single-instance lock, so cannot tell whether spotagui runs".into())
    }
    Err(why) => Err(why),
  }
}

/// What must be there before anything starts.
pub(super) struct Facts {
  pub login: bool,
  /// spotagui's `config.yml`, when there is one.
  pub config: Option<String>,
  pub state: bool,
  /// A Soloist API key, saved or in the environment.
  pub key: bool,
  /// The program `behavior.soloist_path` names is a file.
  pub soloist_found: fn(&str) -> bool,
}

/// Nothing here may start a login: without one the run stops.
pub(super) fn preflight(facts: &Facts) -> Result<(), String> {
  if !facts.login {
    return Err("no login: there is no cached Spotify login. Log in in spotagui first.".into());
  }
  let (Some(config), true) = (&facts.config, facts.state) else {
    return Err("spotagui is not set up yet (no config.yml or state.yml): start it once".into());
  };
  let config: serde_yaml::Value =
    serde_yaml::from_str(config).map_err(|_| "config.yml is not readable YAML".to_owned())?;
  let behavior = &config["behavior"];
  if behavior["playback_engine"].as_str() != Some("soloist") {
    return Err("the live playtest needs the Soloist engine: choose it in spotagui".into());
  }
  if behavior["enable_streaming"].as_bool() == Some(false) {
    return Err("playback on this computer is off (behavior.enable_streaming)".into());
  }
  if !behavior["soloist_path"]
    .as_str()
    .is_some_and(|path| (facts.soloist_found)(path.trim()))
  {
    return Err("the Soloist program is not set up: do that in spotagui first".into());
  }
  if !facts.key {
    return Err("there is no Soloist API key: set it in spotagui first".into());
  }
  Ok(())
}

/// The run's copy of `config.yml`: nothing that tells the outside about the test songs, and
/// nothing that starts by itself.
pub(super) fn sandbox_config(config: &str) -> Result<String, String> {
  let mut config: serde_yaml::Value = serde_yaml::from_str(config).map_err(|e| e.to_string())?;
  let behavior = config
    .get_mut("behavior")
    .and_then(serde_yaml::Value::as_mapping_mut)
    .ok_or("config.yml has no behavior section")?;
  for off in [
    "enable_discord_rpc",
    "enable_global_song_count",
    "enable_monthly_recap_prompt",
    "mcp_enabled",
  ] {
    behavior.insert(off.into(), false.into());
  }
  behavior.remove("sync_token");
  behavior.insert("startup_behavior".into(), "continue".into());
  serde_yaml::to_string(&config).map_err(|e| e.to_string())
}

/// What a row of a playlist can be used as.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Kind {
  Spotify,
  /// A local file that was found.
  Local,
  /// Not playable, or too short for the seeks.
  Unusable,
}

/// The seeks of the scenarios go up to 60 s in a Spotify song and 12 s in a file.
pub(super) fn kind_of(local: bool, found: bool, duration_ms: u64) -> Kind {
  match (local, found) {
    (false, _) if duration_ms >= 75_000 => Kind::Spotify,
    (true, true) if duration_ms >= 20_000 => Kind::Local,
    _ => Kind::Unusable,
  }
}

/// A playlist as the picking sees it: per row the kind and the song's key.
pub(super) type Rows = Vec<(Kind, String)>;

/// What the run has to work with.
pub(super) struct Shelf {
  pub main: Rows,
  /// The Spotify-only playlist.
  pub other: Rows,
  /// `--mixed` was given, so the two playlists are two.
  pub two: bool,
  /// Every row of `main` is loaded.
  pub complete: bool,
  /// There is a local file to queue.
  pub spare: bool,
}

/// The rows of the other playlist to queue (`Song::Extra`): four Spotify songs that are none of
/// `used`, from the fifth row on when there are enough there.
pub(super) fn extra_rows(other: &Rows, used: &HashSet<&str>) -> Vec<usize> {
  let mut seen: HashSet<&str> = used.clone();
  // The first two rows are where the context switch goes.
  seen.extend(other.iter().take(2).map(|(_, key)| key.as_str()));
  (4..other.len())
    .chain(2..other.len().min(4))
    .filter(|&row| other[row].0 == Kind::Spotify && seen.insert(&other[row].1))
    .take(4)
    .collect()
}

/// The keys of the rows the layout covers from `offset`.
pub(super) fn window(shelf: &Shelf, offset: usize) -> HashSet<&str> {
  shelf
    .main
    .iter()
    .skip(offset)
    .take(super::scenarios::LAYOUT.len())
    .map(|(_, key)| key.as_str())
    .collect()
}

/// Why `song` cannot be had with the scenario beginning at `offset`.
fn missing(shelf: &Shelf, offset: usize, song: Song) -> Option<String> {
  let layout: Vec<Kind> = super::scenarios::LAYOUT
    .chars()
    .map(|c| if c == 'L' { Kind::Local } else { Kind::Spotify })
    .collect();
  match song {
    // The rows run on from one to the next, so all of them up to the named one count.
    Song::Row(n) => (0..=n).find_map(|at| {
      let row = shelf.main.get(offset + at);
      let twice = row.is_some_and(|(_, key)| {
        shelf.main[offset..offset + at]
          .iter()
          .any(|(_, k)| k == key)
      });
      if row.is_some_and(|(kind, _)| *kind == layout[at]) && !twice {
        return None;
      }
      let want = if layout[at] == Kind::Local {
        "a local file that is found, 20 s or longer"
      } else {
        "a Spotify song, 75 s or longer"
      };
      Some(format!(
        "row {} of the test stretch needs to be {want}, and no song twice in it",
        at + 1
      ))
    }),
    Song::First => (offset != 0)
      .then(|| "needs the test stretch at the playlist's start".to_owned())
      .or_else(|| missing(shelf, offset, Song::Row(0))),
    Song::Last => {
      if !shelf.complete {
        Some("the playlist did not load to its end".to_owned())
      } else if offset != 0 {
        Some("needs the test stretch at the playlist's start".to_owned())
      } else {
        shelf
          .main
          .last()
          .filter(|(kind, _)| *kind != Kind::Unusable)
          .map_or_else(
            || Some("the playlist's last row cannot be used".to_owned()),
            |_| None,
          )
      }
    }
    Song::Local => (!shelf.spare).then(|| "no local file to queue in the music folder".to_owned()),
    Song::Extra(n) => (n >= extra_rows(&shelf.other, &window(shelf, offset)).len())
      .then(|| "the --spotify playlist has too few other Spotify songs".to_owned()),
    Song::Other(n) => {
      if !shelf.two {
        Some("needs a second playlist: give --mixed".to_owned())
      } else {
        shelf
          .other
          .get(n)
          .filter(|(kind, _)| *kind == Kind::Spotify)
          .map_or_else(
            || Some("the --spotify playlist's first rows cannot be used".to_owned()),
            |_| None,
          )
      }
    }
  }
}

/// How many steps of `scenario` can run from `offset`, and why the next one cannot.
pub(super) fn runnable(
  scenario: &Scenario,
  shelf: &Shelf,
  offset: usize,
) -> (usize, Option<String>) {
  use super::scenarios::Do;
  for (at, step) in scenario.steps.iter().enumerate() {
    let mut songs: Vec<Song> = step
      .run
      .iter()
      .filter_map(|what| match what {
        Do::Add(song) | Do::PlayNext(song) => Some(*song),
        _ => None,
      })
      .collect();
    songs.extend(step.expect.queue.iter().flatten());
    if let Some(Want::Is(song)) = step.expect.now {
      songs.push(song);
    }
    // Shuffle picks from the whole playlist, which has to be known.
    if matches!(step.expect.now, Some(Want::Fresh)) && !shelf.complete {
      return (at, Some("the playlist did not load to its end".to_owned()));
    }
    if let Some(why) = songs
      .into_iter()
      .find_map(|song| missing(shelf, offset, song))
    {
      return (at, Some(why));
    }
  }
  (scenario.steps.len(), None)
}

/// Where in the playlist a scenario runs furthest (the first such place).
pub(super) fn pick(scenario: &Scenario, shelf: &Shelf) -> (usize, usize, Option<String>) {
  let mut best = (0, 0, None);
  for offset in 0..shelf.main.len().max(1) {
    let (steps, why) = runnable(scenario, shelf, offset);
    if offset == 0 || steps > best.1 {
      best = (offset, steps, why);
    }
    if best.1 == scenario.steps.len() {
      break;
    }
  }
  best
}

/// Cheap and harmless first: queue edits and pauses before the long chains of song ends.
const ORDER: [&str; 11] = [
  "queue-edit",
  "pause-resume-seek",
  "next-previous",
  "previous-restart",
  "next-after-add",
  "queue-play-now",
  "queue-across",
  "switch-context",
  "shuffle",
  "order",
  "repeat",
];

pub(super) fn live_order(mut scenarios: Vec<Scenario>) -> Vec<Scenario> {
  scenarios.sort_by_key(|s| ORDER.iter().position(|name| *name == s.name));
  scenarios
}

/// A rough length of the run: the start, each scenario's reset and each step's watching.
pub(super) fn estimate_minutes(scenarios: &[Scenario]) -> u64 {
  use super::scenarios::Do;
  let seconds: u64 = scenarios
    .iter()
    .filter(|s| !s.steps.is_empty())
    .map(|s| {
      let steps: u64 = s
        .steps
        .iter()
        .map(|step| {
          if matches!(step.run.first(), Some(Do::End)) {
            8
          } else {
            3
          }
        })
        .sum();
      4 + steps
    })
    .sum();
  (30 + seconds).div_ceil(60)
}

/// The player's settings the run changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Modes {
  pub shuffle: bool,
  pub repeat: u8,
}

#[derive(Debug, PartialEq)]
pub(super) enum Undo {
  /// While a local file sounds, shuffle and repeat go to the window's session, not to Spotify's
  /// player: play a Spotify song first.
  LeaveLocalFile,
  Pause,
  ClearQueue,
  CancelSwitch,
  Shuffle(bool),
  Repeat(u8),
  Volume(u8),
}

/// What puts the player back, in order.
pub(super) fn restore_plan(local: bool, playing: bool, before: Modes, volume: u8) -> Vec<Undo> {
  let mut plan = Vec::new();
  if local {
    plan.push(Undo::LeaveLocalFile);
  }
  if local || playing {
    plan.push(Undo::Pause);
  }
  plan.extend([
    Undo::ClearQueue,
    Undo::CancelSwitch,
    Undo::Shuffle(before.shuffle),
    Undo::Repeat(before.repeat),
    Undo::Volume(volume),
  ]);
  plan
}

const COLUMNS: [&str; 8] = [
  "SCENARIO",
  "PROFILE",
  "STEP",
  "EXPECTED",
  "HAPPENED",
  "WINDOW ms",
  "SOUND ms",
  "RESULT",
];

/// The table and the counts. It is meant to be pasted: any Spotify uri or file path left in a
/// text is taken out.
pub(super) fn report(rows: &[Line], notes: &[String]) -> String {
  let clean = |cell: &str| {
    cell
      .split(' ')
      .map(|word| {
        if word.contains("spotify:") || word.contains("://") {
          "(id)"
        } else {
          word
        }
      })
      .collect::<Vec<_>>()
      .join(" ")
      .replace(['|', '\n'], " ")
  };
  let rows: Vec<Vec<String>> = std::iter::once(COLUMNS.map(str::to_owned).to_vec())
    .chain(
      rows
        .iter()
        .map(|row| row.iter().map(|cell| clean(cell)).collect()),
    )
    .collect();
  let widths: Vec<usize> = (0..COLUMNS.len())
    .map(|at| {
      rows
        .iter()
        .map(|row| row[at].chars().count())
        .max()
        .unwrap_or(0)
    })
    .collect();
  let mut out = String::new();
  for row in &rows {
    let cells: Vec<String> = row
      .iter()
      .zip(&widths)
      .map(|(cell, width)| format!("{cell:<width$}"))
      .collect();
    out.push_str(cells.join("  ").trim_end());
    out.push('\n');
  }
  let count = |result: &str| {
    rows
      .iter()
      .skip(1)
      .filter(|r| r[7].starts_with(result))
      .count()
  };
  out.push_str(&format!(
    "\n{} steps passed, {} failed (FAIL* follows an earlier failure), {} scenarios cut short or skipped\n",
    count("PASS"),
    count("FAIL"),
    count("SKIP"),
  ));
  for note in notes {
    out.push_str(&clean(note));
    out.push('\n');
  }
  out
}

#[cfg(test)]
mod tests {
  use super::super::scenarios;
  use super::*;

  fn args(list: &[&str]) -> Result<Args, String> {
    parse_args(&list.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>())
  }

  const ID: &str = "37i9dQZF1DXcBWIGoYBM5M";

  #[test]
  fn nothing_starts_without_the_flag_and_the_spotify_playlist() {
    let link = "https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M?si=x";
    assert!(args(&[]).is_err());
    assert!(args(&["--spotify", link, "--out", "d"]).is_err());
    assert!(args(&["--live", "--out", "d"]).is_err());
    assert!(args(&["--live", "--spotify", "nonsense", "--out", "d"]).is_err());
    assert!(args(&["--live", "--spotify", link, "--out", "d", "--volume", "101"]).is_err());
    assert!(args(&["--live", "--spotify", link, "--out", "d", "--bogus"]).is_err());
    assert_eq!(
      args(&["--live", "--spotify", link, "--out", "d"]),
      Ok(Args {
        mixed: None,
        spotify: ID.to_owned(),
        volume: 0,
        out: "d".into()
      })
    );
    let both = args(&["--live", "--mixed", ID, "--spotify", ID, "--out", "d"]).unwrap();
    assert_eq!(both.mixed.as_deref(), Some(ID));
  }

  #[test]
  fn a_running_spotagui_or_no_lock_stops_the_run() {
    assert_eq!(lock_refusal(Ok(Some(1))), Ok(1));
    assert!(lock_refusal::<u8>(Ok(None)).is_err());
    assert_eq!(
      lock_refusal::<u8>(Err("running".to_owned())),
      Err("running".to_owned())
    );
  }

  #[test]
  fn it_stops_without_a_login_or_a_soloist_set_up() {
    let good = "behavior:\n  playback_engine: soloist\n  soloist_path: /x/soloist\n";
    let facts = |login, config: Option<&str>, key| Facts {
      login,
      config: config.map(str::to_owned),
      state: true,
      key,
      soloist_found: |path| path == "/x/soloist",
    };
    assert_eq!(preflight(&facts(true, Some(good), true)), Ok(()));
    let why = preflight(&facts(false, None, false)).unwrap_err();
    assert!(why.starts_with("no login"), "{why}");
    assert!(preflight(&facts(true, None, true)).is_err());
    assert!(preflight(&facts(true, Some(good), false)).is_err());
    assert!(preflight(&facts(
      true,
      Some("behavior:\n  playback_engine: librespot\n"),
      true
    ))
    .is_err());
    assert!(preflight(&facts(true, Some(&good.replace("/x/", "/y/")), true)).is_err());
  }

  #[test]
  fn the_copy_of_the_config_tells_nothing_outside() {
    let copy = sandbox_config(
      "behavior:\n  sync_token: secret\n  enable_discord_rpc: true\n  seek_milliseconds: 5000\n",
    )
    .unwrap();
    let copy: serde_yaml::Value = serde_yaml::from_str(&copy).unwrap();
    let behavior = &copy["behavior"];
    assert!(behavior["sync_token"].is_null());
    assert_eq!(behavior["enable_discord_rpc"].as_bool(), Some(false));
    assert_eq!(behavior["enable_global_song_count"].as_bool(), Some(false));
    assert_eq!(behavior["seek_milliseconds"].as_u64(), Some(5000));
  }

  fn rows(prefix: &str, text: &str) -> Rows {
    text
      .chars()
      .enumerate()
      .map(|(n, c)| {
        let kind = match c {
          'S' => Kind::Spotify,
          'L' => Kind::Local,
          _ => Kind::Unusable,
        };
        (kind, format!("{prefix}{n}"))
      })
      .collect()
  }

  fn shelf(main: &str, two: bool) -> Shelf {
    Shelf {
      main: rows("m", main),
      other: rows("o", "SSSSSSSS"),
      two,
      complete: true,
      spare: true,
    }
  }

  fn scenario(name: &str) -> Scenario {
    scenarios::all()
      .into_iter()
      .find(|s| s.name == name)
      .unwrap()
  }

  #[test]
  fn a_playlist_of_the_layout_runs_every_step() {
    let shelf = shelf(scenarios::LAYOUT, true);
    for scenario in scenarios::all() {
      assert_eq!(
        runnable(&scenario, &shelf, 0),
        (scenario.steps.len(), None),
        "{}",
        scenario.name
      );
    }
  }

  #[test]
  fn the_stretch_is_found_where_a_scenario_gets_furthest() {
    let order = scenario("order");
    let (offset, steps, why) = pick(&order, &shelf("SSSLSSS", true));
    // S L S from the third row on: the start and two song ends.
    assert_eq!((offset, steps), (2, 3));
    assert!(why.unwrap().contains("row 4"));
    let (offset, steps, _) = pick(&order, &shelf("SSLSLLSS", true));
    assert_eq!((offset, steps), (1, order.steps.len()));
  }

  #[test]
  fn without_local_rows_the_queue_runs_and_the_rest_is_skipped_with_a_reason() {
    let shelf = shelf("SSSSSSSSSSSS", false);
    let queue = scenario("queue-edit");
    assert_eq!(pick(&queue, &shelf).1, queue.steps.len());
    let (_, steps, why) = pick(&scenario("next-previous"), &shelf);
    assert_eq!(steps, 1);
    assert!(why.unwrap().contains("local file"));
    let switch = scenario("switch-context");
    let (_, steps, why) = pick(&switch, &shelf);
    assert!(steps < switch.steps.len());
    assert!(why.unwrap().contains("--mixed"));
  }

  #[test]
  fn an_unfound_or_repeated_song_is_not_used() {
    assert_eq!(kind_of(true, false, 200_000), Kind::Unusable);
    assert_eq!(kind_of(false, false, 30_000), Kind::Unusable);
    assert_eq!(kind_of(false, false, 200_000), Kind::Spotify);
    assert_eq!(kind_of(true, true, 200_000), Kind::Local);
    let mut shelf = shelf("SLS", true);
    shelf.main[2].1 = "m0".to_owned();
    assert_eq!(runnable(&scenario("next-previous"), &shelf, 0).0, 2);
  }

  #[test]
  fn queued_songs_are_none_of_the_stretch_under_test() {
    let other = rows("o", "SSSSSSSSSS");
    assert_eq!(extra_rows(&other, &HashSet::new()), vec![4, 5, 6, 7]);
    let used = HashSet::from(["o4", "o6"]);
    assert_eq!(extra_rows(&other, &used), vec![5, 7, 8, 9]);
    assert_eq!(
      extra_rows(&rows("o", "SSSSS"), &HashSet::new()),
      vec![4, 2, 3]
    );
  }

  #[test]
  fn every_scenario_has_its_place_and_the_cheap_ones_come_first() {
    let ordered = live_order(scenarios::all());
    assert_eq!(ordered[0].name, "queue-edit");
    assert!(ordered.iter().all(|s| ORDER.contains(&s.name)));
    assert!(estimate_minutes(&ordered) >= 3);
  }

  #[test]
  fn the_player_goes_back_as_it_was() {
    let before = Modes {
      shuffle: true,
      repeat: 1,
    };
    assert_eq!(
      restore_plan(true, false, before, 40),
      vec![
        Undo::LeaveLocalFile,
        Undo::Pause,
        Undo::ClearQueue,
        Undo::CancelSwitch,
        Undo::Shuffle(true),
        Undo::Repeat(1),
        Undo::Volume(40),
      ]
    );
    assert_eq!(restore_plan(false, false, before, 40)[0], Undo::ClearQueue);
  }

  #[test]
  fn the_report_is_a_table_with_counts_and_no_ids() {
    let row = |result: &str| {
      [
        "order",
        "live",
        "step",
        "now a|b",
        "saw spotify:track:abc file:///home/x",
        "1",
        "2",
        result,
      ]
      .map(str::to_owned)
    };
    let text = report(
      &[row("PASS"), row("FAIL*"), row("SKIP")],
      &["done".to_owned()],
    );
    assert!(!text.contains("spotify:") && !text.contains("/home"));
    assert!(text.contains("now a b"));
    assert!(text.contains("1 steps passed, 1 failed"));
    assert!(text.contains("1 scenarios cut short"));
    assert!(text.ends_with("done\n"));
  }
}
