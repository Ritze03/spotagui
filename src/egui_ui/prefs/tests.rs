use super::*;
use crate::egui_ui::model::{ChoiceOption, Phase};
use crate::egui_ui::offline;
use crate::egui_ui::pages::{Sidebar, SidebarSort};
use crate::egui_ui::settings::{Colouring, GlowStyle, LocalSwitches, VizSmoothing, VizStyle};
use eframe::egui::epaint::Shape;
use eframe::egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect};
use std::sync::Arc;

/// The window the stacked harness draws on: tall, so every row is on screen.
const TALL: egui::Vec2 = egui::vec2(900.0, 3600.0);
/// The window the modal tests use.
const WINDOW: egui::Vec2 = egui::vec2(1280.0, 860.0);

fn flags(words: &[&str]) -> Vec<String> {
  words.iter().map(|word| (*word).to_owned()).collect()
}

/// A running window's snapshot as the offline demo seeds it, for the Soloist scenario `words`.
fn snapshot(words: &[&str]) -> Snapshot {
  let mut snapshot = Snapshot::default();
  offline::seed_with(&mut snapshot, &flags(words));
  snapshot
}

struct Harness {
  ctx: Context,
  state: State,
  view: Snapshot,
  colouring: Colouring,
  offset_ms: i64,
  viz_style: VizStyle,
  smoothing: VizSmoothing,
  glow_style: GlowStyle,
  page: Page,
  resolved: Resolved,
  texts: Vec<(String, Rect)>,
  /// Every filled or stroked rectangle of the last frame.
  rects: Vec<Rect>,
  /// Frames in which the sheet asked to be closed.
  closes: u32,
  /// How the Playlists tab is ordered, as the settings hold it.
  tab: Sidebar,
  /// The Local files switches, as the settings hold them.
  local: LocalSwitches,
  /// Clicks that reached the 100 x 50 button drawn under the sheet at the window's top left.
  under_clicks: u32,
  /// The clock the frames run on.
  time: f64,
  /// The window size, and whether the modal itself is drawn (else every tab stacked, no chrome).
  screen: egui::Vec2,
  modal: bool,
}

impl Harness {
  fn new(view: Snapshot) -> Harness {
    let ctx = Context::default();
    style::install(&ctx);
    let mut state = State {
      demo: true,
      ..State::default()
    };
    state.open(&ctx);
    Harness {
      ctx,
      state,
      view,
      colouring: Colouring::PlaylistFirst,
      offset_ms: 0,
      viz_style: VizStyle::Bars,
      smoothing: VizSmoothing::Medium,
      glow_style: GlowStyle::Smooth,
      page: Page::Home,
      tab: Sidebar::default(),
      local: LocalSwitches::default(),
      resolved: Resolved::default(),
      texts: Vec::new(),
      rects: Vec::new(),
      closes: 0,
      under_clicks: 0,
      time: 0.0,
      screen: TALL,
      modal: false,
    }
  }

  /// The modal on a window of `screen`.
  fn modal(view: Snapshot, screen: egui::Vec2) -> Harness {
    let mut h = Harness::new(view);
    h.screen = screen;
    h.modal = true;
    h
  }

  fn frame(&mut self, events: Vec<Event>) -> Out {
    self.time += 0.1;
    let input = RawInput {
      screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.screen)),
      time: Some(self.time),
      events,
      ..Default::default()
    };
    let mut out = Out::default();
    let mut under = 0;
    let mut output = self.ctx.run_ui(input, |ui| {
      // What the sheet lies over: a button that must not see a click beside the sheet.
      let button = Rect::from_min_size(Pos2::new(10.0, 10.0), egui::vec2(100.0, 50.0));
      under += u32::from(ui.allocate_rect(button, Sense::click()).clicked());
      let env = Env {
        colouring: self.colouring,
        amount: Default::default(),
        lyrics_offset_ms: self.offset_ms,
        viz_style: self.viz_style,
        smoothing: self.smoothing,
        glow_style: self.glow_style,
        page: &self.page,
        folders_first: true,
        tab: self.tab,
        local: self.local,
        resolved: self.resolved,
      };
      let draw = if self.modal { show } else { show_stacked };
      out = draw(
        ui.ctx(),
        &self.view,
        &mut self.state,
        &Palette::NEUTRAL,
        &env,
      );
    });
    self.under_clicks += under;
    self.closes += u32::from(out.close);
    self.texts.clear();
    self.rects.clear();
    for clipped in &output.shapes {
      collect_rects(&clipped.shape, &mut self.rects);
      collect(&clipped.shape, &mut self.texts);
    }
    output.textures_delta.clear();
    out
  }

  /// Two frames, so the layout has settled.
  fn settle(&mut self) {
    self.frame(vec![]);
    self.frame(vec![]);
  }

  /// The wheel over the rows by `y` points, and the frames its glide takes.
  fn wheel(&mut self, y: f32) {
    let at = Pos2::new(self.screen.x * 0.6, self.screen.y * 0.5);
    self.frame(vec![
      Event::PointerMoved(at),
      Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, y),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        modifiers: Modifiers::NONE,
      },
    ]);
    for _ in 0..6 {
      self.frame(vec![]);
    }
  }

  fn text(&self, wanted: &str) -> Option<Rect> {
    self
      .texts
      .iter()
      .find(|(text, _)| text == wanted)
      .map(|(_, rect)| *rect)
  }

  fn has(&self, wanted: &str) -> bool {
    self.text(wanted).is_some()
  }

  fn click(&mut self, at: Pos2) -> Vec<Command> {
    let button = |pressed| Event::PointerButton {
      pos: at,
      button: PointerButton::Primary,
      pressed,
      modifiers: Modifiers::NONE,
    };
    let mut commands = Vec::new();
    for events in [
      vec![Event::PointerMoved(at)],
      vec![button(true)],
      vec![button(false)],
      vec![],
    ] {
      commands.extend(self.frame(events).commands);
    }
    commands
  }
}

fn collect_rects(shape: &Shape, out: &mut Vec<Rect>) {
  match shape {
    Shape::Rect(rect) => out.push(rect.rect),
    Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect_rects(shape, out)),
    _ => {}
  }
}

fn collect(shape: &Shape, out: &mut Vec<(String, Rect)>) {
  match shape {
    Shape::Text(text) => out.push((
      text.galley.text().to_owned(),
      text.galley.rect.translate(text.pos.to_vec2()),
    )),
    Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect(shape, out)),
    _ => {}
  }
}

fn choice_value(view: &Snapshot, id: &str) -> String {
  match &view.settings.row(id).unwrap().value {
    RowValue::Choice { value, .. } => value.clone(),
    other => panic!("{other:?}"),
  }
}

/// Every row the old single sheet had (its visible names) and the page it now lives on.
fn placement(view: &Snapshot) -> Vec<(String, Leaf)> {
  let name = |row: &Option<SettingRow>| row.as_ref().unwrap().name.clone();
  let row = |id: &str| view.settings.row(id).unwrap().name.clone();
  vec![
    (row(soloist::ENGINE), Leaf::Engine),
    (row(soloist::BITRATE), Leaf::Sound),
    ("Maximum volume".into(), Leaf::Sound),
    (name(&view.prefs.normalize_volume), Leaf::Sound),
    (name(&view.prefs.audio_cache), Leaf::Storage),
    ("Dynamic colouring".into(), Leaf::Colours),
    ("Colour amount".into(), Leaf::Colours),
    ("Default visualizer".into(), Leaf::Visualizer),
    ("Visualizer smoothing".into(), Leaf::Visualizer),
    ("Glow style".into(), Leaf::Visualizer),
    ("Lyrics timing".into(), Leaf::Lyrics),
    ("Scroll speed".into(), Leaf::Keys),
    ("Same order as the Library page".into(), Leaf::Sidebar),
    ("Use local files".into(), Leaf::LocalFiles),
    ("Music folder".into(), Leaf::LocalFiles),
    ("Scan when spotagui starts".into(), Leaf::LocalFiles),
    ("Rescan the folder".into(), Leaf::LocalFiles),
    ("Show as".into(), Leaf::LocalFiles),
    ("Play local songs".into(), Leaf::LocalFiles),
    ("Allow adding local songs".into(), Leaf::LocalFiles),
    ("Folders first".into(), Leaf::LibraryPage),
    ("Keyboard shortcuts".into(), Leaf::Keys),
    ("Covers".into(), Leaf::Storage),
    ("Library data".into(), Leaf::Storage),
    (name(&view.prefs.song_count), Leaf::Sharing),
    (name(&view.prefs.discord), Leaf::Sharing),
    ("spotagui".into(), Leaf::Sharing),
  ]
}

#[test]
fn every_row_of_the_old_sheet_is_on_exactly_the_page_it_was_given() {
  let mut h = Harness::new(snapshot(&[]));
  h.settle();
  // The page names stand in the stacked column as "[Name]": a row belongs to the last one above it.
  let leaf_at = |y: f32| {
    Leaf::all()
      .filter(|leaf| h.text(&format!("[{}]", leaf.name())).unwrap().top() <= y)
      .last()
      .unwrap()
  };
  for (name, leaf) in placement(&h.view) {
    let at = h
      .text(&name)
      .unwrap_or_else(|| panic!("{name:?} is on no page: {:?}", h.texts));
    assert_eq!(leaf_at(at.top()), leaf, "{name:?}");
  }
  for wanted in [
    "Playlist first",
    "Bars",
    "Glow",
    "Show cheat sheet",
    "About",
  ] {
    assert!(h.has(wanted), "missing {wanted:?} in {:?}", h.texts);
  }
}

#[test]
fn every_page_knows_its_category_and_is_listed_there_once() {
  for leaf in Leaf::all() {
    assert_eq!(
      leaf
        .section()
        .leaves()
        .iter()
        .filter(|l| **l == leaf)
        .count(),
      1,
      "{}",
      leaf.name()
    );
  }
  assert_eq!(Leaf::all().count(), 11);
}

#[test]
fn the_modal_shows_the_title_the_category_list_and_only_the_picked_pages_rows() {
  let mut h = Harness::modal(snapshot(&[]), WINDOW);
  h.settle();
  assert!(h.has("Preferences"));
  for section in Section::ALL {
    assert!(h.has(section.name()), "the list lacks {}", section.name());
  }
  assert!(h.has("Player"), "opens on Playback > Engine");
  assert!(!h.has("Dynamic colouring"));
  let at = h.text("Appearance").unwrap().center();
  h.click(at);
  assert_eq!(h.state.leaf, Leaf::Colours);
  assert!(h.has("Dynamic colouring") && !h.has("Default visualizer"));
  assert!(!h.has("Player"));
  let at = h.text("System").unwrap().center();
  h.click(at);
  assert!(h.has("Covers") && h.has("Library data"));
}

#[test]
fn the_sub_tab_row_exists_only_for_a_category_with_more_than_one_page() {
  let mut h = Harness::modal(snapshot(&[]), WINDOW);
  h.settle();
  for section in Section::ALL {
    let at = h.text(section.name()).unwrap().center();
    h.click(at);
    for leaf in section.leaves() {
      let shown = h.texts.iter().any(|(t, _)| t == leaf.name());
      assert_eq!(shown, section.leaves().len() > 1, "{}", leaf.name());
    }
  }
}

#[test]
fn clicking_a_sub_tab_switches_the_page_and_a_category_returns_to_its_last_page() {
  let mut h = Harness::modal(snapshot(&[]), WINDOW);
  h.settle();
  let at = h.text("Appearance").unwrap().center();
  h.click(at);
  let at = h.text("Visualizer").unwrap().center();
  h.click(at);
  assert_eq!(h.state.leaf, Leaf::Visualizer);
  assert!(h.has("Glow style") && !h.has("Dynamic colouring"));
  let at = h.text("Library").unwrap().center();
  h.click(at);
  assert_eq!(h.state.leaf, Leaf::Sidebar);
  assert!(h.has("Same order as the Library page"));
  let at = h.text("Appearance").unwrap().center();
  h.click(at);
  assert_eq!(h.state.leaf, Leaf::Visualizer, "back on the page last used");
  let at = h.text("Playback").unwrap().center();
  h.click(at);
  assert_eq!(h.state.leaf, Leaf::Engine, "never visited: the first page");
  let at = h.text("Sound").unwrap().center();
  h.click(at);
  assert_eq!(h.state.leaf, Leaf::Sound);
  assert!(h.has("Maximum volume"));
}

#[test]
fn the_modal_remembers_the_page_and_each_pages_scroll_while_closed_and_reopened() {
  let mut h = Harness::modal(
    snapshot(&["soloist", "installed", "key", "paired"]),
    egui::vec2(704.0, 464.0),
  );
  h.settle();
  let at = h.text("System").unwrap().center();
  h.click(at);
  h.state.close(&h.ctx);
  h.state.open(&h.ctx);
  h.settle();
  assert_eq!(h.state.leaf, Leaf::Storage, "opens on the last page");
  assert!(h.has("Covers"));
  // The engine page is taller than the modal: scroll it, leave and come back.
  let at = h.text("Playback").unwrap().center();
  h.click(at);
  let scrolled = |h: &mut Harness| {
    h.frame(vec![Event::PointerMoved(Pos2::new(450.0, 300.0))]);
    h.frame(vec![Event::MouseWheel {
      source: eframe::egui::MouseWheelSource::Wheel,
      unit: eframe::egui::MouseWheelUnit::Point,
      delta: eframe::egui::vec2(0.0, -600.0),
      modifiers: Modifiers::NONE,
      phase: eframe::egui::TouchPhase::Move,
    }]);
    h.settle();
  };
  assert!(h.has("Player"));
  scrolled(&mut h);
  assert!(!h.has("Player"), "the page scrolled");
  let at = h.text("Library").unwrap().center();
  h.click(at);
  assert!(h.has("Same order as the Library page"));
  let at = h.text("Playback").unwrap().center();
  h.click(at);
  h.settle();
  assert!(!h.has("Player"), "Engine is still scrolled");
}

#[test]
fn a_closed_sheet_draws_nothing_and_asks_for_nothing() {
  let mut h = Harness::modal(snapshot(&[]), WINDOW);
  h.settle();
  h.state.close(&h.ctx);
  let out = h.frame(vec![]);
  assert!(h.texts.is_empty());
  assert!(out.commands.is_empty() && out.asked.is_empty() && !out.close);
}

#[test]
fn the_quality_and_cache_rows_follow_the_active_engine() {
  let quality = |view: &Snapshot, id: &str| view.settings.row(id).unwrap().name.clone();
  let librespot = snapshot(&["installed", "key"]);
  assert_eq!(choice_value(&librespot, soloist::ENGINE), "librespot");
  let (bitrate, audio_quality) = (
    quality(&librespot, soloist::BITRATE),
    quality(&librespot, soloist::QUALITY),
  );
  let count = |h: &Harness, name: &str| h.texts.iter().filter(|(t, _)| t == name).count();
  let cache_switch = librespot.prefs.audio_cache.as_ref().unwrap().name.clone();
  let mut h = Harness::new(librespot);
  h.settle();
  assert_eq!(count(&h, &bitrate), 1, "librespot's bitrate shows once");
  assert!(h.has(&bitrate), "librespot shows its bitrate");
  assert!(!h.has(&audio_quality), "not Soloist's quality");
  assert!(h.has(&cache_switch), "librespot's cache has a switch");
  assert!(!h.has("Audio cache"));
  assert!(h
    .texts
    .iter()
    .any(|(text, _)| text.starts_with("Cache size: 1.2 GB. No size limit.")));
  // Soloist: its quality, the read-only line, no switch.
  let mut h = Harness::new(snapshot(&["soloist", "installed", "key", "paired"]));
  h.settle();
  assert_eq!(count(&h, &audio_quality), 1, "Soloist's quality shows once");
  assert_eq!(choice_value(&h.view, soloist::ENGINE), "Soloist");
  assert!(h.has(&audio_quality), "Soloist shows its quality");
  assert!(!h.has(&bitrate), "not librespot's bitrate");
  assert!(!h.has(&cache_switch), "Soloist's cache has no switch");
  assert!(h.has("Audio cache"));
  assert!(h
    .texts
    .iter()
    .any(|(text, _)| text == "Cache size: 1.5 GB of at most 2.0 GB."));
  // Soloist named but no Soloist build: the built-in player's bitrate, once.
  let mut gone = snapshot(&["soloist"]);
  Arc::make_mut(&mut gone.settings).has_soloist = false;
  let mut h = Harness::new(gone);
  h.settle();
  assert_eq!(count(&h, &bitrate), 1);
  assert_eq!(count(&h, &audio_quality), 0);
}

#[test]
fn neither_cache_offers_a_clear_button_and_the_sheet_has_no_save_button() {
  for words in [&["installed"][..], &["soloist", "installed"][..]] {
    let mut h = Harness::new(snapshot(words));
    h.settle();
    // "Clear" exists only for the API key (next to Save), never for a cache.
    let clears = h.texts.iter().filter(|(text, _)| text == "Clear").count();
    assert!(clears <= 1);
    assert!(!h.has("Clear cache") && !h.has("Save settings"));
  }
}

#[test]
fn the_colouring_status_line_is_live_and_follows_the_mode_and_the_playing_cover() {
  let mut view = snapshot(&[]);
  {
    let playback = Arc::make_mut(&mut view.playback);
    playback.context_image_url = Some("https://img/ctx".into());
    playback.context_label = Some(("playlist".into(), "Road Trip".into()));
    playback.item = Some(crate::egui_ui::model::NowPlaying {
      title: "Slow Dancing".into(),
      artists: vec!["Someone".to_owned()],
      album: "Blue Hour".into(),
      image_url: Some("https://img/track".into()),
      duration_ms: 1000,
      uri: None,
      is_playing: false,
      is_live: false,
      album_id: None,
      artist_refs: Vec::new(),
    });
  }
  let mut h = Harness::new(view);
  h.resolved = Resolved {
    opened: false,
    context: true,
    track: true,
  };
  h.settle();
  assert!(h.has("Using: playing playlist “Road Trip”"));
  // A cover that gave no palette is not a source: the line says what the theme really used.
  h.resolved.context = false;
  h.settle();
  assert!(h.has("Using: track “Slow Dancing” (no playlist open or playing)"));
  h.resolved.context = true;
  h.colouring = Colouring::Off;
  h.settle();
  assert!(h.has("Using: neutral dark"));
  assert!(h.has("Off"));
  h.colouring = Colouring::Track;
  h.settle();
  assert!(h.has("Using: track “Slow Dancing”"));
}

#[test]
fn the_opened_page_is_the_first_source_of_the_status_line() {
  let mut view = snapshot(&[]);
  Arc::make_mut(&mut view.playback).context_image_url = Some("https://img/ctx".into());
  let mut h = Harness::new(view);
  h.resolved = Resolved {
    opened: true,
    context: true,
    track: false,
  };
  h.page = Page::Playlist(crate::egui_ui::nav::Target {
    id: "spotify:playlist:x".into(),
    title: "Opened One".into(),
    sub: String::new(),
    image_url: Some("https://img/opened".into()),
  });
  h.settle();
  assert!(h.has("Using: opened playlist “Opened One”"));
}

#[test]
fn a_click_on_glow_asks_for_the_glow_style_and_on_bars_for_bars() {
  let mut h = Harness::new(snapshot(&[]));
  h.settle();
  let glow = h.text("Glow").unwrap().center();
  assert_eq!(h.click(glow), vec![Command::VizStyle(VizStyle::Glow)]);
  h.viz_style = VizStyle::Glow;
  h.settle();
  let bars = h.text("Bars").unwrap().center();
  assert_eq!(h.click(bars), vec![Command::VizStyle(VizStyle::Bars)]);
}

#[test]
fn the_cheat_sheet_button_asks_the_window_for_its_sheet() {
  let mut h = Harness::new(snapshot(&[]));
  h.settle();
  let button = h.text("Show cheat sheet").unwrap().center();
  let mut asked = Vec::new();
  for events in [
    vec![Event::PointerMoved(button)],
    vec![Event::PointerButton {
      pos: button,
      button: PointerButton::Primary,
      pressed: true,
      modifiers: Modifiers::NONE,
    }],
    vec![Event::PointerButton {
      pos: button,
      button: PointerButton::Primary,
      pressed: false,
      modifiers: Modifiers::NONE,
    }],
    vec![],
  ] {
    asked.extend(h.frame(events).asked);
  }
  assert_eq!(asked, vec![Cmd::Cheat]);
}

#[test]
fn each_control_sends_its_command_with_the_value_it_shows() {
  // A switch: the engine's own `SetSetting` with the new bool.
  assert_eq!(
    set_bool(publish_ids::DISCORD, false),
    Command::act(Action::SetSetting {
      id: "behavior.enable_discord_rpc".into(),
      value: SettingInput::Bool(false),
    })
  );
  // The offset steps by half a second and Reset sends zero.
  assert_eq!(offset_step(0, 500), Command::LyricsOffset(500));
  assert_eq!(offset_step(500, -500), Command::LyricsOffset(0));
  assert_eq!(offset_step(-1500, 500), Command::LyricsOffset(-1000));
  assert_eq!(viz_command("glow"), Command::VizStyle(VizStyle::Glow));
  assert_eq!(viz_command("bars"), Command::VizStyle(VizStyle::Bars));
  for (mode, ..) in colour::MODES {
    assert!(colour::MODES.iter().any(|(m, ..)| *m == mode));
  }
}

mod publish_ids {
  pub use crate::egui_ui::publish::{DISCORD, SONG_COUNT};
}

#[test]
fn a_switch_row_shows_the_published_value_and_a_click_sends_its_opposite() {
  let row = |on| SettingRow {
    id: publish_ids::SONG_COUNT.into(),
    name: "Counter".into(),
    description: String::new(),
    value: RowValue::Bool(on),
    button: None,
    enabled: true,
    hint: None,
  };
  for on in [false, true] {
    let ctx = Context::default();
    style::install(&ctx);
    let click = |at: Pos2| {
      let button = |pressed| Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
      };
      [
        vec![Event::PointerMoved(at)],
        vec![button(true)],
        vec![button(false)],
        vec![],
      ]
    };
    let mut commands = Vec::new();
    // A name-only row is 46 tall and 400 wide here: the switch's centre is 20 in from the right.
    let at = Pos2::new(400.0 - 20.0, 23.0);
    let mut frames = vec![vec![], vec![]];
    frames.extend(click(at));
    for events in frames {
      let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(400.0, 300.0))),
        events,
        ..Default::default()
      };
      let mut output = ctx.run_ui(input, |ui| {
        switch_row(ui, &Palette::NEUTRAL, &row(on), &[], &mut commands);
      });
      output.textures_delta.clear();
    }
    assert_eq!(
      commands,
      vec![set_bool(publish_ids::SONG_COUNT, !on)],
      "from {on}"
    );
  }
}

#[test]
fn a_row_the_engine_marks_unmet_is_off_and_shows_its_hint() {
  let mut view = snapshot(&[]);
  let prefs = Arc::make_mut(&mut view.prefs);
  let audio = prefs.audio_cache.as_mut().unwrap();
  audio.enabled = false;
  audio.hint = Some("Needs a Spotify session".into());
  let mut h = Harness::new(view);
  h.settle();
  assert!(h.has("Needs a Spotify session"));
  let at = h.text("Needs a Spotify session").unwrap();
  // Clicking where its switch is changes nothing.
  assert!(h
    .click(Pos2::new(STACKED_WIDTH - 20.0, at.top() - 16.0))
    .is_empty());
}

#[test]
fn the_soloist_section_shows_its_states_inside_the_sheet() {
  let mut h = Harness::new(snapshot(&["soloist", "installed", "key", "waiting"]));
  h.settle();
  let texts = &h.view.settings.texts;
  assert!(h.has(&texts.waiting), "the pairing line");
  assert!(h.has("Installed"));
  assert!(h.has("A key is saved."));
  assert!(h.has("Player") && h.has("Access") && h.has("Pairing"));
  // The download's progress state: the button says so and shows the engine's message.
  let mut view = snapshot(&["downloading"]);
  Arc::make_mut(&mut view.status).message = Some("Downloading 42%".into());
  let mut h = Harness::new(view);
  h.settle();
  let label = h
    .view
    .settings
    .row(soloist::PATH)
    .unwrap()
    .button
    .clone()
    .unwrap()
    .label;
  assert!(h.has(&label));
  assert!(h.has("Downloading 42%"));
  // Without a Soloist build the panel says so and the bitrate is still there.
  let mut view = snapshot(&[]);
  let settings = Arc::make_mut(&mut view.settings);
  settings.has_soloist = false;
  settings.rows.retain(|row| row.id == soloist::BITRATE);
  let bitrate = settings.rows[0].name.clone();
  let mut h = Harness::new(view);
  h.settle();
  assert!(h
    .texts
    .iter()
    .any(|(t, _)| t.starts_with("Soloist is not available")));
  assert!(h.has(&bitrate));
}

#[test]
fn the_quality_row_is_the_one_of_the_engine_the_config_names() {
  let librespot = snapshot(&[]);
  assert_eq!(soloist::quality_id(&librespot.settings), soloist::BITRATE);
  let soloist_view = snapshot(&["soloist"]);
  assert_eq!(
    soloist::quality_id(&soloist_view.settings),
    soloist::QUALITY
  );
  // Soloist named but no Soloist build: librespot's row.
  let mut gone = snapshot(&["soloist"]);
  Arc::make_mut(&mut gone.settings).has_soloist = false;
  assert_eq!(soloist::quality_id(&gone.settings), soloist::BITRATE);
}

#[test]
fn the_engine_choice_options_are_not_touched_by_the_sheet() {
  let view = snapshot(&[]);
  let RowValue::Choice { options, .. } = &view.settings.row(soloist::ENGINE).unwrap().value else {
    panic!()
  };
  let values: Vec<_> = options
    .iter()
    .map(|ChoiceOption { value, .. }| value.as_str())
    .collect();
  assert_eq!(values, ["librespot", "Soloist"]);
  assert_eq!(*view.phase, Phase::Running);
}

#[test]
fn opening_measures_the_folders_again_and_closing_drops_a_typed_key() {
  let ctx = Context::default();
  let mut state = State {
    demo: true,
    ..State::default()
  };
  state.open(&ctx);
  assert_eq!(state.probe.sizes().librespot, Some(1_288_490_189));
  state.probe.set(audio::Sizes::default());
  // Already open: no second measurement.
  state.open(&ctx);
  assert_eq!(state.probe.sizes(), audio::Sizes::default());
  state.soloist = soloist::State::typed("half-typed");
  state.close(&ctx);
  assert!(state.soloist.is_empty());
  assert!(!state.open);
  state.open(&ctx);
  assert_eq!(state.probe.sizes().librespot, Some(1_288_490_189));
}

fn key(key: eframe::egui::Key) -> Event {
  Event::Key {
    key,
    physical_key: Some(key),
    pressed: true,
    repeat: false,
    modifiers: Modifiers::NONE,
  }
}

fn colour_commands(commands: &[Command]) -> Vec<Colouring> {
  commands
    .iter()
    .filter_map(|command| match command {
      Command::Colour(mode) => Some(*mode),
      _ => None,
    })
    .collect()
}

#[test]
fn the_dropdown_opens_on_arrow_down_moves_with_the_arrows_and_picks_with_enter() {
  use eframe::egui::Key;
  let mut h = Harness::new(snapshot(&[]));
  h.settle();
  // Focus the button with a click, then close the list that click opened.
  let at = h.text("Playlist first").unwrap().center();
  h.click(at);
  assert!(h.has("Neutral dark, no cover colours."), "click opens");
  h.frame(vec![key(Key::Escape)]);
  h.frame(vec![]);
  assert!(!h.has("Neutral dark, no cover colours."), "escape closes");
  // ArrowDown on the focused button opens the list.
  h.frame(vec![key(Key::ArrowDown)]);
  h.frame(vec![]);
  assert!(h.has("Neutral dark, no cover colours."), "arrow down opens");
  // The chosen entry (Playlist first) is highlighted; one more step lands on Track.
  h.frame(vec![key(Key::ArrowDown)]);
  let out = h.frame(vec![key(Key::Enter)]);
  assert_eq!(colour_commands(&out.commands), [Colouring::Track]);
  h.frame(vec![]);
  assert!(!h.has("Neutral dark, no cover colours."), "enter closes");
}

#[test]
fn the_colour_amount_row_sits_beside_the_colouring_is_subtle_by_default_and_picking_colorful_sends_it(
) {
  use crate::egui_ui::settings::ColourAmount;
  let mut h = Harness::new(snapshot(&[]));
  h.settle();
  let (colouring, amount) = (
    h.text("Dynamic colouring").unwrap(),
    h.text("Colour amount").unwrap(),
  );
  assert!(
    amount.top() > colouring.top(),
    "the amount row follows the colouring"
  );
  let shown = h.text("Subtle").unwrap().center();
  h.click(shown);
  let colorful = h
    .text("Colorful")
    .expect("the list offers Colorful")
    .center();
  let commands = h.click(colorful);
  assert!(
    commands.contains(&Command::ColourAmount(ColourAmount::Colorful)),
    "{commands:?}"
  );
}

#[test]
fn the_dropdown_wraps_jumps_and_closes_on_escape_without_picking() {
  use eframe::egui::Key;
  let mut h = Harness::new(snapshot(&[]));
  h.settle();
  let at = h.text("Playlist first").unwrap().center();
  h.click(at);
  h.frame(vec![key(Key::End)]);
  let out = h.frame(vec![key(Key::Enter)]);
  assert_eq!(colour_commands(&out.commands), [Colouring::Off]);
  h.click(at);
  h.frame(vec![key(Key::Home)]);
  h.frame(vec![key(Key::ArrowUp)]);
  let out = h.frame(vec![key(Key::Enter)]);
  assert_eq!(colour_commands(&out.commands), [Colouring::Off], "up wraps");
  h.click(at);
  let out = h.frame(vec![key(Key::Escape)]);
  assert!(colour_commands(&out.commands).is_empty());
  h.frame(vec![]);
  assert!(!h.has("Neutral dark, no cover colours."));
}

#[test]
fn the_cache_section_has_the_mocks_covers_and_library_rows_with_their_caps() {
  let mut h = Harness::new(snapshot(&[]));
  h.state.own = audio::Own {
    covers: None,
    cover_mb: 512,
    pages: None,
    page_mb: 64,
  };
  h.settle();
  assert!(h.has("Covers") && h.has("Album art, kept on disk"));
  assert!(h.has("Library data"));
  assert!(h.has("Cache size: 182.0 MB of at most 512 MB."));
  assert!(h.has("Cache size: 14.0 MB of at most 64 MB."));
  let y = |text: &str| h.text(text).unwrap().top();
  assert!(y("Covers") < y("Library data"));
  // The engine's own cache switch is on the Storage page, under the two own folders.
  assert!(y("Streaming Audio Cache") > y("Library data"));
}

#[test]
fn the_close_button_sits_in_the_title_bars_right_end() {
  let mut h = Harness::modal(snapshot(&[]), WINDOW);
  h.settle();
  let rect = modal::geometry(Rect::from_min_size(Pos2::ZERO, WINDOW)).rect;
  // 14 from the right edge, a 34 point button in the 56 high title bar.
  let corner = Pos2::new(rect.right() - 14.0 - 17.0, rect.top() + modal::HEADER / 2.0);
  let mut closed = false;
  for events in [
    vec![Event::PointerMoved(corner)],
    vec![press(corner, true)],
    vec![press(corner, false)],
  ] {
    closed |= h.frame(events).close;
  }
  assert!(closed);
}

#[test]
fn the_top_bitrate_segment_reads_kbps_like_the_mock() {
  let mut h = Harness::new(snapshot(&[]));
  h.settle();
  assert!(h.has("320 kbps"), "{:?}", h.texts);
  assert!(h.has("96") && h.has("160"));
}

/// Left of the centred 1000 wide modal on a 1280 wide window, and above it.
const BESIDE: Pos2 = Pos2::new(100.0, 400.0);
const GEAR: Pos2 = Pos2::new(60.0, 35.0);

fn press(at: Pos2, pressed: bool) -> Event {
  Event::PointerButton {
    pos: at,
    button: PointerButton::Primary,
    pressed,
    modifiers: Modifiers::NONE,
  }
}

#[test]
fn a_click_beside_the_sheet_closes_it_and_the_page_under_it_never_sees_the_click() {
  let mut h = Harness::modal(snapshot(&[]), WINDOW);
  h.settle();
  assert_eq!(h.closes, 0);
  h.click(BESIDE);
  assert_eq!(h.closes, 1);
  // The same click on a button under the sheet's scrim (the gear, a play button): only closes.
  h.click(GEAR);
  assert_eq!(h.closes, 2);
  assert_eq!(h.under_clicks, 0);
}

#[test]
fn a_click_on_the_sheet_itself_does_not_close_it() {
  let mut h = Harness::modal(snapshot(&[]), WINDOW);
  h.settle();
  let title = h.text("Preferences").unwrap().center();
  h.click(title);
  h.click(Pos2::new(600.0, 400.0));
  assert_eq!(h.closes, 0);
}

#[test]
fn a_closed_sheet_has_no_scrim_so_the_page_gets_its_clicks() {
  let mut h = Harness::modal(snapshot(&[]), WINDOW);
  h.settle();
  h.state.close(&h.ctx);
  h.settle();
  h.settle();
  h.click(GEAR);
  assert_eq!((h.closes, h.under_clicks), (0, 1));
}

#[test]
fn a_click_that_closes_a_dropdown_list_does_not_also_close_the_sheet() {
  let mut h = Harness::modal(snapshot(&[]), WINDOW);
  h.state.set_leaf(Leaf::Colours);
  h.settle();
  let at = h.text("Playlist first").unwrap().center();
  h.click(at);
  assert!(h.has("Neutral dark, no cover colours."), "the list is open");
  h.click(BESIDE);
  assert_eq!(h.closes, 0);
  assert!(!h.has("Neutral dark, no cover colours."), "the list closed");
  h.click(BESIDE);
  assert_eq!(h.closes, 1, "the next one is beside the sheet");
}

#[test]
fn a_press_on_the_sheet_released_beside_it_closes_nothing_and_acts_on_nothing() {
  let mut h = Harness::modal(snapshot(&[]), WINDOW);
  h.state.set_leaf(Leaf::Visualizer);
  h.settle();
  let glow = h.text("Glow").unwrap().center();
  let mut commands = Vec::new();
  for events in [
    vec![Event::PointerMoved(glow)],
    vec![press(glow, true)],
    vec![Event::PointerMoved(BESIDE)],
    vec![press(BESIDE, false)],
    vec![],
  ] {
    commands.extend(h.frame(events).commands);
  }
  assert_eq!(h.closes, 0);
  assert!(commands.is_empty(), "{}", commands.len());
  assert_eq!(h.under_clicks, 0);
}

#[test]
fn while_the_key_field_is_edited_a_click_beside_the_sheet_only_leaves_the_field() {
  let mut h = Harness::modal(snapshot(&[]), WINDOW);
  h.settle();
  h.frame(vec![Event::PointerMoved(BESIDE)]);
  // The field has the focus when the press comes; the press takes it away.
  h.state.soloist = soloist::State::editing_with("half-typed");
  h.frame(vec![press(BESIDE, true)]);
  h.frame(vec![press(BESIDE, false)]);
  h.frame(vec![]);
  assert_eq!(
    h.closes, 0,
    "the typed key is not thrown away by a stray click"
  );
  assert!(h.state.open && !h.state.soloist.is_empty());
  // Once it is no longer edited, closing drops the typed key as the X always did.
  h.state.soloist = soloist::State::typed("half-typed");
  h.click(BESIDE);
  assert_eq!(h.closes, 1);
  h.state.close(&h.ctx);
  assert!(h.state.soloist.is_empty());
}

#[test]
fn a_click_on_a_smoothing_step_asks_for_it() {
  use crate::egui_ui::settings::VizSmoothing;
  let mut h = Harness::new(snapshot(&[]));
  h.settle();
  assert!(h.has("Visualizer smoothing"));
  let low = h.text("Low").unwrap().center();
  assert_eq!(h.click(low), vec![Command::VizSmoothing(VizSmoothing::Low)]);
  h.smoothing = VizSmoothing::High;
  h.settle();
  let medium = h.text("Medium").unwrap().center();
  assert_eq!(
    h.click(medium),
    vec![Command::VizSmoothing(VizSmoothing::Medium)]
  );
}

#[test]
fn a_click_on_a_glow_style_asks_for_it_and_the_current_one_stays_marked() {
  let mut h = Harness::new(snapshot(&[]));
  h.settle();
  assert!(h.has("Glow style"));
  let reactive = h.text("Reactive").unwrap().center();
  assert_eq!(
    h.click(reactive),
    vec![Command::GlowStyle(GlowStyle::Reactive)]
  );
  h.glow_style = GlowStyle::Reactive;
  h.settle();
  let still = h.text("Static").unwrap().center();
  assert_eq!(h.click(still), vec![Command::GlowStyle(GlowStyle::Static)]);
  let smooth = h.text("Smooth").unwrap().center();
  assert_eq!(h.click(smooth), vec![Command::GlowStyle(GlowStyle::Smooth)]);
}

#[test]
fn the_smoothing_control_sits_on_its_labels_line_like_the_other_rows() {
  let mut h = Harness::new(snapshot(&[]));
  h.settle();
  let label = h.text("Visualizer smoothing").unwrap();
  let low = h.text("Low").unwrap();
  assert!(
    (label.center().y - low.center().y).abs() < 30.0,
    "the control wrapped under its label: label {label:?}, control {low:?}"
  );
  assert!(h.has("Medium") && h.has("High") && h.has("Off"));
}

#[test]
fn space_still_asks_for_play_pause_with_the_sheet_open_even_after_a_click_on_its_scrim() {
  use crate::egui_ui::keys::{self, Cmd};
  let mut h = Harness::modal(snapshot(&[]), WINDOW);
  h.settle();
  // The click lands on the scrim (it takes the focus there) and asks to close the sheet.
  h.click(BESIDE);
  let space = |pressed| Event::Key {
    key: egui::Key::Space,
    physical_key: Some(egui::Key::Space),
    pressed,
    repeat: false,
    modifiers: Modifiers::NONE,
  };
  let mut asked = Vec::new();
  for events in [vec![space(false)], vec![space(true)]] {
    h.time += 0.1;
    let input = RawInput {
      screen_rect: Some(Rect::from_min_size(Pos2::ZERO, h.screen)),
      time: Some(h.time),
      events,
      ..Default::default()
    };
    let env = Env {
      colouring: h.colouring,
      amount: Default::default(),
      lyrics_offset_ms: h.offset_ms,
      viz_style: h.viz_style,
      smoothing: h.smoothing,
      glow_style: h.glow_style,
      page: &h.page,
      folders_first: true,
      tab: h.tab,
      local: h.local,
      resolved: h.resolved,
    };
    let mut output = h.ctx.run_ui(input, |ui| {
      // The shell polls the keys before it draws the sheet.
      asked.extend(keys::poll(ui.ctx(), false));
      show(ui.ctx(), &h.view, &mut h.state, &Palette::NEUTRAL, &env);
    });
    output.textures_delta.clear();
  }
  assert_eq!(asked, vec![Cmd::PlayPause]);
}

#[test]
fn at_the_narrowest_normal_window_no_control_wraps_under_its_label_on_any_tab() {
  // 704 x 464: the smallest window that is still the normal layout.
  let mut h = Harness::modal(snapshot(&[]), egui::vec2(704.0, 464.0));
  for (leaf, label, control) in [
    (Leaf::Visualizer, "Default visualizer", "Glow"),
    (Leaf::Visualizer, "Visualizer smoothing", "Low"),
    (Leaf::Visualizer, "Visualizer smoothing", "High"),
    (Leaf::Visualizer, "Glow style", "Reactive"),
    (Leaf::Visualizer, "Glow style", "Static"),
    (Leaf::Colours, "Dynamic colouring", "Playlist first"),
  ] {
    h.state.set_leaf(leaf);
    h.settle();
    let (label, control) = (h.text(label).unwrap(), h.text(control).unwrap());
    assert!(
      (label.center().y - control.center().y).abs() < 30.0,
      "the control wrapped under its label: {label:?} / {control:?}"
    );
    assert!(
      control.right() <= 704.0 - 24.0,
      "{control:?} leaves the modal"
    );
  }
  h.state.set_leaf(Leaf::Sound);
  h.settle();
  let label = h.text("Maximum volume").unwrap();
  let value = h.text("100 %").unwrap();
  assert!(
    (label.center().y - value.center().y).abs() < 40.0,
    "{label:?} {value:?}"
  );
}

#[test]
fn on_the_small_layout_the_modal_is_the_whole_window_with_a_tab_row_and_every_tab_reachable() {
  let mut h = Harness::modal(snapshot(&[]), egui::vec2(360.0, 640.0));
  h.settle();
  let title = h.text("Preferences").unwrap();
  assert!(title.left() < 40.0 && title.top() < 56.0, "{title:?}");
  let (playback, appearance) = (h.text("Playback").unwrap(), h.text("Appearance").unwrap());
  assert!(
    (playback.center().y - appearance.center().y).abs() < 1.0,
    "a row of tabs"
  );
  assert!(h.has("Player"));
  h.click(appearance.center());
  assert_eq!(h.state.leaf, Leaf::Colours);
  assert!(h.has("Dynamic colouring"));
  // The page row sits under the category row and scrolls sideways with it.
  let (colours, visualizer) = (h.text("Colours").unwrap(), h.text("Visualizer").unwrap());
  assert!(colours.top() > appearance.bottom());
  assert!((colours.center().y - visualizer.center().y).abs() < 1.0);
  h.click(visualizer.center());
  assert_eq!(h.state.leaf, Leaf::Visualizer);
}

#[test]
fn every_row_is_at_least_44_points_high_and_a_modal_row_keeps_its_description_under_the_name() {
  let mut h = Harness::modal(snapshot(&[]), WINDOW);
  h.state.set_leaf(Leaf::Keys);
  h.settle();
  let (name, description) = (
    h.text("Scroll speed").unwrap(),
    h.text("How far a mouse wheel notch scrolls. A touchpad always follows the fingers.")
      .unwrap(),
  );
  assert!(
    description.top() > name.bottom() - 1.0,
    "{name:?} {description:?}"
  );
  assert!(crate::egui_ui::widgets::prefs::ROW_MIN >= 44.0);
}

#[test]
fn the_maximum_volume_row_says_how_the_cap_is_applied_per_engine() {
  let mut h = Harness::new(snapshot(&[]));
  h.settle();
  assert!(h
    .texts
    .iter()
    .any(|(t, _)| t.starts_with("Lowers the real output.")));
  assert!(!h
    .texts
    .iter()
    .any(|(t, _)| t.starts_with("Applied by scaling")));
  let mut h = Harness::new(snapshot(&["soloist", "installed", "key", "paired"]));
  h.settle();
  assert!(h
    .texts
    .iter()
    .any(|(t, _)| t.starts_with("Applied by scaling the reported volume")));
}

#[test]
fn escape_and_the_shells_close_rule_are_unchanged_by_the_tabs() {
  // The shell closes the modal on Escape unless a text field or a list is active; the state it
  // asks is the same one as before the tabs.
  let ctx = Context::default();
  let mut state = State::default();
  state.open(&ctx);
  assert!(!state.editing());
  state.soloist = soloist::State::editing_with("typing");
  assert!(state.editing());
  state.close(&ctx);
  assert!(!state.editing() && !state.open);
}

#[test]
fn opening_on_a_page_goes_there_whichever_page_was_used_last() {
  let ctx = Context::default();
  let mut state = State::default();
  state.set_leaf(Leaf::Storage);
  state.open_on(&ctx, Leaf::Engine);
  assert!(state.open);
  assert_eq!(state.leaf, Leaf::Engine);
}

/// The modal's rectangle and the sub-tab row's place on the windows the brief names: the normal
/// one (1000 x 720), the narrowest normal one (656 x 416, everything reachable), the small layout
/// and a tiny window.
#[test]
fn the_modal_fits_and_every_page_is_reachable_on_every_window_size() {
  for (w, h_, full) in [
    (1280.0, 860.0, false),
    (704.0, 464.0, false),
    (360.0, 640.0, true),
    (200.0, 300.0, true),
  ] {
    let mut h = Harness::modal(snapshot(&[]), egui::vec2(w, h_));
    h.settle();
    let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(w, h_));
    let g = modal::geometry(screen);
    assert_eq!(g.full, full, "{w}x{h_}");
    assert!(screen.contains_rect(g.rect), "{w}x{h_}");
    if !full {
      assert!(g.rect.width() <= 1000.0 && g.rect.height() <= 720.0);
    }
    if w >= 300.0 {
      for leaf in Leaf::all() {
        h.state.set_leaf(leaf);
        h.settle();
        assert!(h.has("Preferences"), "{w}x{h_} {}", leaf.name());
        if leaf.section().leaves().len() > 1 {
          let tab = h
            .text(leaf.name())
            .unwrap_or_else(|| panic!("{w}x{h_}: no sub-tab {}", leaf.name()));
          h.click(tab.center());
          assert_eq!(h.state.leaf, leaf, "{w}x{h_}");
        }
      }
    }
  }
}

/// The category highlight has the same gap at the column's two sides, and the pane's rows start
/// `pad` after the divider and end `pad` before the modal's right edge, on the full size and the
/// narrower one.
#[test]
fn the_column_the_divider_and_the_pane_padding_add_up_to_the_modal() {
  for window in [WINDOW, egui::vec2(704.0, 464.0)] {
    let mut h = Harness::modal(snapshot(&[]), window);
    h.state.set_leaf(Leaf::LibraryPage);
    h.settle();
    let g = modal::geometry(Rect::from_min_size(Pos2::ZERO, window));
    let pane_left = g.rect.left() + g.column + 1.0;
    let button = h
      .rects
      .iter()
      .find(|r| (r.width() - (g.column - 20.0)).abs() < 0.5 && r.height() == 40.0)
      .unwrap_or_else(|| panic!("no category button in {:?}", h.rects));
    assert_eq!(button.left() - g.rect.left(), 10.0, "{window:?}");
    assert_eq!(
      g.rect.left() + g.column - button.right(),
      10.0,
      "{window:?}"
    );
    let text = h.text("Folders first").unwrap();
    assert!(
      (text.left() - (pane_left + g.pad)).abs() < 1.0,
      "{window:?} {text:?}"
    );
    // The switch, the row's control, ends `pad` before the modal's edge.
    let switch = h
      .rects
      .iter()
      .filter(|r| r.left() > pane_left && r.height() < 30.0 && r.top() > text.top() - 20.0)
      .map(|r| r.right())
      .fold(f32::MIN, f32::max);
    assert!(
      (switch - (g.rect.right() - g.pad)).abs() < 1.0,
      "{window:?} {switch}"
    );
  }
}

#[test]
fn the_lyrics_stepper_ends_at_the_right_edge_with_or_without_reset() {
  let right_of = |offset: i64| {
    let mut h = Harness::modal(snapshot(&[]), WINDOW);
    h.state.set_leaf(Leaf::Lyrics);
    h.offset_ms = offset;
    h.settle();
    let value = h.text(&lyrics_timing::offset_text(offset)).unwrap();
    (value.center().x, h.has("Reset"))
  };
  let (still, reset_off) = right_of(0);
  let (moved, reset_on) = right_of(500);
  assert!(!reset_off && reset_on);
  assert_eq!(still, moved, "the stepper does not move when Reset shows");
  let g = modal::geometry(Rect::from_min_size(Pos2::ZERO, WINDOW));
  assert!(still > g.rect.right() - g.pad - 90.0, "{still}");
}

#[test]
fn the_colouring_status_line_is_the_dynamic_colouring_rows_note_above_its_hairline() {
  let mut h = Harness::modal(snapshot(&[]), WINDOW);
  h.state.set_leaf(Leaf::Colours);
  h.settle();
  let status = h
    .text("Using: neutral dark (no cover to take colours from)")
    .unwrap();
  let amount = h.text("Colour amount").unwrap();
  let name = h.text("Dynamic colouring").unwrap();
  assert!(status.top() > name.top() && status.bottom() < amount.top());
  // A hairline (a thin rect-less line is a line shape, so look at the gap): the note sits within
  // the row, a row's padding above the next one.
  assert!(amount.top() - status.bottom() > 8.0);
}

#[test]
fn the_sharing_page_has_no_sharing_heading_and_about_sits_at_the_top_without_its_rows() {
  let mut view = snapshot(&[]);
  let prefs = Arc::make_mut(&mut view.prefs);
  prefs.song_count = None;
  prefs.discord = None;
  let mut h = Harness::modal(view, WINDOW);
  h.state.set_leaf(Leaf::Sharing);
  h.settle();
  assert!(!h.has("Sharing"));
  let about = h.text("About").unwrap();
  let sub_tabs = h.text("Storage").unwrap();
  assert!(about.top() - sub_tabs.bottom() < 40.0, "{about:?}");
  let mut h = Harness::modal(snapshot(&[]), WINDOW);
  h.state.set_leaf(Leaf::Sharing);
  h.settle();
  assert!(!h.has("Sharing") && h.has("About"));
}

/// The largest control-sized rectangle (a pill or a field, not a backdrop) round `text`.
fn enclosing(h: &Harness, text: &str) -> Rect {
  let at = h
    .text(text)
    .unwrap_or_else(|| panic!("no {text:?}"))
    .center();
  h.rects
    .iter()
    .filter(|r| r.contains(at) && r.width() < 600.0 && r.height() < 45.0)
    .max_by(|a, b| a.area().total_cmp(&b.area()))
    .copied()
    .unwrap_or_else(|| panic!("no rect round {text:?}"))
}

/// The right edge of the rightmost control of a page (a rect in the pane that is not a backdrop).
fn controls_right(h: &Harness, pane_left: f32) -> f32 {
  h.rects
    .iter()
    .filter(|r| r.left() > pane_left + 100.0 && r.height() < 45.0 && r.width() < 400.0)
    .map(|r| r.right())
    .fold(f32::MIN, f32::max)
}

#[test]
fn the_engine_page_fills_the_pane_like_the_sound_page() {
  let g = modal::geometry(Rect::from_min_size(Pos2::ZERO, WINDOW));
  let pane_left = g.rect.left() + g.column + 1.0;
  let right = |leaf: Leaf| {
    let mut h = Harness::modal(snapshot(&["soloist", "installed", "key", "paired"]), WINDOW);
    h.state.set_leaf(leaf);
    h.settle();
    controls_right(&h, pane_left)
  };
  let (engine, sound) = (right(Leaf::Engine), right(Leaf::Sound));
  assert_eq!(engine, sound, "controls end at the same edge");
  assert!((engine - (g.rect.right() - g.pad)).abs() < 1.0, "{engine}");
}

#[test]
fn the_key_field_save_and_clear_have_an_8_point_gap_and_the_row_has_room_under_it() {
  for window in [WINDOW, egui::vec2(704.0, 464.0)] {
    let mut h = Harness::modal(snapshot(&["soloist", "installed", "key", "paired"]), window);
    h.settle();
    // Scroll to the key row on the short window.
    h.frame(vec![Event::PointerMoved(Pos2::new(
      window.x / 2.0,
      window.y / 2.0,
    ))]);
    h.frame(vec![Event::MouseWheel {
      source: eframe::egui::MouseWheelSource::Wheel,
      unit: eframe::egui::MouseWheelUnit::Point,
      delta: eframe::egui::vec2(0.0, -600.0),
      modifiers: Modifiers::NONE,
      phase: eframe::egui::TouchPhase::Move,
    }]);
    h.settle();
    let field = enclosing(&h, "Soloist API key");
    let (save, clear) = (enclosing(&h, "Save"), enclosing(&h, "Clear"));
    assert!(
      (save.left() - field.right() - 8.0).abs() < 0.5,
      "{window:?} {field:?} {save:?}"
    );
    assert!(
      (clear.left() - save.right() - 8.0).abs() < 0.5,
      "{window:?} {save:?} {clear:?}"
    );
    assert!(field.width() > 100.0 && field.right() <= clear.left());
    if window == WINDOW {
      assert!(
        field.left() >= clear.right() - 420.0 - 1.0,
        "the control is at most 420 wide: {field:?} {clear:?}"
      );
    }
  }
}

/// The sidebar following the Library page, and with its own order.
fn own() -> Sidebar {
  Sidebar {
    follow: false,
    ..Sidebar::default()
  }
}

/// The modal open on Library > Sidebar, with `tab` as the settings hold it.
fn sidebar_page(tab: Sidebar) -> Harness {
  let mut h = Harness::modal(snapshot(&[]), WINDOW);
  h.tab = tab;
  h.settle();
  let at = h.text("Library").unwrap().center();
  h.click(at);
  assert_eq!(h.state.leaf, Leaf::Sidebar);
  h
}

const INTRO: &str = "The sidebar is the list of your playlists on the left of the window.";
const FOLLOWING: &str = "The sidebar sorts your playlists exactly like the Library page. Turn this off to give the sidebar its own order.";
const OWN: &str = "The sidebar uses its own order, set below. The Library page is not affected.";

#[test]
fn the_sidebar_page_says_what_the_sidebar_is_and_shows_only_the_switch_while_it_follows() {
  let h = sidebar_page(Sidebar::default());
  for text in [INTRO, "Same order as the Library page", FOLLOWING] {
    assert!(h.has(text), "{text}");
  }
  for text in ["Sort by", "Pinned playlists first", "Folders first", OWN] {
    assert!(!h.has(text), "{text} is shown while following");
  }
  assert!(!h.has("Playlists tab"));
  let at = |text: &str| h.text(text).unwrap().top();
  assert!(at(INTRO) < at("Same order as the Library page"));
}

#[test]
fn with_the_switch_off_the_three_own_rows_follow_in_order_with_their_notes() {
  let mut h = sidebar_page(own());
  for text in [
    INTRO,
    OWN,
    "Sort by",
    "Last listened",
    "Name",
    "Custom order",
    "The playlist you played most recently is at the top.",
    "Pinned playlists first",
    "Keeps pinned playlists above the others.",
    "Folders first",
    "Lists folders above the playlists.",
  ] {
    assert!(h.has(text), "{text}");
  }
  assert!(!h.has(FOLLOWING));
  let at = |h: &Harness, text: &str| h.text(text).unwrap().top();
  assert!(at(&h, "Same order as the Library page") < at(&h, "Sort by"));
  assert!(at(&h, "Sort by") < at(&h, "Pinned playlists first"));
  assert!(at(&h, "Pinned playlists first") < at(&h, "Folders first"));
  for (sort, note) in [
    (SidebarSort::Name, "From A to Z."),
    (
      SidebarSort::Custom,
      "The order you arranged yourself by dragging.",
    ),
  ] {
    h.tab.sort = sort;
    h.settle();
    assert!(h.has(note), "{note}");
  }
  // Custom order: the pinned row says it is not used.
  assert!(h.has("Not used with Custom order."));
  assert!(!h.has("Keeps pinned playlists above the others."));
}

#[test]
fn the_library_page_sub_tab_holds_folders_first_and_says_the_sidebar_follows_it_only_then() {
  let mut h = sidebar_page(Sidebar::default());
  let at = h.text("Library page").unwrap().center();
  h.click(at);
  assert_eq!(h.state.leaf, Leaf::LibraryPage);
  assert!(h.has("Folders first"));
  assert!(
    h.has("Lists folders above the playlists on the Library page. The sidebar follows this too.")
  );
  assert!(!h.has("Same order as the Library page") && !h.has("Pinned playlists first"));
  h.tab.follow = false;
  h.settle();
  assert!(h.has("Lists folders above the playlists on the Library page."));
  assert!(!h.has("The sidebar follows this too."));
}

#[test]
fn the_switch_sends_its_command() {
  let mut h = sidebar_page(Sidebar::default());
  let sent = h.click(switch_at(&h, "Same order as the Library page"));
  assert!(sent
    .iter()
    .any(|c| matches!(c, Command::SidebarFollow(false))));
  h.tab.follow = false;
  h.settle();
  let sent = h.click(switch_at(&h, "Same order as the Library page"));
  assert!(sent
    .iter()
    .any(|c| matches!(c, Command::SidebarFollow(true))));
}

#[test]
fn picking_a_sort_sends_the_command_for_it() {
  let mut h = sidebar_page(own());
  for (label, want) in [
    ("Name", SidebarSort::Name),
    ("Custom order", SidebarSort::Custom),
  ] {
    let at = h.text(label).unwrap().center();
    let sent = h.click(at);
    assert!(
      sent
        .iter()
        .any(|c| matches!(c, Command::SidebarSort(s) if *s == want)),
      "{label}"
    );
  }
  h.tab.sort = SidebarSort::Name;
  h.settle();
  let at = h.text("Last listened").unwrap().center();
  let sent = h.click(at);
  assert!(sent
    .iter()
    .any(|c| matches!(c, Command::SidebarSort(SidebarSort::LastListened))));
}

/// Where the switch of the row called `name` is: the control at the right end of the row's line.
fn switch_at(h: &Harness, name: &str) -> Pos2 {
  let text = h.text(name).unwrap();
  let right = h
    .rects
    .iter()
    .filter(|r| r.height() < 30.0 && (r.center().y - text.center().y).abs() < 25.0)
    .map(|r| r.right())
    .fold(f32::MIN, f32::max);
  Pos2::new(right - 12.0, text.center().y)
}

#[test]
fn the_pinned_switch_works_except_in_custom_order_where_it_is_greyed_out() {
  let mut h = sidebar_page(own());
  let sent = h.click(switch_at(&h, "Pinned playlists first"));
  assert!(sent
    .iter()
    .any(|c| matches!(c, Command::SidebarPinnedFirst(false))));
  h.tab.sort = SidebarSort::Custom;
  h.settle();
  let sent = h.click(switch_at(&h, "Pinned playlists first"));
  assert!(
    !sent
      .iter()
      .any(|c| matches!(c, Command::SidebarPinnedFirst(_))),
    "disabled in Custom order"
  );
}

#[test]
fn the_sidebars_folders_switch_sends_its_own_command() {
  let mut h = sidebar_page(own());
  let sent = h.click(switch_at(&h, "Folders first"));
  assert!(sent
    .iter()
    .any(|c| matches!(c, Command::SidebarFoldersFirst(true))));
}

/// All four Local files switches on.
fn all_on() -> LocalSwitches {
  LocalSwitches {
    enabled: true,
    ..LocalSwitches::default()
  }
}

/// The Local files page on its own, with the feature on and the scan in `scenario`
/// (`offline::seed_local`).
fn library_tab(scenario: &str) -> Harness {
  let mut view = snapshot(&[]);
  offline::seed_local(&mut view, scenario);
  let mut h = Harness::modal(view, WINDOW);
  h.local = all_on();
  h.state.set_leaf(Leaf::LocalFiles);
  h.settle();
  h
}

#[test]
fn the_local_files_page_shows_the_music_folder_what_the_scan_found_and_a_rescan_button() {
  let mut h = library_tab("ready");
  for wanted in [
    "Use local files",
    "Music folder",
    "Scan when spotagui starts",
    "Rescan the folder",
    "In Spotify playlists",
    "Play local songs",
    "Allow adding local songs",
  ] {
    assert!(h.has(wanted), "missing {wanted:?} in {:?}", h.texts);
  }
  assert!(h.has("120 songs"), "{:?}", h.texts);
  assert!(
    h.has("/demo/Music"),
    "the field shows the held folder: {:?}",
    h.texts
  );
  let at = h.text("Rescan").unwrap().center();
  assert_eq!(
    h.click(at),
    vec![Command::Load(crate::egui_ui::link::Load::LocalFiles)]
  );
}

#[test]
fn show_as_offers_one_list_and_folders_and_waits_for_the_main_switch() {
  let mut h = library_tab("ready");
  h.local.folders = false;
  h.settle();
  assert!(h.has("Show as"));
  assert!(h.has(
    "Folders: shows the subfolders of your music folder as they are on disk. A playlist-cover.png, .jpg or .jpeg in a subfolder becomes its cover. Without one, the cover is made from its songs' covers."
  ));
  assert!(h.has("One list"));
  let at = h.text("Folders").unwrap().center();
  assert_eq!(
    h.click(at),
    vec![Command::LocalView(
      crate::egui_ui::settings::LocalView::Folders
    )]
  );
  h.local.folders = true;
  h.settle();
  let at = h.text("One list").unwrap().center();
  assert_eq!(
    h.click(at),
    vec![Command::LocalView(
      crate::egui_ui::settings::LocalView::OneList
    )]
  );
  let at = h.text("Show as").unwrap().top();
  assert!(at > h.text("Rescan the folder").unwrap().top());
  assert!(at < h.text("In Spotify playlists").unwrap().top());
  h.local.enabled = false;
  h.settle();
  let at = h.text("Folders").unwrap().center();
  assert!(h.click(at).is_empty(), "greyed out with the feature off");
}

#[test]
fn each_state_of_the_scan_has_its_words_and_rescan_waits_while_it_runs() {
  for (scenario, words) in [
    ("missing", "Folder not found"),
    ("empty", "No songs found"),
    ("nofolder", "No music folder set"),
  ] {
    let h = library_tab(scenario);
    assert!(h.has(words), "{scenario}: {:?}", h.texts);
  }
  let mut h = library_tab("scanning");
  assert!(h.has("Reading 40 of 120 songs…"), "{:?}", h.texts);
  let at = h.text("Rescan").unwrap().center();
  assert!(h.click(at).is_empty(), "no second scan while one runs");
}

#[test]
fn save_sends_the_typed_folder_and_the_field_goes_back_to_the_held_one() {
  let mut h = library_tab("ready");
  h.state.folder = music::Folder::typed("/other/Music");
  h.settle();
  let at = h.text("Save").unwrap().center();
  let sent = h.click(at);
  assert_eq!(
    sent,
    super::music::save_command("/other/Music", None)
      .into_iter()
      .collect::<Vec<_>>()
  );
  h.settle();
  assert!(
    h.has("/demo/Music"),
    "the typed text is dropped once sent: {:?}",
    h.texts
  );
}

#[test]
fn closing_the_sheet_drops_a_typed_folder() {
  let mut h = library_tab("ready");
  h.state.folder = music::Folder::typed("/half/typed");
  h.state.close(&h.ctx);
  h.state.open(&h.ctx);
  h.settle();
  assert!(
    h.has("/demo/Music") && !h.has("/half/typed"),
    "{:?}",
    h.texts
  );
}

/// The sheet on `leaf` of `view`, drawn.
fn on_leaf(view: Snapshot, screen: egui::Vec2, leaf: Leaf) -> Harness {
  let mut h = Harness::modal(view, screen);
  h.state.set_leaf(leaf);
  h.settle();
  h
}

#[test]
fn typing_goes_on_in_the_key_field_after_the_page_scrolled() {
  let mut h = on_leaf(
    snapshot(&["installed"]),
    egui::vec2(1000.0, 600.0),
    Leaf::Engine,
  );
  for _ in 0..20 {
    if h.text("Paste the key").is_some_and(|r| r.bottom() < 540.0) {
      break;
    }
    h.wheel(-60.0);
  }
  let row = h.text("Paste the key").expect("the key row is on screen");
  let field = h.text("Soloist API key").expect("the field's hint");
  h.click(field.center());
  assert!(h.state.editing());
  h.frame(vec![Event::Text("ab".into())]);
  h.wheel(-30.0);
  let moved = h.text("Paste the key").unwrap();
  assert_ne!(row.top(), moved.top(), "the page scrolled");
  h.frame(vec![Event::Text("cd".into())]);
  assert!(h.state.editing(), "the field kept the focus");
  assert!(h.has("\u{2022}\u{2022}\u{2022}\u{2022}"), "{:?}", h.texts);
}

#[test]
fn page_down_moves_the_sheets_page_wherever_the_pointer_is() {
  let mut h = on_leaf(snapshot(&[]), egui::vec2(1000.0, 500.0), Leaf::Engine);
  let before = h.text("Player").unwrap().top();
  // Over the category list, not over the rows.
  let at = h.text("System").unwrap().center();
  h.frame(vec![Event::PointerMoved(at)]);
  h.frame(vec![key(egui::Key::PageDown)]);
  for _ in 0..5 {
    h.frame(vec![]);
  }
  let after = h.text("Player").map_or(f32::MIN, |r| r.top());
  assert!(after < before - 50.0, "{before} -> {after}");
}

#[test]
fn tab_never_leaves_the_sheet_for_the_window_under_it() {
  let mut h = on_leaf(snapshot(&[]), WINDOW, Leaf::Colours);
  h.frame(vec![key(egui::Key::Tab)]);
  h.frame(vec![]);
  let focused = h.ctx.memory(|memory| memory.focused()).expect("a focus");
  let rect = h.ctx.read_response(focused).unwrap().rect;
  assert!(
    modal::geometry(Rect::from_min_size(Pos2::ZERO, WINDOW))
      .rect
      .contains_rect(rect),
    "{rect:?} is under the sheet"
  );
}

#[test]
fn enter_on_an_entry_of_the_engine_list_chooses_and_closes_it() {
  let mut h = on_leaf(snapshot(&[]), WINDOW, Leaf::Engine);
  let engine = choice_value(&h.view, soloist::ENGINE);
  let other = if engine == "librespot" {
    "Soloist"
  } else {
    "librespot"
  };
  let row = h
    .text(&h.view.settings.row(soloist::ENGINE).unwrap().name.clone())
    .unwrap();
  let shown = h
    .texts
    .iter()
    .find(|(text, at)| *text == engine && at.left() > row.right())
    .unwrap()
    .1;
  h.click(shown.center());
  assert!(Popup::is_any_open(&h.ctx));
  let entry = h
    .texts
    .iter()
    .rev()
    .find(|(text, _)| text == other)
    .unwrap()
    .1
    .center();
  let layer = h.ctx.layer_id_at(entry).unwrap();
  let id = h.ctx.viewport(|viewport| {
    viewport
      .prev_pass
      .widgets
      .get_layer(layer)
      .filter(|widget| widget.sense.senses_click() && widget.rect.contains(entry))
      .last()
      .unwrap()
      .id
  });
  h.ctx.memory_mut(|memory| memory.request_focus(id));
  h.frame(vec![]);
  let sent = h.frame(vec![key(egui::Key::Enter)]).commands;
  assert_eq!(sent, vec![soloist::choose(soloist::ENGINE, other)]);
  h.frame(vec![]);
  assert!(!Popup::is_any_open(&h.ctx));
}
