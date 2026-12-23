//! The offline echo: a development tool, not a second engine. In `spotagui --offline` there is
//! no engine, so the controls would do nothing; this answers the few that make the surfaces feel
//! alive by changing the snapshot in memory (play and pause, seek, volume, like, shuffle,
//! repeat, device, queue edits, playing a queue or history row). Nothing is saved or sent.

use super::demo;
use super::engine_choice;
use super::link::Call;
use super::model::{
  ChoiceOption, CollectionView, Kind, LocalState, LocalStatus, LyricsState, LyricsView, NowPlaying,
  Pairing, PartyPhase, PartyView, Phase, PlaybackEngine, Position, PrefsView, Question, RowButton,
  RowValue, SettingRow, SettingsView, Snapshot, Stale, LOCAL_FOLDER,
};
use super::publish::soloist_texts;
use super::viz::Synthetic;
use crate::core::action::{Action, SettingInput};
use crate::core::plugin_api::TrackInfo;
use std::sync::Arc;
use std::time::Instant;

/// Marks the restored pages as stale (dimmed) when set, to look at that state.
pub(super) const STALE_ENV: &str = "SPOTAGUI_OFFLINE_STALE";

/// What the lyrics page shows, a comma separated list: `none` (no lyrics found), `failed` (the
/// lookup failed; "Try again" finds them), `off` (switched off), `loading`, `long` (every other
/// line is long and has no spaces),
/// `unsynced` (plain text), `episode`, `nothing` (nothing plays), `playing` (the playhead runs),
/// `at=MS` (the playhead starts there). Without the variable the demo track has synced lyrics.
const LYRICS_ENV: &str = "SPOTAGUI_OFFLINE_LYRICS";

/// Lines as Japanese and Thai songs have them, and one of joined emoji.
const LONG_LINES: [&str; 3] = [
  "夜の街を歩きながら君のことをずっと考えていたら雨が静かに降り始めて窓の灯りがにじんで見えた",
  "ฉันเดินไปตามถนนที่เงียบเหงาในคืนที่ฝนตกและคิดถึงเธออยู่เสมอไม่ว่าจะนานเท่าไร",
  "👩‍👩‍👧‍👦👩‍👩‍👧‍👦👩‍👩‍👧‍👦👩‍👩‍👧‍👦👩‍👩‍👧‍👦👩‍👩‍👧‍👦👩‍👩‍👧‍👦👩‍👩‍👧‍👦👩‍👩‍👧‍👦👩‍👩‍👧‍👦👩‍👩‍👧‍👦👩‍👩‍👧‍👦",
];

/// What the visualizer hears offline, there being no capture: `beat` (the default, a slow beat
/// like the mock's fake audio), `silence` or `loud`.
const VIZ_ENV: &str = "SPOTAGUI_OFFLINE_VIZ";

/// The listening party offline: `none` (the default), `nosession` (no Spotify session),
/// `connecting`, `hosting` (three guests, one with a long name), `guest`, `guest-shared` or
/// `error`. The page's buttons then change this state in memory.
const PARTY_ENV: &str = "SPOTAGUI_OFFLINE_PARTY";

/// The synthetic level source of `--offline` ([`VIZ_ENV`]).
pub fn viz_source() -> Synthetic {
  std::env::var(VIZ_ENV)
    .ok()
    .and_then(|value| Synthetic::parse(&value))
    .unwrap_or(Synthetic::Beat)
}

const DEMO_CODE: &str = "K7M2XQ";

/// The party a [`PARTY_ENV`] scenario shows.
fn demo_party(scenario: &str) -> PartyView {
  let guest = |shared: bool| PartyView {
    phase: PartyPhase::Joined,
    code: DEMO_CODE.to_owned(),
    host_name: "Nia Okafor".to_owned(),
    guests: vec!["Tomás Reyes".to_owned(), "Wren Halloran".to_owned()],
    shared_control: shared,
    available: true,
    error: None,
    // The host and the first guest have a Spotify picture, the second guest has none (letters).
    account_name: Some("Alex Rivera".to_owned()),
    account_pic: Some(demo::cover_url(3)),
    host_pic: Some(demo::cover_url(1)),
    guest_pics: vec![Some(demo::cover_url(2)), None],
  };
  let none = PartyView {
    available: true,
    account_name: Some("Alex Rivera".to_owned()),
    account_pic: Some(demo::cover_url(3)),
    ..PartyView::default()
  };
  match scenario {
    "nosession" => PartyView {
      available: false,
      ..none
    },
    "connecting" => PartyView {
      phase: PartyPhase::Connecting,
      ..none
    },
    "hosting" => PartyView {
      phase: PartyPhase::Hosting,
      code: DEMO_CODE.to_owned(),
      guests: vec![
        "Nia Okafor".to_owned(),
        "Tomás Reyes".to_owned(),
        "Bartholomew Maximilian Featherstonehaugh-Worthington the Third".to_owned(),
      ],
      guest_pics: vec![None, Some(demo::cover_url(4)), Some(demo::cover_url(5))],
      ..none
    },
    "guest" => guest(false),
    "guest-shared" => guest(true),
    "error" => PartyView {
      error: Some("Failed to join party: the relay does not know that code".to_owned()),
      ..none
    },
    _ => none,
  }
}

/// Seeds the lyrics page's state from the flags of [`LYRICS_ENV`].
fn seed_lyrics(snapshot: &mut Snapshot, flags: &[&str], now: Instant) {
  let has = |flag: &str| flags.contains(&flag);
  snapshot.lyrics = Arc::new(demo::lyrics(!has("unsynced")));
  if has("words") {
    snapshot.lyrics = Arc::new(demo::with_words(snapshot.lyrics.as_ref().clone()));
  }
  if has("long") {
    let lyrics = Arc::make_mut(&mut snapshot.lyrics);
    for (n, line) in lyrics
      .lines
      .iter_mut()
      .enumerate()
      .filter(|(n, _)| n % 2 == 1)
    {
      line.text = LONG_LINES[n / 2 % LONG_LINES.len()].to_owned();
      if let Some(words) = lyrics.words.get_mut(n) {
        words.clear();
      }
    }
  }
  let state = if has("none") {
    Some(LyricsState::NotFound)
  } else if has("failed") {
    Some(LyricsState::Failed)
  } else if has("off") {
    Some(LyricsState::Off)
  } else if has("loading") {
    Some(LyricsState::Loading)
  } else {
    None
  };
  if let Some(state) = state {
    snapshot.lyrics = Arc::new(LyricsView {
      track: snapshot.lyrics.track.clone(),
      state,
      ..LyricsView::default()
    });
  }
  if has("nothing") {
    Arc::make_mut(&mut snapshot.playback).item = None;
  }
  if has("episode") {
    if let Some(item) = Arc::make_mut(&mut snapshot.playback).item.as_mut() {
      item.uri = Some("spotify:episode:4rOoJ6Egrf8K2IrywzwOMk".to_owned());
    }
  }
  let at = flags
    .iter()
    .find_map(|flag| flag.strip_prefix("at=")?.parse::<u64>().ok());
  if let Some(ms) = at {
    snapshot.position = Position::new(ms, now);
  }
  if has("playing") {
    if let Some(item) = Arc::make_mut(&mut snapshot.playback).item.as_mut() {
      item.is_playing = true;
    }
    snapshot.position = Position::new(snapshot.position.ms, now);
  }
}

/// Soloist scenarios, a comma separated list (an empty value or `1` means `offer,soloist`):
/// `offer` the refused-keys notice, `soloist` the Soloist engine plays, `installed` the player is
/// downloaded, `downloading` a download runs, `key` an API key is saved, `waiting` / `paired` the
/// pairing state, `codec` the bar shows `FLAC 44.1`, `panel` opens the setup page, `ask` the startup question (before the engine starts; answering
/// it plays out its effect on the screen), `autopanel` lets the page open itself when Soloist is
/// the engine and not set up.
const SOLOIST_ENV: &str = "SPOTAGUI_OFFLINE_SOLOIST";

fn scenario() -> Option<Vec<String>> {
  let value = std::env::var(SOLOIST_ENV).ok()?;
  Some(parse_scenario(&value))
}

fn parse_scenario(value: &str) -> Vec<String> {
  let value = value.trim();
  let value = if value.is_empty() || value == "1" {
    "offer,soloist"
  } else {
    value
  };
  value
    .split(',')
    .map(|word| word.trim().to_owned())
    .collect()
}

/// Whether the scenario lets the setup page open by itself (`ask`, `autopanel`).
pub fn wants_auto_panel() -> bool {
  scenario().is_some_and(|flags| {
    flags
      .iter()
      .any(|flag| flag == "ask" || flag == "autopanel")
  })
}

/// Whether the scenario asks for the setup page to be open at the start.
pub fn wants_panel() -> bool {
  scenario().is_some_and(|flags| flags.iter().any(|flag| flag == "panel"))
}

/// `SPOTAGUI_OFFLINE_PREFS`: a comma separated list for the Preferences sheet. `librespot` or
/// `soloist` picks the engine the quality and cache rows follow (else the Soloist scenario's:
/// Soloist when it plays), `open` opens the sheet at the start.
const PREFS_ENV: &str = "SPOTAGUI_OFFLINE_PREFS";

fn prefs_words() -> Vec<String> {
  std::env::var(PREFS_ENV)
    .unwrap_or_default()
    .split(',')
    .map(|word| word.trim().to_owned())
    .collect()
}

/// Whether the variable asks for the sheet to be open at the start.
pub fn prefs_open() -> bool {
  prefs_words().iter().any(|word| word == "open")
}

/// The engine the variable names, if it does.
fn prefs_engine(words: &[String]) -> Option<&'static str> {
  words.iter().find_map(|word| match word.as_str() {
    "librespot" => Some(engine_choice::LIBRESPOT),
    "soloist" => Some(engine_choice::SOLOIST),
    _ => None,
  })
}

/// The engine's own rows the sheet shows besides the Soloist setup, with the values a user
/// who changed nothing would see (the audio cache off, the counter and Discord on).
fn demo_prefs() -> PrefsView {
  let settings = &crate::core::i18n::Language::En.strings().settings;
  let switch = |id: &str, name: &str, description: &str, on: bool| {
    Some(demo_row(id, name, description, RowValue::Bool(on)))
  };
  PrefsView {
    audio_cache: switch(
      super::publish::AUDIO_CACHE,
      settings.behavior_streaming_audio_cache_name,
      settings.behavior_streaming_audio_cache_description,
      false,
    ),
    normalize_volume: switch(
      super::publish::NORMALIZE_VOLUME,
      settings.behavior_normalize_volume_name,
      settings.behavior_normalize_volume_description,
      false,
    ),
    song_count: switch(
      super::publish::SONG_COUNT,
      settings.behavior_enable_global_song_count_name,
      settings.behavior_enable_global_song_count_description,
      true,
    ),
    discord: switch(
      super::publish::DISCORD,
      settings.behavior_enable_discord_rpc_name,
      settings.behavior_enable_discord_rpc_description,
      true,
    ),
  }
}

const DEMO_PATH: &str = "/home/demo/.local/state/spotatui/soloist-bin/soloist";

fn demo_row(id: &str, name: &str, description: &str, value: RowValue) -> SettingRow {
  SettingRow {
    id: id.to_owned(),
    name: name.to_owned(),
    description: description.to_owned(),
    value,
    button: None,
    enabled: true,
    hint: None,
  }
}

fn choice(value: &str, options: &[(&str, &str)]) -> RowValue {
  RowValue::Choice {
    value: value.to_owned(),
    options: options
      .iter()
      .map(|(value, label)| ChoiceOption {
        value: (*value).to_owned(),
        label: (*label).to_owned(),
      })
      .collect(),
  }
}

/// The Soloist rows as the engine's English schema words them, for the flags in `flags`.
fn demo_settings(flags: &[String]) -> SettingsView {
  let has = |flag: &str| flags.iter().any(|f| f == flag);
  let settings = &crate::core::i18n::Language::En.strings().settings;
  let mut path = demo_row(
    super::soloist::PATH,
    settings.behavior_soloist_path_name,
    settings.behavior_soloist_path_description,
    RowValue::Text(if has("installed") {
      DEMO_PATH.to_owned()
    } else {
      String::new()
    }),
  );
  path.button = Some(RowButton {
    label: if has("downloading") {
      settings.soloist_downloading_button
    } else {
      settings.soloist_download_button
    }
    .to_owned(),
    busy: has("downloading"),
  });
  let mut key = demo_row(
    super::soloist::KEY,
    settings.behavior_soloist_api_key_name,
    settings.behavior_soloist_api_key_description,
    RowValue::Secret { set: has("key") },
  );
  key.button = Some(RowButton {
    label: settings.soloist_get_key_button.to_owned(),
    busy: false,
  });
  let engine = if has("soloist") {
    "Soloist"
  } else {
    "librespot"
  };
  let quality = |raw: &str| {
    settings
      .option_label(super::soloist::QUALITY, raw)
      .to_owned()
  };
  SettingsView {
    rows: vec![
      demo_row(
        super::soloist::ENGINE,
        settings.behavior_playback_engine_name,
        settings.behavior_playback_engine_description,
        choice(
          engine,
          &[("librespot", "librespot"), ("Soloist", "Soloist")],
        ),
      ),
      path,
      key,
      demo_row(
        super::soloist::QUALITY,
        settings.behavior_soloist_audio_quality_name,
        &super::publish::own_device_text(
          settings.behavior_soloist_audio_quality_description,
          "spotagui",
        ),
        choice(
          "Lossless",
          &[
            ("Normal", &quality("Normal")),
            ("High", &quality("High")),
            ("Very high", &quality("Very high")),
            ("Lossless", &quality("Lossless")),
          ],
        ),
      ),
      demo_row(
        super::soloist::BITRATE,
        settings.behavior_streaming_bitrate_name,
        settings.behavior_streaming_bitrate_description,
        choice("320", &[("96", "96"), ("160", "160"), ("320", "320")]),
      ),
    ],
    has_soloist: true,
    installed: has("installed"),
    key_from_env: false,
    pairing: if has("paired") {
      Pairing::Paired
    } else if has("waiting") {
      Pairing::Waiting
    } else if has("soloist") {
      Pairing::Starting
    } else {
      Pairing::Off
    },
    device_name: "spotagui".to_owned(),
    texts: soloist_texts(crate::core::i18n::Language::En.strings(), "spotagui"),
  }
}

/// The state the offline window starts from: the engine looks connected, the restored pages
/// look fresh, and there are demo devices to choose from.
pub fn seed(snapshot: &mut Snapshot) {
  seed_with(snapshot, &scenario().unwrap_or_default());
  let value = std::env::var(LYRICS_ENV).unwrap_or_default();
  let flags: Vec<&str> = value.split(',').map(str::trim).collect();
  seed_lyrics(snapshot, &flags, Instant::now());
  {
    let info = Arc::make_mut(&mut snapshot.info);
    info.added_for = Some("spotify:playlist:pl0".to_owned());
    info.added = demo::added_dates(chrono::Utc::now());
  }
  snapshot.smart_dj = Arc::new(dj_scenario(&std::env::var(DJ_ENV).unwrap_or_default()));
  seed_local(
    snapshot,
    std::env::var(LOCAL_ENV).unwrap_or_default().trim(),
  );
  let party = std::env::var(PARTY_ENV).unwrap_or_default();
  snapshot.party = Arc::new(demo_party(party.trim()));
}

pub fn seed_with(snapshot: &mut Snapshot, flags: &[String]) {
  snapshot.phase = Arc::new(Phase::Running);
  if std::env::var_os(STALE_ENV).is_none() {
    snapshot.stale = Stale::default();
  }
  snapshot.devices = Arc::new(demo::devices());
  // To look at the Soloist surfaces: see `SOLOIST_ENV`. Without the variable the settings
  // are the demo's "nothing set up" ones, so the setup page can still be opened.
  let has = |flag: &str| flags.iter().any(|f| f == flag);
  snapshot.settings = Arc::new(demo_settings(flags));
  snapshot.prefs = Arc::new(demo_prefs());
  if let Some(engine) = prefs_engine(&prefs_words()) {
    set_row(
      snapshot,
      super::soloist::ENGINE,
      &SettingInput::Text(engine.to_owned()),
    );
  }
  if has("soloist") {
    Arc::make_mut(&mut snapshot.playback).engine = Some(PlaybackEngine::Soloist);
  }
  if has("offer") {
    Arc::make_mut(&mut snapshot.status).soloist_offer = true;
  }
  if has("waiting") {
    Arc::make_mut(&mut snapshot.status).soloist_pairing = Some("spotagui".to_owned());
  }
  if has("downloading") {
    let message = crate::core::i18n::Language::En
      .strings()
      .status
      .infra
      .soloist_downloading(42);
    Arc::make_mut(&mut snapshot.status).message = Some(message);
  }
  if has("ask") {
    // The engine holds its startup until the question is answered.
    snapshot.phase = Arc::new(Phase::Connecting);
    Arc::make_mut(&mut snapshot.onboarding).pending = Some(Question {
      seq: 1,
      title: engine_choice::QUESTION_TITLE.to_owned(),
      body: engine_choice::QUESTION_BODY.to_owned(),
      question: String::new(),
      labels: Some((
        engine_choice::USE_SOLOIST.to_owned(),
        engine_choice::KEEP_BUILT_IN.to_owned(),
      )),
    });
  }
  if has("codec") {
    Arc::make_mut(&mut snapshot.playback).quality = Some("FLAC 44.1".to_owned());
  }
}

/// The startup question answered: the screen goes on as the engine's start would, in memory.
pub fn answer_startup_question(snapshot: &mut Snapshot, use_soloist: bool) {
  let answer = if use_soloist {
    engine_choice::Answer::UseSoloist
  } else {
    engine_choice::Answer::KeepBuiltIn
  };
  Arc::make_mut(&mut snapshot.onboarding).pending = None;
  snapshot.phase = Arc::new(Phase::Running);
  if engine_choice::effect(answer).engine_becomes_soloist {
    set_row(
      snapshot,
      super::soloist::ENGINE,
      &SettingInput::Text(engine_choice::SOLOIST.to_owned()),
    );
  }
}

/// The party's failure dismissed, as the engine's `clear_api_error` would.
pub fn dismiss_party_error(snapshot: &mut Snapshot) {
  if snapshot.party.error.is_some() {
    Arc::make_mut(&mut snapshot.party).error = None;
  }
}

/// Applies what `call` would have done to the snapshot (the visible part: see `edit`).
/// The demo's membership: the playing track is in the first and third playlist of the user's
/// own, and the rest are known to lack it, so the "Add to playlist" marks can be looked at.
pub fn seed_membership(shared: &super::link::Shared) {
  let snapshot = shared.snapshot();
  let Some(uri) = snapshot
    .playback
    .item
    .as_ref()
    .and_then(|item| item.uri.clone())
  else {
    return;
  };
  for (n, playlist) in snapshot.library.editable.iter().enumerate() {
    let holds: &[&str] = if n % 2 == 0 { &[uri.as_str()] } else { &[] };
    shared.membership.set(playlist, holds.iter().copied());
  }
}

/// The Local files scenario (`ready`, the default, `scanning`, `missing`, `empty`, `nofolder`):
/// the list and its state, as the runtime's scan would have published them.
const LOCAL_ENV: &str = "SPOTAGUI_OFFLINE_LOCAL";

/// The demo music folder the offline window shows.
const DEMO_FOLDER: &str = "/demo/Music";

pub fn seed_local(snapshot: &mut Snapshot, scenario: &str) {
  let list = demo::local_page();
  let (state, folder, songs) = match scenario {
    "scanning" => (
      LocalState::Scanning {
        done: 40,
        total: 120,
      },
      DEMO_FOLDER,
      Vec::new(),
    ),
    "missing" => (LocalState::Missing, "/demo/Nowhere", Vec::new()),
    "empty" => (LocalState::Empty, DEMO_FOLDER, Vec::new()),
    "nofolder" => (LocalState::NoFolder, "", Vec::new()),
    _ => (LocalState::Ready, DEMO_FOLDER, list.tracks),
  };
  snapshot.local = Arc::new(LocalStatus {
    enabled: true,
    folder: folder.to_owned(),
    state,
    songs: songs.len(),
    tree: Arc::new(super::local_tree::LocalTree::build(
      &format!("file://{DEMO_FOLDER}"),
      &songs,
    )),
  });
  let mut collections = (*snapshot.collections).clone();
  collections.local = Some(Arc::new(CollectionView {
    total: songs.len() as u32,
    tracks: songs,
    ..list
  }));
  snapshot.collections = Arc::new(collections);
}

/// The music folder typed in Preferences, answered in memory: the state follows the text.
fn set_local_folder(snapshot: &mut Snapshot, text: &str) {
  let text = text.trim();
  let scenario = match text {
    "" => "nofolder",
    DEMO_FOLDER => "ready",
    _ => "empty",
  };
  seed_local(snapshot, scenario);
  let mut status = (*snapshot.local).clone();
  status.folder = text.to_owned();
  snapshot.local = Arc::new(status);
}

/// The Smart DJ state a `SPOTAGUI_OFFLINE_DJ` scenario shows: `reading`, `analysing`, `ordering`,
/// `ready`, `on` (or `active`), `stopping`. The demo's playlist has a stored order in every one,
/// so the button's right-click menu offers "Continue last order".
const DJ_ENV: &str = "SPOTAGUI_OFFLINE_DJ";

fn dj_scenario(value: &str) -> super::smartdj::DjView {
  use super::smartdj::{DjView, Stage};
  let (stage, done) = match value {
    "reading" => (Stage::Reading, 0),
    "analysing" => (Stage::Analysing, 96),
    "ordering" => (Stage::Ordering, 240),
    "ready" => (Stage::Ready, 240),
    "on" | "active" => (Stage::Active, 240),
    "stopping" => (Stage::Stopping, 240),
    _ => (Stage::Off, 0),
  };
  DjView {
    stage,
    name: "夜勤 シフト 한국어 ★".to_owned(),
    done,
    total: if stage == Stage::Off { 0 } else { 240 },
    stored: vec!["spotify:playlist:pl0".to_owned()],
  }
}

/// The search page's request answered from the demo lists: a new query starts the page's lists
/// over, and the kind gets its next `SEARCH_PAGE` hits (a page of 12) of the demo's 24.
/// A search for this gets no answer the first time each kind is asked ("Try again" then does).
const UNANSWERED_QUERY: &str = "no answer";

pub fn echo_search_page(
  snapshot: &mut Snapshot,
  query: &str,
  kind: crate::core::app::SearchKind,
  offset: usize,
  _now: Instant,
) {
  use crate::core::app::SearchKind;
  const PAGE: usize = 12;
  let query = query.trim();
  let full = demo::search_page_all(query);
  let page = Arc::make_mut(&mut snapshot.search_page);
  if page.query.as_deref() != Some(query) {
    *page = super::model::SearchPageView {
      query: Some(query.to_owned()),
      ..Default::default()
    };
  }
  macro_rules! fill {
    ($field:ident) => {{
      let list = &mut page.$field;
      list.failed = query == UNANSWERED_QUERY && !list.failed && offset == 0;
      if !list.failed && list.items.len() == offset {
        list.items = full
          .$field
          .items
          .iter()
          .take(offset + PAGE)
          .cloned()
          .collect();
        list.total = full.$field.total;
        list.more = list.items.len() < list.total as usize;
      }
    }};
  }
  match kind {
    SearchKind::Track => fill!(tracks),
    SearchKind::Artist => fill!(artists),
    SearchKind::Album => fill!(albums),
    SearchKind::Playlist => fill!(playlists),
    SearchKind::Show => fill!(shows),
  }
}

pub fn echo_call(snapshot: &mut Snapshot, call: &Call, now: Instant) {
  // A list played in its shown order starts at its row, as `PlayUris` does.
  if let Call::PlaySorted(play) = call {
    if let Some(track) = play.tracks.get(play.offset) {
      start(snapshot, track, now);
    }
  }
  if let Call::SmartDj(cmd) = call {
    use super::smartdj::{DjCmd, Stage};
    let off = snapshot.smart_dj.stage == Stage::Off;
    let on = match cmd {
      DjCmd::Toggle => off,
      DjCmd::New | DjCmd::Continue => true,
    };
    snapshot.smart_dj = Arc::new(dj_scenario(if on { "on" } else { "off" }));
  }
  if let Call::QueueNext(tracks) = call {
    let queue = Arc::make_mut(&mut snapshot.queue);
    queue.native.splice(0..0, tracks.iter().cloned());
  }
  match call {
    Call::RetryLyrics => snapshot.lyrics = Arc::new(demo::lyrics(true)),
    Call::SwitchContext { uri, name } => {
      Arc::make_mut(&mut snapshot.queue).switch = Some((uri.clone(), name.clone()));
    }
    Call::CancelContextSwitch => {
      Arc::make_mut(&mut snapshot.queue).switch = None;
    }
    _ => {}
  }
  if let Call::TrackDetails { uri } = call {
    let info = Arc::make_mut(&mut snapshot.info);
    info.details.retain(|held| held.uri != *uri);
    info.details.push(demo::details(uri));
  }
  // The name as it was before the edit, and the message the engine's answer would bring.
  let (count, name) = match call {
    Call::AddTracksAt { playlist, uris, .. } => (uris.len(), playlist_name(snapshot, playlist)),
    Call::RemoveAt { playlist, items } => (items.len(), playlist_name(snapshot, playlist)),
    Call::RemoveFromPlaylist { uris, name, .. } => (uris.len(), name.clone()),
    Call::SetLiked { uris, .. } => (uris.len(), String::new()),
    _ => (0, String::new()),
  };
  if let Some(text) = super::edit::done_text(call, count, &name) {
    Arc::make_mut(&mut snapshot.status).message = Some(text);
  }
  if let Call::DeletePlaylist { playlist, .. } = call {
    super::edit::forget_playlist(snapshot, playlist);
  }
  super::edit::optimistic(snapshot, call, super::now::playing::known);
}

fn playlist_name(snapshot: &Snapshot, uri: &str) -> String {
  snapshot
    .library
    .playlist_cards()
    .into_iter()
    .find(|card| card.uri == uri)
    .map_or_else(|| "playlist".to_owned(), |card| card.name.clone())
}

/// What the window's own copy of a playlist says its description is.
pub fn description(snapshot: &Snapshot, playlist: &str) -> Result<String, String> {
  snapshot
    .collections
    .playlist
    .iter()
    .chain(snapshot.cached.iter().map(|held| &held.view))
    .find(|view| view.kind == Kind::Playlist && view.key == playlist)
    .map(|view| view.description.clone())
    .ok_or_else(|| "not known without a connection".to_owned())
}

/// The engine's default `behavior.volume_increment`.
const VOLUME_KEY_STEP: u8 = 10;

/// Applies what `action` would have done to the snapshot, as far as the echo knows.
pub fn echo(snapshot: &mut Snapshot, action: &Action, now: Instant) {
  match action {
    Action::TogglePlayback => {
      let playing = !snapshot.is_playing();
      set_playing(snapshot, playing, now);
    }
    Action::Play => set_playing(snapshot, true, now),
    Action::Pause => set_playing(snapshot, false, now),
    Action::SeekTo(ms) => snapshot.position = Position::new(u64::from(*ms), now),
    Action::SetVolume(level) => Arc::make_mut(&mut snapshot.playback).volume_percent = *level,
    Action::VolumeUp | Action::VolumeDown => {
      let view = Arc::make_mut(&mut snapshot.playback);
      view.volume_percent = match action {
        Action::VolumeUp => view.volume_percent.saturating_add(VOLUME_KEY_STEP).min(100),
        _ => view.volume_percent.saturating_sub(VOLUME_KEY_STEP),
      };
    }
    Action::ToggleSaveCurrentItem => {
      let view = Arc::make_mut(&mut snapshot.playback);
      view.liked = !view.liked;
    }
    Action::ToggleSaveTrack(uri) => {
      // A track's heart: the liked ids carry the track id, the last part of its URI.
      let id = uri.rsplit(':').next().unwrap_or(uri).to_owned();
      let liked = Arc::make_mut(&mut snapshot.liked);
      if !liked.remove(&id) {
        liked.insert(id);
      }
    }
    Action::ToggleShuffle => {
      let view = Arc::make_mut(&mut snapshot.playback);
      view.shuffle = !view.shuffle;
    }
    Action::CycleRepeat => {
      let view = Arc::make_mut(&mut snapshot.playback);
      view.repeat = view.repeat.next();
    }
    Action::TransferPlayback { device_id, .. } => transfer(snapshot, device_id),
    Action::QueueTrack(track) => Arc::make_mut(&mut snapshot.queue)
      .native
      .push(track.clone()),
    Action::ClearQueue => {
      let queue = Arc::make_mut(&mut snapshot.queue);
      queue.native.clear();
      queue.spotify.items.clear();
    }
    Action::RemoveFromQueue { position, .. } => {
      let queue = Arc::make_mut(&mut snapshot.queue);
      if *position < queue.native.len() {
        queue.native.remove(*position);
      } else if *position - queue.native.len() < queue.spotify.items.len() {
        queue.spotify.items.remove(*position - queue.native.len());
      }
    }
    Action::MoveQueueItem { from, to, .. } => {
      let queue = Arc::make_mut(&mut snapshot.queue);
      if *from < queue.native.len() && *to < queue.native.len() {
        let moved = queue.native.remove(*from);
        queue.native.insert(*to, moved);
      }
    }
    Action::PlayQueueItem { position, .. } => {
      let row = snapshot.queue.row(*position).and_then(|row| row.track);
      if let Some(track) = row {
        let queue = Arc::make_mut(&mut snapshot.queue);
        let native = queue.native.len();
        let drop_native = (*position + 1).min(native);
        queue.native.drain(..drop_native);
        let drop_spotify = (*position + 1)
          .saturating_sub(native)
          .min(queue.spotify.items.len());
        queue.spotify.items.drain(..drop_spotify);
        start(snapshot, &track, now);
      }
    }
    Action::PlayUris { uris, .. } | Action::PlayUrisInContext { uris, .. } => {
      let track = uris.first().and_then(|uri| {
        snapshot
          .history
          .tracks
          .iter()
          .find(|track| track.uri.as_ref() == Some(uri))
          .cloned()
      });
      if let Some(track) = track {
        start(snapshot, &track, now);
      }
    }
    Action::Search(query) => snapshot.search = Arc::new(demo::search(query)),
    Action::SetSetting {
      id,
      value: SettingInput::Text(text),
    } if id == LOCAL_FOLDER => set_local_folder(snapshot, text),
    Action::SetSetting { id, value } => {
      set_row(snapshot, id, value);
      set_pref(snapshot, id, value);
    }
    Action::PressSettingButton { id } if id == super::soloist::PATH => {
      let view = Arc::make_mut(&mut snapshot.settings);
      if let Some(button) = view
        .rows
        .iter_mut()
        .find(|row| row.id == *id)
        .and_then(|row| row.button.as_mut())
      {
        button.busy = true;
      }
    }
    Action::StartParty | Action::JoinParty { .. } if !snapshot.party.available => {}
    Action::StartParty => {
      snapshot.party = Arc::new(PartyView {
        phase: PartyPhase::Hosting,
        code: DEMO_CODE.to_owned(),
        available: true,
        account_name: snapshot.party.account_name.clone(),
        account_pic: snapshot.party.account_pic.clone(),
        ..PartyView::default()
      });
    }
    Action::JoinParty { code, .. } => {
      snapshot.party = Arc::new(PartyView {
        phase: PartyPhase::Joined,
        code: code.clone(),
        host_name: "Nia Okafor".to_owned(),
        available: true,
        account_name: snapshot.party.account_name.clone(),
        account_pic: snapshot.party.account_pic.clone(),
        host_pic: Some(demo::cover_url(1)),
        ..PartyView::default()
      });
    }
    Action::LeaveParty => {
      snapshot.party = Arc::new(PartyView {
        available: true,
        account_name: snapshot.party.account_name.clone(),
        account_pic: snapshot.party.account_pic.clone(),
        ..PartyView::default()
      });
    }
    Action::TogglePartyControlMode if snapshot.party.is_host() => {
      let party = Arc::make_mut(&mut snapshot.party);
      party.shared_control = !party.shared_control;
    }
    Action::AnswerSoloistOffer { .. } => Arc::make_mut(&mut snapshot.status).soloist_offer = false,
    Action::DismissSoloistPairing => Arc::make_mut(&mut snapshot.status).soloist_pairing = None,
    _ => {}
  }
}

/// A settings row set in memory: a choice takes the option, the key row says "set" or "not set".
fn set_row(snapshot: &mut Snapshot, id: &str, input: &SettingInput) {
  let view = Arc::make_mut(&mut snapshot.settings);
  let Some(row) = view.rows.iter_mut().find(|row| row.id == id) else {
    return;
  };
  match (&mut row.value, input) {
    (RowValue::Choice { value, .. }, SettingInput::Text(text)) => *value = text.clone(),
    (RowValue::Secret { set }, SettingInput::Text(text)) => *set = !text.trim().is_empty(),
    _ => {}
  }
}

/// A switch of the Preferences sheet set in memory.
fn set_pref(snapshot: &mut Snapshot, id: &str, input: &SettingInput) {
  let SettingInput::Bool(on) = input else {
    return;
  };
  let prefs = Arc::make_mut(&mut snapshot.prefs);
  for row in [
    &mut prefs.audio_cache,
    &mut prefs.normalize_volume,
    &mut prefs.song_count,
    &mut prefs.discord,
  ]
  .into_iter()
  .flatten()
  .filter(|row| row.id == id)
  {
    row.value = RowValue::Bool(*on);
  }
}

fn set_playing(snapshot: &mut Snapshot, playing: bool, now: Instant) {
  // Freeze the playhead where it is, so it neither jumps nor drifts across the change.
  let ms = snapshot.position_now(now);
  snapshot.position = Position::new(ms, now);
  if let Some(item) = Arc::make_mut(&mut snapshot.playback).item.as_mut() {
    item.is_playing = playing;
  }
}

fn transfer(snapshot: &mut Snapshot, device_id: &str) {
  let devices = Arc::make_mut(&mut snapshot.devices);
  for device in devices.iter_mut() {
    device.is_active = device.id.as_deref() == Some(device_id);
  }
  let name = devices
    .iter()
    .find(|device| device.is_active)
    .map(|device| device.name.clone());
  if name.is_some() {
    Arc::make_mut(&mut snapshot.playback).device = name;
  }
}

fn start(snapshot: &mut Snapshot, track: &TrackInfo, now: Instant) {
  let view = Arc::make_mut(&mut snapshot.playback);
  view.item = Some(NowPlaying {
    title: track.name.clone(),
    artists: track.artists.clone(),
    album: track.album.clone(),
    image_url: track.image_url.clone(),
    duration_ms: track.duration_ms.min(u64::from(u32::MAX)) as u32,
    uri: track.uri.clone(),
    is_playing: true,
    is_live: false,
    album_id: None,
    artist_refs: Vec::new(),
  });
  view.liked = false;
  snapshot.position = Position::new(0, now);
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::time::Duration;

  #[test]
  fn a_search_is_answered_with_demo_hits_of_every_kind_under_its_query() {
    let mut snapshot = Snapshot::default();
    echo(
      &mut snapshot,
      &Action::Search(" night ".into()),
      Instant::now(),
    );
    let found = &snapshot.search;
    assert_eq!(found.query.as_deref(), Some("night"));
    assert!(!found.tracks.is_empty() && !found.albums.is_empty());
    assert!(!found.artists.is_empty() && !found.playlists.is_empty() && !found.shows.is_empty());
    assert!(found.tracks[0].name.starts_with("Night"));
  }

  fn demo_snapshot() -> Snapshot {
    let mut snapshot = Snapshot::default();
    let saved = demo::playback();
    snapshot.playback = Arc::new(saved.view);
    snapshot.queue = Arc::new(demo::queue());
    snapshot.history = Arc::new(demo::history());
    snapshot.position = Position::new(saved.position_ms, Instant::now());
    seed(&mut snapshot);
    snapshot
  }

  #[test]
  fn a_fresh_demo_window_is_paused_at_the_saved_playhead_so_icon_and_clock_agree() {
    let dir = tempfile::tempdir().unwrap();
    demo::write_pages(dir.path()).unwrap();
    let pages = super::super::cache::Pages::open(
      dir.path().to_path_buf(),
      64 << 20,
      std::time::Duration::from_millis(1),
    );
    let began = Instant::now();
    let mut snapshot = Snapshot::default();
    // The same two steps the window takes at start (`mod.rs`): the saved session, then the seed.
    super::super::publish::restore(&mut snapshot, &pages, began);
    seed(&mut snapshot);
    // The play/pause icon reads `is_playing`, the window's repaint reads the same flag, and the
    // playhead runs only with it: all three say "paused" together.
    assert!(!snapshot.is_playing());
    let at = snapshot.position_now(began);
    assert!(at > 0);
    assert_eq!(
      snapshot.position_now(began + std::time::Duration::from_secs(30)),
      at
    );
  }

  #[test]
  fn the_echo_plays_and_pauses_and_the_playhead_runs_only_while_playing() {
    let mut snapshot = demo_snapshot();
    let base = Instant::now();
    echo(&mut snapshot, &Action::TogglePlayback, base);
    assert!(!snapshot.is_playing());
    let paused_at = snapshot.position_now(base);
    assert_eq!(
      snapshot.position_now(base + Duration::from_secs(10)),
      paused_at
    );
    echo(&mut snapshot, &Action::TogglePlayback, base);
    assert!(snapshot.is_playing());
    assert_eq!(
      snapshot.position_now(base + Duration::from_secs(10)),
      paused_at + 10_000
    );
  }

  #[test]
  fn the_echo_moves_the_playhead_the_volume_and_the_heart() {
    let mut snapshot = demo_snapshot();
    let now = Instant::now();
    echo(&mut snapshot, &Action::SeekTo(90_000), now);
    assert_eq!(snapshot.position_now(now), 90_000);
    echo(&mut snapshot, &Action::SetVolume(7), now);
    assert_eq!(snapshot.playback.volume_percent, 7);
    echo(&mut snapshot, &Action::VolumeUp, now);
    assert_eq!(snapshot.playback.volume_percent, 17);
    assert!(snapshot.playback.liked);
    echo(&mut snapshot, &Action::ToggleSaveCurrentItem, now);
    assert!(!snapshot.playback.liked);
  }

  #[test]
  fn choosing_a_device_marks_only_that_device_active() {
    let mut snapshot = demo_snapshot();
    let action = Action::TransferPlayback {
      device_id: "d3".into(),
      persist: false,
    };
    echo(&mut snapshot, &action, Instant::now());
    let active: Vec<_> = snapshot
      .devices
      .iter()
      .filter(|device| device.is_active)
      .map(|device| device.name.as_str())
      .collect();
    assert_eq!(active, vec!["Pixel 8"]);
    assert_eq!(snapshot.playback.device.as_deref(), Some("Pixel 8"));
  }

  #[test]
  fn the_echo_queues_removes_and_plays_queue_items() {
    let mut snapshot = demo_snapshot();
    let now = Instant::now();
    let before = snapshot.queue.len();
    echo(
      &mut snapshot,
      &Action::QueueTrack(demo::track("New", "Someone", 999)),
      now,
    );
    assert_eq!(snapshot.queue.len(), before + 1);
    echo(
      &mut snapshot,
      &Action::RemoveFromQueue {
        uri: String::new(),
        position: 0,
      },
      now,
    );
    assert_eq!(snapshot.queue.len(), before);
    let second = snapshot.queue.row(1).unwrap();
    echo(
      &mut snapshot,
      &Action::PlayQueueItem {
        uri: second.uri.unwrap(),
        position: 1,
      },
      now,
    );
    assert_eq!(snapshot.playback.item.as_ref().unwrap().title, second.title);
    assert_eq!(snapshot.queue.len(), before - 2);
  }

  #[test]
  fn seeding_makes_the_window_look_connected_and_fresh() {
    let mut snapshot = Snapshot::default();
    snapshot.stale.queue = true;
    seed(&mut snapshot);
    assert_eq!(*snapshot.phase, Phase::Running);
    assert!(!snapshot.stale.any());
    assert_eq!(snapshot.devices.len(), 4);
  }
}

#[cfg(test)]
mod party_tests {
  use super::*;

  fn after(snapshot: &mut Snapshot, action: Action) -> PartyView {
    echo(snapshot, &action, Instant::now());
    (*snapshot.party).clone()
  }

  #[test]
  fn the_party_scenarios_show_each_state() {
    assert_eq!(demo_party("").phase, PartyPhase::Disconnected);
    assert!(demo_party("").available);
    assert!(!demo_party("nosession").available);
    assert_eq!(demo_party("connecting").phase, PartyPhase::Connecting);
    let hosting = demo_party("hosting");
    assert_eq!(hosting.phase, PartyPhase::Hosting);
    assert_eq!(hosting.guests.len(), 3);
    assert!(!demo_party("guest").shared_control);
    assert!(demo_party("guest-shared").shared_control);
    assert!(demo_party("error").error.is_some());
  }

  #[test]
  fn the_echo_hosts_joins_toggles_and_leaves_in_memory() {
    let mut snapshot = Snapshot {
      party: Arc::new(demo_party("")),
      ..Snapshot::default()
    };
    let hosting = after(&mut snapshot, Action::StartParty);
    assert_eq!(hosting.phase, PartyPhase::Hosting);
    assert!(after(&mut snapshot, Action::TogglePartyControlMode).shared_control);
    let left = after(&mut snapshot, Action::LeaveParty);
    assert_eq!(left.phase, PartyPhase::Disconnected);
    let joined = after(
      &mut snapshot,
      Action::JoinParty {
        code: "ABC123".into(),
        name: "Mo".into(),
      },
    );
    assert_eq!(joined.phase, PartyPhase::Joined);
    assert_eq!(joined.code, "ABC123");
    // A guest cannot switch the mode.
    assert!(!after(&mut snapshot, Action::TogglePartyControlMode).shared_control);
  }

  #[test]
  fn without_a_session_the_echo_does_not_start_a_party() {
    let mut snapshot = Snapshot {
      party: Arc::new(demo_party("nosession")),
      ..Snapshot::default()
    };
    let party = after(&mut snapshot, Action::StartParty);
    assert_eq!(party.phase, PartyPhase::Disconnected);
  }
}

#[cfg(test)]
mod soloist_tests {
  use super::*;

  #[test]
  fn the_ask_scenario_shows_the_question_and_each_answer_clears_it_on_screen() {
    let flags = parse_scenario("ask");
    let mut snapshot = Snapshot::default();
    seed_with(&mut snapshot, &flags);
    assert_eq!(*snapshot.phase, Phase::Connecting);
    assert!(snapshot.onboarding.pending.is_some());
    let mut keep = snapshot.clone();
    answer_startup_question(&mut keep, false);
    assert_eq!(keep.onboarding.pending, None);
    assert!(engine_choice::librespot_warning(&keep.settings).is_some());
    answer_startup_question(&mut snapshot, true);
    assert_eq!(snapshot.onboarding.pending, None);
    assert!(engine_choice::librespot_warning(&snapshot.settings).is_none());
    assert!(engine_choice::open_panel_now(&snapshot.settings, false));
  }

  #[test]
  fn an_empty_scenario_value_is_the_old_offer_and_soloist_pair_and_flags_split_on_commas() {
    assert_eq!(parse_scenario(""), vec!["offer", "soloist"]);
    assert_eq!(parse_scenario("1"), vec!["offer", "soloist"]);
    assert_eq!(
      parse_scenario("installed, key,paired"),
      vec!["installed", "key", "paired"]
    );
  }

  #[test]
  fn the_demo_rows_follow_the_flags_and_the_echo_changes_a_choice_and_the_key_state() {
    use super::super::soloist::{KEY, PATH, QUALITY};
    let flags = parse_scenario("installed,downloading,waiting");
    let view = demo_settings(&flags);
    assert!(view.installed);
    assert_eq!(view.pairing, Pairing::Waiting);
    assert!(view.row(PATH).unwrap().button.as_ref().unwrap().busy);
    let mut snapshot = Snapshot {
      settings: Arc::new(view),
      ..Snapshot::default()
    };
    let now = Instant::now();
    let set = |id: &str, text: &str| Action::SetSetting {
      id: id.into(),
      value: SettingInput::Text(text.into()),
    };
    echo(&mut snapshot, &set(QUALITY, "High"), now);
    echo(&mut snapshot, &set(KEY, "abc"), now);
    let view = &snapshot.settings;
    assert!(matches!(
      &view.row(QUALITY).unwrap().value,
      RowValue::Choice { value, .. } if value == "High"
    ));
    assert_eq!(view.row(KEY).unwrap().value, RowValue::Secret { set: true });
  }
}
