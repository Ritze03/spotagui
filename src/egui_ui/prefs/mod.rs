//! Preferences: a centred modal (opened by the gear button and the "Open preferences" command,
//! closed by its X, Escape or a click beside it) with a category list at the left and, at the
//! right, a row of sub-tabs over the picked page's rows. The categories ([`modal::Section`]):
//! Playback, Library, Appearance, Controls and System; each has one or more pages
//! ([`modal::Leaf`]), and `leaf_content` says which rows are on which. Every control writes at once through the same commands the rest of the
//! window uses; nothing here reads or holds engine state, it draws what the snapshot's views say.

pub mod audio;
pub mod colour;
mod dropdown;
mod modal;
mod music;

use super::keys::Cmd;
use super::link::Command;
use super::model::{RowValue, SettingRow, Snapshot};
use super::nav::Page;
use super::pages::{lyrics_sync, lyrics_timing, Sidebar, SidebarSort};
use super::settings::{ColourAmount, Colouring, GlowStyle, LocalSwitches, VizSmoothing, VizStyle};
use super::soloist;
use super::style::{self, Palette};
use super::theme::Resolved;
use super::widgets::prefs::{self, Note, Pill, Tone};
use super::widgets::{Icon, IconButton, Slide, Slider, Tone as ButtonTone};
use crate::core::action::{Action, SettingInput};
use eframe::egui::epaint::Shadow;
use eframe::egui::{
  self, vec2, Align, Area, Color32, Context, Frame, Id, LayerId, Layout, Margin, Order,
  PointerButton, Popup, Rect, RichText, ScrollArea, Sense, Stroke, Ui,
};
pub use modal::{Leaf, Section};

/// What the modal remembers between frames.
#[derive(Default)]
pub struct State {
  pub open: bool,
  /// What is typed into the Soloist key field; dropped when the sheet closes.
  pub soloist: soloist::State,
  /// The music folder being typed (the Library tab); dropped when the sheet closes.
  folder: music::Folder,
  /// No engine: the cache sizes are made up instead of measured.
  pub demo: bool,
  /// spotagui's own caches: where they are and their caps. Set once at start.
  pub own: audio::Own,
  probe: audio::Probe,
  /// The page shown; kept while the modal is closed, so it opens on the one last used. Each page's
  /// scroll area is its own, so each keeps its place too.
  pub leaf: Leaf,
  /// The page last shown in each category (by `Section::ALL` order): a click on the category
  /// returns to it.
  last: [Option<Leaf>; 5],
  /// A click that began beside the sheet while a list was open or the key field was edited:
  /// it belongs to them, so its release does not close the sheet.
  press_blocked: bool,
  press_down: bool,
}

impl State {
  /// Opens the sheet and measures the cache folders (off this thread) for its Cache section.
  pub fn open(&mut self, ctx: &Context) {
    if self.open {
      return;
    }
    self.open = true;
    if self.demo {
      self.probe.set(audio::Sizes {
        librespot: Some(1_288_490_189),
        soloist: Some(1_610_612_736),
        covers: Some(190_840_832),
        pages: Some(14_680_064),
      });
    } else {
      self.probe.start(ctx, audio::Folders::engine(&self.own));
    }
    ctx.request_repaint();
  }

  /// Opens on `leaf`: for the callers that know where the user must look (the Soloist notices
  /// and the boot screen's link want the player setup, whichever page was used last).
  pub fn open_on(&mut self, ctx: &Context, leaf: Leaf) {
    self.set_leaf(leaf);
    self.open(ctx);
  }

  /// Shows `leaf` and remembers it as its category's page.
  pub fn set_leaf(&mut self, leaf: Leaf) {
    self.leaf = leaf;
    self.last[leaf.section() as usize] = Some(leaf);
  }

  /// A click on a category: its last page, else its first.
  fn pick_section(&mut self, section: Section) {
    if self.leaf.section() != section {
      self.set_leaf(self.last[section as usize].unwrap_or(section.leaves()[0]));
    }
  }

  /// Closes the sheet; a key typed into the Soloist field does not outlive it.
  pub fn close(&mut self, ctx: &Context) {
    self.open = false;
    self.soloist = soloist::State::default();
    self.folder = music::Folder::default();
    ctx.request_repaint();
  }

  pub fn toggle(&mut self, ctx: &Context) {
    if self.open {
      self.close(ctx);
    } else {
      self.open(ctx);
    }
  }

  /// The Soloist key field or the music folder's path field is being edited, so Escape must only
  /// leave the field.
  pub fn editing(&self) -> bool {
    self.open && (self.soloist.editing() || self.folder.editing())
  }
}

/// What the sheet reads besides the snapshot: spotagui's own settings and the open page (its
/// cover is one of the colouring's sources).
pub struct Env<'a> {
  pub colouring: Colouring,
  pub amount: ColourAmount,
  pub lyrics_offset_ms: i64,
  pub viz_style: VizStyle,
  pub smoothing: VizSmoothing,
  pub glow_style: GlowStyle,
  pub page: &'a Page,
  /// The Library lists folders first.
  pub folders_first: bool,
  /// How the sidebar is ordered.
  pub tab: Sidebar,
  /// The Local files switches.
  pub local: LocalSwitches,
  /// Which sources the theme had a palette for this frame.
  pub resolved: Resolved,
}

/// What a frame of the sheet asked for.
#[derive(Default)]
pub struct Out {
  pub commands: Vec<Command>,
  /// Commands of the window itself (the cheat sheet).
  pub asked: Vec<Cmd>,
  /// The X was clicked.
  pub close: bool,
}

/// `SetSetting` with a switch's new value: the engine writes `config.yml` itself.
pub fn set_bool(id: &str, on: bool) -> Command {
  Command::act(Action::SetSetting {
    id: id.to_owned(),
    value: SettingInput::Bool(on),
  })
}

/// The command for the lyrics offset after a step of `delta_ms`.
pub fn offset_step(offset_ms: i64, delta_ms: i64) -> Command {
  Command::LyricsOffset(lyrics_timing::nudged(offset_ms, delta_ms))
}

/// The visualizer segment's raw values.
const BARS: &str = "bars";
const GLOW: &str = "glow";

fn viz_value(style: VizStyle) -> &'static str {
  match style {
    VizStyle::Bars => BARS,
    VizStyle::Glow => GLOW,
  }
}

/// The command for a picked visualizer segment.
pub fn viz_command(raw: &str) -> Command {
  Command::VizStyle(if raw == GLOW {
    VizStyle::Glow
  } else {
    VizStyle::Bars
  })
}

/// The colouring's sources as the theme decided on them this frame (`resolved`: which had a
/// palette), with the names the views carry: the opened page, the playing playlist or album, and
/// the playing track.
pub fn facts<'a>(view: &'a Snapshot, page: &'a Page, resolved: Resolved) -> colour::Facts<'a> {
  let kind = match page {
    Page::Playlist(_) => "playlist",
    Page::Album(_) => "album",
    Page::Artist(_) => "artist",
    Page::Podcast(_) => "podcast",
    _ => "page",
  };
  let playback = &view.playback;
  let context = playback.context_label.as_ref().map_or(
    colour::Named {
      kind: "playlist",
      name: "",
    },
    |(kind, name)| colour::Named { kind, name },
  );
  colour::Facts {
    opened: page
      .target()
      .filter(|_| resolved.opened)
      .map(|target| colour::Named {
        kind,
        name: &target.title,
      }),
    context: resolved.context.then_some(context),
    track: playback
      .item
      .as_ref()
      .filter(|_| resolved.track)
      .map(|item| colour::Named {
        kind: "track",
        name: &item.title,
      }),
  }
}

/// Draws the modal over the window while it is open.
pub fn show(
  ctx: &Context,
  view: &Snapshot,
  state: &mut State,
  palette: &Palette,
  env: &Env,
) -> Out {
  let mut out = Out::default();
  if !state.open {
    return out;
  }
  let screen = ctx.content_rect();
  if outside_click(ctx, screen, state) {
    out.close = true;
  }
  let geometry = modal::geometry(screen);
  let rect = geometry.rect;
  let radius: u8 = if geometry.full { 0 } else { 18 };
  let frame = Frame::new()
    .fill(palette.popup)
    .corner_radius(radius)
    .shadow(Shadow {
      offset: [0, 40],
      blur: 80,
      spread: 0,
      color: Color32::BLACK,
    });
  crate::egui_ui::pagescroll::take_sheet_keys(ctx, scrim_layer());
  let modal_id = Id::unique("prefs-sheet");
  Area::new(modal_id)
    .order(Order::Middle)
    .fixed_pos(rect.min)
    .constrain(false)
    .show(ctx, |ui| {
      frame.show(ui, |ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        ui.set_min_size(rect.size());
        ui.set_max_size(rect.size());
        header(ui, palette, rect.width(), &mut out);
        body(ui, view, state, palette, env, &geometry, &mut out);
      });
      ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, palette.hairline),
        egui::StrokeKind::Inside,
      );
    });
  // Clicking the scrim must not lift it over the modal.
  ctx.move_to_top(LayerId::new(Order::Middle, modal_id));
  out
}

fn scrim_layer() -> LayerId {
  LayerId::new(Order::Middle, Id::unique("prefs-scrim"))
}

/// A window-sized layer under the modal and over the window: a click that lands on it is a click
/// beside the modal, and the pages under it never see it. It dims the window. True when that
/// click should close the modal. It does not while a dropdown list was open at the start of the
/// frame (the click is the list's own to close) or while the Soloist key field is being edited
/// (the first click only leaves the field, as Escape does, so a typed key is not thrown away by a
/// stray click). A press that began on the modal (a slider drag) never counts: a click needs its
/// press on the scrim.
///
/// It is also egui's modal layer: Tab and the arrow keys stay in the sheet and the lists of the
/// window stop reading their keys. *Why the scrim and not the sheet:* what lies under the modal
/// layer gets no clicks, and the scrim's own click closes the sheet. The popups, dialogs and the
/// toast lie above it and keep working.
fn outside_click(ctx: &Context, screen: Rect, state: &mut State) -> bool {
  let busy = Popup::is_any_open(ctx) || state.editing();
  let layer = scrim_layer();
  ctx.memory_mut(|memory| memory.set_modal_layer(layer));
  let scrim = Area::new(layer.id)
    .order(layer.order)
    .fixed_pos(screen.min)
    .constrain(false)
    .show(ctx, |ui| {
      ui.painter()
        .rect_filled(screen, 0, Color32::from_black_alpha(0xa6));
      // Clicks only: `Sense::click()` would make the scrim a Tab stop too.
      ui.allocate_rect(screen, Sense::CLICK)
    });
  // The state of the list and the field at the press: the press itself closes the list and takes
  // the focus out of the field, before the release is seen.
  if scrim.inner.is_pointer_button_down_on() && !state.press_down {
    state.press_blocked = busy;
  }
  state.press_down = scrim.inner.is_pointer_button_down_on();
  scrim.inner.clicked_by(PointerButton::Primary) && !state.press_blocked
}

/// The title bar: "Preferences" and the close button, a hairline under it.
fn header(ui: &mut Ui, palette: &Palette, width: f32, out: &mut Out) {
  ui.allocate_ui_with_layout(
    vec2(width, modal::HEADER),
    Layout::left_to_right(Align::Center),
    |ui| {
      ui.add_space(24.0);
      ui.label(
        RichText::new("Preferences")
          .font(style::serif(26.0))
          .color(palette.text),
      );
      ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.add_space(14.0);
        let close = IconButton::new(Icon::Close, 34.0, 20.0, ButtonTone::Plain)
          .show(ui, palette, Id::unique("prefs-close"))
          .on_hover_text("Close preferences (Esc)");
        out.close |= close.clicked();
      });
    },
  );
  hairline(ui, palette, width);
}

fn hairline(ui: &mut Ui, palette: &Palette, width: f32) {
  let (rect, _) = ui.allocate_exact_size(vec2(width, 1.0), Sense::hover());
  ui.painter().hline(
    rect.x_range(),
    rect.center().y,
    Stroke::new(1.0, palette.hairline),
  );
}

/// The categories, the page row and the picked page's rows in a scroll area of their own.
fn body(
  ui: &mut Ui,
  view: &Snapshot,
  state: &mut State,
  palette: &Palette,
  env: &Env,
  geometry: &modal::Geometry,
  out: &mut Out,
) {
  let width = geometry.rect.width();
  let height = geometry.body_height();
  let padding = geometry.pad;
  if geometry.side_tabs {
    ui.allocate_ui_with_layout(
      vec2(width, height),
      Layout::left_to_right(Align::Min),
      |ui| {
        ui.allocate_ui_with_layout(
          vec2(geometry.column, height),
          Layout::top_down(Align::Min),
          |ui| {
            // A child ui is only as wide as its content: keep the full column, or the divider and
            // the pane move left by the difference.
            ui.set_min_size(vec2(geometry.column, height));
            if let Some(section) =
              modal::tab_list(ui, palette, state.leaf.section(), geometry.column)
            {
              state.pick_section(section);
            }
          },
        );
        let (line, _) = ui.allocate_exact_size(vec2(1.0, height), Sense::hover());
        ui.painter().vline(
          line.center().x,
          line.y_range(),
          Stroke::new(1.0, palette.hairline),
        );
        let rest = width - geometry.column - 1.0;
        ui.allocate_ui_with_layout(vec2(rest, height), Layout::top_down(Align::Min), |ui| {
          ui.set_min_size(vec2(rest, height));
          pane(ui, view, state, palette, env, (rest, height), padding, out);
        });
      },
    );
  } else {
    if let Some(section) = modal::tab_row(ui, palette, state.leaf.section(), width) {
      state.pick_section(section);
    }
    hairline(ui, palette, width);
    pane(ui, view, state, palette, env, (width, height), padding, out);
  }
}

/// The right-hand pane: the page row (only for a category with more than one page) over the
/// picked page's rows.
#[allow(clippy::too_many_arguments)]
fn pane(
  ui: &mut Ui,
  view: &Snapshot,
  state: &mut State,
  palette: &Palette,
  env: &Env,
  (width, mut height): (f32, f32),
  padding: f32,
  out: &mut Out,
) {
  let section = state.leaf.section();
  if section.leaves().len() > 1 {
    if let Some(leaf) = modal::leaf_row(ui, palette, section, state.leaf, width, padding) {
      state.set_leaf(leaf);
    }
    height -= modal::LEAF_ROW + 1.0;
  }
  leaf_scroll(ui, view, state, palette, env, (width, height), padding, out);
}

/// The picked page's rows, scrolling on their own (the scroll area is the page's: it keeps its
/// place while another page is shown).
#[allow(clippy::too_many_arguments)]
fn leaf_scroll(
  ui: &mut Ui,
  view: &Snapshot,
  state: &mut State,
  palette: &Palette,
  env: &Env,
  (width, height): (f32, f32),
  padding: f32,
  out: &mut Out,
) {
  let leaf = state.leaf;
  let area = ScrollArea::vertical()
    .id_salt(modal::scroll_id(leaf))
    .max_height(height)
    .auto_shrink([false, false]);
  let ctx = ui.ctx().clone();
  let tween = Id::unique(("prefs-scroll-tween", leaf.name()));
  crate::egui_ui::pagescroll::run(&ctx, tween, true, None, false, area, |area| {
    area.show(ui, |ui| {
      Frame::new()
        .inner_margin(Margin {
          left: padding as i8,
          right: padding as i8,
          top: 14,
          bottom: 28,
        })
        .show(ui, |ui| {
          ui.set_width(width - 2.0 * padding);
          leaf_content(ui, leaf, view, state, palette, env, out);
        });
    })
  });
}

/// The rows of one page: where each setting lives. `Leaf::all` is the whole list, so a setting
/// missing here is missing from Preferences (the placement test reads every page).
fn leaf_content(
  ui: &mut Ui,
  leaf: Leaf,
  view: &Snapshot,
  state: &mut State,
  palette: &Palette,
  env: &Env,
  out: &mut Out,
) {
  match leaf {
    Leaf::Engine => {
      out
        .commands
        .extend(soloist::show(ui, view, palette, &mut state.soloist));
      controls_row(ui, palette, &mut out.commands);
    }
    Leaf::Sound => {
      // The quality of the engine in use (Soloist's, or librespot's bitrate); nothing when the
      // config names no such row.
      soloist::quality_section(ui, palette, &view.settings, &mut out.commands);
      if let Some(row) = &view.prefs.normalize_volume {
        switch_row(ui, palette, row, &[], &mut out.commands);
      }
      max_volume_row(
        ui,
        palette,
        soloist::engine_is_soloist(&view.settings),
        &mut out.commands,
      );
    }
    Leaf::Sidebar => sidebar_rows(ui, palette, env, &mut out.commands),
    Leaf::LibraryPage => folders_row(ui, palette, env, &mut out.commands),
    Leaf::LocalFiles => music::rows(ui, view, state, palette, env, out),
    Leaf::Colours => colour_rows(ui, view, palette, env, &mut out.commands),
    Leaf::Visualizer => {
      viz_row(ui, palette, env, &mut out.commands);
      smoothing_row(ui, palette, env, &mut out.commands);
      glow_style_row(ui, palette, env, &mut out.commands);
    }
    Leaf::Lyrics => lyrics_row(ui, palette, env, &mut out.commands),
    Leaf::Keys => {
      let width = prefs::pill_width(ui, "Show cheat sheet");
      prefs::row(
        ui,
        palette,
        "Keyboard shortcuts",
        "spotagui defaults",
        &[],
        width,
        |ui| {
          if prefs::pill_button(ui, palette, "Show cheat sheet", true, Pill::Quiet).clicked() {
            out.asked.push(Cmd::Cheat);
          }
        },
      );
      scroll_row(ui, palette, &mut out.commands);
    }
    Leaf::Storage => {
      own_cache_rows(ui, state, palette);
      engine_cache_row(ui, view, state, palette, &mut out.commands);
    }
    Leaf::Sharing => {
      let sharing = view.prefs.song_count.is_some() || view.prefs.discord.is_some();
      if sharing {
        for row in [&view.prefs.song_count, &view.prefs.discord]
          .into_iter()
          .flatten()
        {
          switch_row(ui, palette, row, &[], &mut out.commands);
        }
      }
      prefs::heading_after(ui, palette, "About", if sharing { 22.0 } else { 0.0 });
      let version = format!("version {}", env!("CARGO_PKG_VERSION"));
      prefs::row(
        ui,
        palette,
        "spotagui",
        "A native window for Spotify on the spotatui engine.",
        &[],
        ui.fonts_mut(|fonts| {
          fonts
            .layout_no_wrap(version.clone(), style::regular(13.0), Color32::WHITE)
            .size()
            .x
        }),
        |ui| {
          ui.label(
            RichText::new(version)
              .font(style::regular(13.0))
              .color(palette.text_2),
          );
        },
      );
    }
  }
}

/// Every tab one under the other, for tests that look at all rows at once (no scroll, no chrome).
#[cfg(test)]
fn show_stacked(
  ctx: &Context,
  view: &Snapshot,
  state: &mut State,
  palette: &Palette,
  env: &Env,
) -> Out {
  let mut out = Out::default();
  Area::new(Id::unique("prefs-stacked"))
    .order(Order::Middle)
    .fixed_pos(egui::pos2(0.0, 0.0))
    .show(ctx, |ui| {
      ui.set_width(STACKED_WIDTH);
      for leaf in Leaf::all() {
        ui.label(format!("[{}]", leaf.name()));
        leaf_content(ui, leaf, view, state, palette, env, &mut out);
      }
    });
  out
}

/// The width of a row in [`show_stacked`].
#[cfg(test)]
const STACKED_WIDTH: f32 = 520.0;

/// A row with the engine's name and description, its hint when it is off, `extra` notes and the
/// switch at the right.
fn switch_row(
  ui: &mut Ui,
  palette: &Palette,
  row: &SettingRow,
  extra: &[Note],
  commands: &mut Vec<Command>,
) {
  let on = matches!(row.value, RowValue::Bool(true));
  let mut notes: Vec<Note> = row
    .hint
    .iter()
    .map(|hint| Note::new(hint.clone(), Tone::Quiet))
    .collect();
  notes.extend(extra.iter().cloned());
  prefs::row(
    ui,
    palette,
    &row.name,
    &row.description,
    &notes,
    40.0,
    |ui| {
      if let Some(next) = prefs::switch(
        ui,
        palette,
        on,
        row.enabled,
        Id::unique(("prefs-switch", &row.id)),
      ) {
        commands.push(set_bool(&row.id, next));
      }
    },
  );
}

/// The two rows for spotagui's own folders, both read-only (an LRU with a cap).
fn own_cache_rows(ui: &mut Ui, state: &State, palette: &Palette) {
  let sizes = state.probe.sizes();
  for (name, detail, size, cap) in [
    (
      "Covers",
      "Album art, kept on disk",
      sizes.covers,
      state.own.cover_mb,
    ),
    (
      "Library data",
      "Playlists and tracks, refreshed in the background",
      sizes.pages,
      state.own.page_mb,
    ),
  ] {
    let note = Note::new(audio::own_note(size, cap), Tone::Quiet);
    prefs::row(ui, palette, name, detail, &[note], 0.0, |_| {});
  }
}

/// The audio cache of the engine in use. librespot has a switch (off by default, read at the next
/// start) and no size limit; Soloist has a cache that is always on with a fixed 2 GB cap. Neither
/// gets a Clear button: a player is using the folder.
fn engine_cache_row(
  ui: &mut Ui,
  view: &Snapshot,
  state: &State,
  palette: &Palette,
  commands: &mut Vec<Command>,
) {
  let sizes = state.probe.sizes();
  if soloist::engine_is_soloist(&view.settings) {
    let note = Note::new(audio::soloist_note(sizes.soloist), Tone::Quiet);
    prefs::row(
      ui,
      palette,
      "Audio cache",
      "Soloist keeps the songs it plays in its own cache folder. It is always on.",
      &[note],
      0.0,
      |_| {},
    );
  } else if let Some(row) = &view.prefs.audio_cache {
    let note = Note::new(audio::librespot_note(sizes.librespot), Tone::Quiet);
    switch_row(ui, palette, row, &[note], commands);
  }
}

/// The colouring dropdown and, under it, where the colours come from right now.
fn colour_rows(
  ui: &mut Ui,
  view: &Snapshot,
  palette: &Palette,
  env: &Env,
  commands: &mut Vec<Command>,
) {
  let choices: Vec<dropdown::Choice> = colour::MODES
    .iter()
    .map(|(mode, name, detail)| dropdown::Choice {
      name,
      detail,
      selected: *mode == env.colouring,
    })
    .collect();
  let shown = colour::mode_name(env.colouring);
  let width = dropdown::button_width(ui, shown);
  // Where the colours come from belongs to this row: its note, above the hairline.
  let status = Note::new(
    colour::status_line(env.colouring, &facts(view, env.page, env.resolved)),
    Tone::Quiet,
  );
  prefs::row(
    ui,
    palette,
    "Dynamic colouring",
    "",
    &[status],
    width,
    |ui| {
      if let Some(index) =
        dropdown::show(ui, palette, Id::unique("prefs-colouring"), shown, &choices)
      {
        commands.push(Command::Colour(colour::MODES[index].0));
      }
    },
  );
  let choices: Vec<dropdown::Choice> = ColourAmount::ALL
    .iter()
    .map(|amount| dropdown::Choice {
      name: amount.name(),
      detail: amount.detail(),
      selected: *amount == env.amount,
    })
    .collect();
  let shown = env.amount.name();
  let width = dropdown::button_width(ui, shown);
  prefs::row(
    ui,
    palette,
    "Colour amount",
    "How much of the cover\u{2019}s colour the window takes.",
    &[],
    width,
    |ui| {
      if let Some(index) = dropdown::show(
        ui,
        palette,
        Id::unique("prefs-colour-amount"),
        shown,
        &choices,
      ) {
        commands.push(Command::ColourAmount(ColourAmount::ALL[index]));
      }
    },
  );
}

fn viz_row(ui: &mut Ui, palette: &Palette, env: &Env, commands: &mut Vec<Command>) {
  let options = [
    (BARS.to_owned(), "Bars".to_owned()),
    (GLOW.to_owned(), "Glow".to_owned()),
  ];
  let width = prefs::segmented_width(ui, &options);
  prefs::row(ui, palette, "Default visualizer", "", &[], width, |ui| {
    let picked = prefs::segmented(
      ui,
      palette,
      &options,
      viz_value(env.viz_style),
      true,
      Id::unique("prefs-viz"),
    );
    if let Some(raw) = picked {
      commands.push(viz_command(&raw));
    }
  });
}

/// How calmly the visualizer follows the music: lower is more reactive.
fn smoothing_row(ui: &mut Ui, palette: &Palette, env: &Env, commands: &mut Vec<Command>) {
  let options = VizSmoothing::ALL.map(|each| (each.name().to_owned(), each.name().to_owned()));
  // Four segments are wider than the sheet leaves a row's control: their padding shrinks to the
  // room, so the control stays on the label's line like its neighbours.
  let room = prefs::control_room(ui.available_width());
  let width = prefs::segmented_width(ui, &options).min(room);
  prefs::row(
    ui,
    palette,
    "Visualizer smoothing",
    "Lower is more reactive, higher is calmer.",
    &[],
    width,
    |ui| {
      let picked = prefs::segmented_within(
        ui,
        palette,
        &options,
        env.smoothing.name(),
        true,
        Id::unique("prefs-smoothing"),
        room,
      );
      if let Some(raw) = picked {
        if let Some(each) = VizSmoothing::ALL
          .into_iter()
          .find(|each| each.name() == raw)
        {
          commands.push(Command::VizSmoothing(each));
        }
      }
    },
  );
}

/// How the glow reacts: the calm look it shipped with, the quick one, or none at all.
fn glow_style_row(ui: &mut Ui, palette: &Palette, env: &Env, commands: &mut Vec<Command>) {
  let options = GlowStyle::ALL.map(|each| (each.name().to_owned(), each.name().to_owned()));
  let room = prefs::control_room(ui.available_width());
  let width = prefs::segmented_width(ui, &options).min(room);
  prefs::row(
    ui,
    palette,
    "Glow style",
    "Smooth is calm, Reactive follows each beat, Static does not move (and listens to nothing).",
    &[],
    width,
    |ui| {
      let picked = prefs::segmented_within(
        ui,
        palette,
        &options,
        env.glow_style.name(),
        true,
        Id::unique("prefs-glow-style"),
        room,
      );
      if let Some(raw) = picked {
        if let Some(each) = GlowStyle::ALL.into_iter().find(|each| each.name() == raw) {
          commands.push(Command::GlowStyle(each));
        }
      }
    },
  );
}

/// A row with a percentage slider from `low` to `high` (whole percents) and its value at the
/// right. Dragging shows the value under the knob; letting go (or a click) makes `command`.
#[allow(clippy::too_many_arguments)]
fn percent_row(
  ui: &mut Ui,
  palette: &Palette,
  name: &str,
  description: &str,
  notes: &[Note],
  (low, high): (u32, u32),
  value: u32,
  id: &'static str,
  command: impl Fn(u32) -> Command,
  commands: &mut Vec<Command>,
) {
  const SLIDER: f32 = 150.0;
  const VALUE: f32 = 46.0;
  prefs::row(
    ui,
    palette,
    name,
    description,
    notes,
    SLIDER + VALUE + 8.0,
    |ui| {
      ui.spacing_mut().item_spacing.x = 8.0;
      let (text, _) = ui.allocate_exact_size(vec2(VALUE, 20.0), Sense::hover());
      let span = (high - low).max(1) as f32;
      let out = Slider {
        vertical: false,
        width: SLIDER,
        fraction: (value.clamp(low, high) - low) as f32 / span,
        enabled: true,
        knob_always: true,
      }
      .show(ui, palette, Id::unique(("prefs-percent", id)));
      let shown = match out.slide {
        Slide::Idle => value,
        Slide::Dragging(f) | Slide::Released(f) => low + (f * span).round() as u32,
      };
      ui.painter().text(
        text.right_center(),
        egui::Align2::RIGHT_CENTER,
        format!("{shown} %"),
        style::semibold(14.0),
        palette.text,
      );
      if let Slide::Released(_) = out.slide {
        commands.push(command(shown));
      }
    },
  );
}

/// The top of the volume slider. With every engine but Soloist the cap lowers the real output and
/// the volume everyone sees stays the slider's; Soloist has no gain setting, so there the slider's
/// 100 % sends this share of the volume (see `volume.rs`).
fn max_volume_row(ui: &mut Ui, palette: &Palette, soloist: bool, commands: &mut Vec<Command>) {
  use super::volume::Method;
  let (description, note) = match super::volume::method(soloist) {
    Method::Gain => (
      "Lowers the real output. Spotify, other apps and the media keys still see 100 % at the top of the slider.",
      None,
    ),
    Method::Stream => (
      "Lowers the real output. Spotify and the media keys still see 100 % at the top of the slider.",
      Some(Note::new(
        "Applied to Soloist's audio stream; other apps still see the slider's value.",
        Tone::Quiet,
      )),
    ),
    Method::Scaled => (
      "The volume slider, the wheel and the volume keys reach at most this share of the player's volume.",
      Some(Note::new(
        "Applied by scaling the reported volume: Soloist has no gain setting, so other apps see the lower number.",
        Tone::Quiet,
      )),
    ),
  };
  percent_row(
    ui,
    palette,
    "Maximum volume",
    description,
    note.as_slice(),
    (u32::from(super::volume::MIN_CAP), 100),
    u32::from(super::volume::user_cap()),
    "max-volume",
    |percent| Command::MaxVolume(percent as u8),
    commands,
  );
}

const SIDEBAR_INTRO: &str = "The sidebar is the list of your playlists on the left of the window.";
const FOLLOWING: &str = "The sidebar sorts your playlists exactly like the Library page. Turn this off to give the sidebar its own order.";
const OWN: &str = "The sidebar uses its own order, set below. The Library page is not affected.";

/// The Sidebar page: what the sidebar is, the "same order" switch, and, only with it off, the
/// sidebar's own sort, pins and folders. *Why the rows are absent, not greyed, while it is on:* a
/// new user must understand the page by reading it; rows that show values that are not the
/// sidebar's own read as settings that do nothing.
fn sidebar_rows(ui: &mut Ui, palette: &Palette, env: &Env, commands: &mut Vec<Command>) {
  prefs::intro(ui, palette, SIDEBAR_INTRO);
  prefs::row(
    ui,
    palette,
    "Same order as the Library page",
    if env.tab.follow { FOLLOWING } else { OWN },
    &[],
    40.0,
    |ui| {
      if let Some(next) = prefs::switch(
        ui,
        palette,
        env.tab.follow,
        true,
        Id::unique("prefs-sidebar-follow"),
      ) {
        commands.push(Command::SidebarFollow(next));
      }
    },
  );
  if env.tab.follow {
    return;
  }
  sidebar_sort_row(ui, palette, env, commands);
  sidebar_pinned_row(ui, palette, env, commands);
  prefs::row(
    ui,
    palette,
    "Folders first",
    "Lists folders above the playlists.",
    &[],
    40.0,
    |ui| {
      if let Some(next) = prefs::switch(
        ui,
        palette,
        env.tab.folders_first,
        true,
        Id::unique("prefs-sidebar-folders-first"),
      ) {
        commands.push(Command::SidebarFoldersFirst(next));
      }
    },
  );
}

/// What a sidebar sort puts first, under the "Sort by" row.
fn sort_description(sort: SidebarSort) -> &'static str {
  match sort {
    SidebarSort::LastListened => "The playlist you played most recently is at the top.",
    SidebarSort::Name => "From A to Z.",
    SidebarSort::Custom => "The order you arranged yourself by dragging.",
  }
}

const SORTS: [(SidebarSort, &str, &str); 3] = [
  (SidebarSort::LastListened, "last-listened", "Last listened"),
  (SidebarSort::Name, "name", "Name"),
  (SidebarSort::Custom, "custom", "Custom order"),
];

/// The sidebar's own sort.
fn sidebar_sort_row(ui: &mut Ui, palette: &Palette, env: &Env, commands: &mut Vec<Command>) {
  let options: Vec<(String, String)> = SORTS
    .iter()
    .map(|(_, value, label)| ((*value).to_owned(), (*label).to_owned()))
    .collect();
  let value = SORTS
    .iter()
    .find(|(sort, _, _)| *sort == env.tab.sort)
    .map_or("last-listened", |(_, value, _)| *value);
  let width = prefs::segmented_width(ui, &options);
  prefs::row(
    ui,
    palette,
    "Sort by",
    sort_description(env.tab.sort),
    &[],
    width,
    |ui| {
      let picked = prefs::segmented(
        ui,
        palette,
        &options,
        value,
        true,
        Id::unique("prefs-sidebar-sort"),
      );
      if let Some((sort, _, _)) = SORTS.iter().find(|(_, v, _)| Some(*v) == picked.as_deref()) {
        commands.push(Command::SidebarSort(*sort));
      }
    },
  );
}

/// Pinned playlists above the others in the sidebar's own order; Custom order lifts none (as the
/// Library page's), so the whole row is greyed out there.
fn sidebar_pinned_row(ui: &mut Ui, palette: &Palette, env: &Env, commands: &mut Vec<Command>) {
  let enabled = env.tab.sort != SidebarSort::Custom;
  // The whole row greys out, as the Local files rows do, not only its switch.
  ui.add_enabled_ui(enabled, |ui| {
    prefs::row(
      ui,
      palette,
      "Pinned playlists first",
      if enabled {
        "Keeps pinned playlists above the others."
      } else {
        "Not used with Custom order."
      },
      &[],
      40.0,
      |ui| {
        if let Some(next) = prefs::switch(
          ui,
          palette,
          env.tab.pinned_first,
          enabled,
          Id::unique("prefs-pinned-first"),
        ) {
          commands.push(Command::SidebarPinnedFirst(next));
        }
      },
    );
  });
}

/// The Library page's folders-first switch (its sort menu has the same one); it says so while the
/// sidebar follows it.
fn folders_row(ui: &mut Ui, palette: &Palette, env: &Env, commands: &mut Vec<Command>) {
  let description = if env.tab.follow {
    "Lists folders above the playlists on the Library page. The sidebar follows this too."
  } else {
    "Lists folders above the playlists on the Library page."
  };
  prefs::row(ui, palette, "Folders first", description, &[], 40.0, |ui| {
    if let Some(next) = prefs::switch(
      ui,
      palette,
      env.folders_first,
      true,
      Id::unique("prefs-folders-first"),
    ) {
      commands.push(Command::FoldersFirst(next));
    }
  });
}

/// "spotagui controls playback" (experimental): the window's own setting, read by the tables
/// through `pages::controls_playback`; the engine is told at once so a list that plays follows.
fn controls_row(ui: &mut Ui, palette: &Palette, commands: &mut Vec<Command>) {
  prefs::row(
    ui,
    palette,
    "spotagui controls playback (experimental)",
    "Plays every list in the order spotagui shows and hands the player only the song that plays \
     and the next one, never the playlist itself. Off: playlists play as Spotify contexts.",
    &[],
    40.0,
    |ui| {
      let on = crate::egui_ui::pages::controls_playback();
      if let Some(next) = prefs::switch(ui, palette, on, true, Id::unique("prefs-controls")) {
        commands.push(Command::ControlsPlayback(next));
        commands.push(Command::Call(crate::egui_ui::link::Call::SortedControl(
          next,
        )));
      }
    },
  );
}

/// How far one wheel notch scrolls the pages.
fn scroll_row(ui: &mut Ui, palette: &Palette, commands: &mut Vec<Command>) {
  let range = super::settings::SCROLL_RANGE;
  percent_row(
    ui,
    palette,
    "Scroll speed",
    "How far a mouse wheel notch scrolls. A touchpad always follows the fingers.",
    &[],
    (u32::from(*range.start()), u32::from(*range.end())),
    u32::from(super::settings::scroll_percent()),
    "scroll-speed",
    |percent| Command::ScrollSpeed(percent as u16),
    commands,
  );
}

/// The lyrics timing offset, as on the Lyrics page's sync menu: earlier, the value, later, Reset.
fn lyrics_row(ui: &mut Ui, palette: &Palette, env: &Env, commands: &mut Vec<Command>) {
  prefs::row(
    ui,
    palette,
    "Lyrics timing",
    "Shows the words later (+) or earlier (\u{2212}) than the song.",
    &[],
    170.0,
    |ui| {
      ui.spacing_mut().item_spacing.x = 2.0;
      let step = |ui: &mut Ui, icon: Icon, name: &'static str, hint: &str| {
        IconButton::new(icon, 28.0, 17.0, ButtonTone::Plain)
          .show(ui, palette, Id::unique(("prefs-offset", name)))
          .on_hover_text(hint)
          .clicked()
      };
      if step(ui, Icon::Plus, "later", "Lyrics later by half a second") {
        commands.push(offset_step(env.lyrics_offset_ms, lyrics_sync::STEP_MS));
      }
      let (value, _) = ui.allocate_exact_size(vec2(3.8 * 14.0, 28.0), Sense::hover());
      ui.painter().text(
        value.center(),
        egui::Align2::CENTER_CENTER,
        lyrics_timing::offset_text(env.lyrics_offset_ms),
        style::semibold(14.0),
        palette.text,
      );
      if step(
        ui,
        Icon::Minus,
        "earlier",
        "Lyrics earlier by half a second",
      ) {
        commands.push(offset_step(env.lyrics_offset_ms, -lyrics_sync::STEP_MS));
      }
      // Right to left: Reset is left of the stepper, so the stepper stays at the edge.
      if lyrics_sync::reset_link(ui, palette, env.lyrics_offset_ms != 0) {
        commands.push(Command::LyricsOffset(0));
      }
    },
  );
}

#[cfg(test)]
mod tests;
