//! The window's three regions as nested panes: a bottom bar across the whole window, a left
//! column above it, and the content area filling the rest. Each region lives in its own file
//! behind one entry function that takes the `Ui`, the snapshot and the palette and returns
//! commands, so a later step replaces one region's body without touching the others.

use super::cache::Covers;
use super::keys::{self, Cmd};
use super::layout::{self, Form};
use super::link::Command;
use super::model::{Card, Phase, Snapshot};
use super::nav::Page;
use super::pages::fullscreen::Fullscreen;
use super::pages::{LyricsEnv, VizEnv};
use super::settings::{ColourAmount, Colouring};
use super::theme::{self, Surround, Theme};
use super::{bar, cheat, content, now, prefs, scroll, style, toast};
use crate::core::action::Action;
use eframe::egui::{
  vec2, Area, CentralPanel, Color32, Context, Id, Margin, Order, Panel, Popup, Rect, Sense, Stroke,
  Ui, UiBuilder, Vec2,
};
use std::time::Instant;

/// The bottom bar's height and the left column's width, in points.
pub const BAR_HEIGHT: f32 = 88.0;
pub const LEFT_WIDTH: f32 = 280.0;
/// The column's width in a window at or under the mock's 1000 px breakpoint (`--lc:250px`).
pub const LEFT_WIDTH_NARROW: f32 = 250.0;

/// The left column's width in a window `window_width` wide.
pub fn left_width(window_width: f32) -> f32 {
  if bar::is_narrow(window_width) {
    LEFT_WIDTH_NARROW
  } else {
    LEFT_WIDTH
  }
}

/// How long the window takes to move between the Colorful and the Subtle amount.
const AMOUNT_FADE: f32 = 0.35;

/// The small layout's two screens (the mock's `.pl` class): the player, and the content area
/// with the now-playing strip under it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Screen {
  #[default]
  Player,
  Content,
}

/// What the regions remember between frames.
#[derive(Default)]
pub struct State {
  pub bar: bar::State,
  pub now: now::State,
  /// Which expected next track's covers were fetched ahead (`now::next`).
  preloaded: now::next::Preloaded,
  pub content: content::State,
  /// The fullscreen ambient view: a mode of the window over all three regions, not a page.
  pub fullscreen: Fullscreen,
  /// The key cheat sheet is open.
  pub cheat: bool,
  /// The Preferences sheet (with the Soloist setup in it).
  pub prefs: prefs::State,
  /// Which layout the window is in now; the page and its history are kept while it is small.
  pub form: Form,
  /// Which screen of the small layout is showing (the normal layout has one).
  pub screen: Screen,
  /// The window's size while the fullscreen view was on.
  fullscreen_size: Option<Vec2>,
  /// A text field had the keyboard when the last frame ended.
  typing: bool,
  /// The link and selection colours the context style carries now: popups take that style, so
  /// it follows the palette (set again only when the palette's colours moved).
  tint: Option<(Color32, Color32)>,
  /// The Lyrics page's dark tone for the surfaces round it, fading in and out.
  surround: Option<Surround>,
  /// What the engine says happened, as a pill above the bar.
  toast: toast::Toast,
  /// Which region the running wheel scroll belongs to ([`scroll`]).
  scroll: scroll::Gate,
  /// The page the last frame had open, to tell that something navigated ([`State::follow_page`]).
  seen_page: Option<Page>,
  /// The rename, description and delete dialogs of playlists, asked for by menus anywhere.
  manage: crate::egui_ui::pages::playlist_manage::Dialogs,
  /// The Track info dialog, asked for by track menus anywhere.
  info: crate::egui_ui::pages::track_info::Dialog,
}

impl State {
  /// The toast, centred over the part of the window right of `left`, `lift` above its bottom edge.
  fn show_toast(
    &mut self,
    ctx: &Context,
    palette: &style::Palette,
    view: &Snapshot,
    left: f32,
    lift: f32,
    commands: &mut Vec<Command>,
  ) {
    let screen = ctx.content_rect();
    let at = eframe::egui::pos2((left + screen.right()) / 2.0, screen.bottom() - lift);
    commands.extend(self.toast.show(ctx, palette, &view.status, at));
  }

  /// A notice of the window's own goes up as the toast.
  pub fn raise_notice(&mut self, ctx: &Context, notice: toast::Notice) {
    self.toast.raise(ctx, notice);
  }

  /// The pages (and their search box) are what the content area shows, not the boot screen.
  fn pages_showing(&self, view: &Snapshot) -> bool {
    *view.phase == Phase::Running && view.onboarding.pending.is_none()
  }

  /// The window's size moved: the layout follows, with the gap between entering and leaving.
  /// Going small lands on the player and closes what cannot fit there (the sheets, the search
  /// box's dropdown). The size the fullscreen view gave the window says nothing about the size the
  /// layout is for, so the view keeps the layout, and so do the frames after it ends while the
  /// window still has that size. A window that is fullscreen on its own (the compositor's doing)
  /// follows its size like any other.
  fn follow_size(&mut self, ctx: &Context) {
    let size = ctx.content_rect().size();
    if self.fullscreen.is_on() {
      self.fullscreen_size = self.fullscreen.took_window().then_some(size);
      return;
    }
    if self.fullscreen_size == Some(size) {
      return;
    }
    self.fullscreen_size = None;
    let before = self.form;
    self.form = layout::next_for(before, size);
    if self.form.is_small() && !before.is_small() {
      self.screen = Screen::Player;
      self.close_overlays(ctx);
    }
  }

  /// A page opened (or left) while the small layout shows the player screen would be navigated to
  /// behind the player's back: the window follows it to the content screen. Whatever asks for a
  /// page, the player screen never keeps showing while the page under it changed.
  fn follow_page(&mut self) {
    let page = self.content.pages.nav.current();
    if self.form.is_small()
      && self.screen == Screen::Player
      && self.seen_page.as_ref().is_some_and(|seen| seen != page)
    {
      self.screen = Screen::Content;
    }
    if self.seen_page.as_ref() != Some(page) {
      self.seen_page = Some(page.clone());
    }
  }

  fn close_overlays(&mut self, ctx: &Context) {
    self.prefs.close(ctx);
    self.cheat = false;
    self.content.pages.strip.omni.close();
    Popup::close_all(ctx);
  }

  /// The small layout's player is on screen (not the content area).
  fn player_showing(&self, view: &Snapshot) -> bool {
    self.form.is_small() && self.screen == Screen::Player && self.pages_showing(view)
  }

  /// The player has no pages, search box or sheets. A key that wants a page or the search box
  /// takes the window to the content screen first and then runs; the others do nothing there.
  /// Returns whether the key is swallowed.
  fn player_rule(&mut self, cmd: Cmd) -> bool {
    if !self.form.is_small() || self.screen != Screen::Player {
      return false;
    }
    match cmd {
      Cmd::FocusSearch if !self.fullscreen.is_on() => self.screen = Screen::Content,
      Cmd::Lyrics
      | Cmd::Visualizer
      | Cmd::Party
      | Cmd::HostParty
      | Cmd::JoinParty
      | Cmd::Home
      | Cmd::Library
      | Cmd::LikedSongs => self.screen = Screen::Content,
      Cmd::Cheat | Cmd::Preferences | Cmd::FocusFilter | Cmd::GoForward | Cmd::FocusSearch => {
        return true
      }
      Cmd::Escape | Cmd::GoBack => return !self.fullscreen.is_on(),
      _ => {}
    }
    false
  }

  /// What a click in the small layout asked for: Browse opens the content screen, the strip
  /// goes back to the player.
  fn apply_pick(&mut self, ctx: &Context) {
    match self.bar.take_pick() {
      Some(bar::Pick::Browse) => self.screen = Screen::Content,
      Some(bar::Pick::Player) => self.go_to_player(ctx),
      None => {}
    }
  }

  /// The end of a player frame: the clicks and the window commands its buttons asked for.
  fn finish_small(
    &mut self,
    view: &Snapshot,
    at: Instant,
    ctx: &Context,
    commands: &mut Vec<Command>,
  ) {
    self.apply_pick(ctx);
    let asked: Vec<Cmd> = self
      .bar
      .take_asked()
      .into_iter()
      .chain(self.now.take_asked())
      .collect();
    for cmd in asked {
      self.run(cmd, view, at, ctx, commands);
    }
    self.open_asked(view, at, ctx, commands);
  }

  /// Opens the pages a left column row's menu asked for (Go to artist, Go to album); the small
  /// layout's queue is on the player screen, so it leaves for the content screen first.
  fn open_asked(&mut self, view: &Snapshot, at: Instant, ctx: &Context, out: &mut Vec<Command>) {
    let cards: Vec<Card> = self
      .now
      .take_opens()
      .into_iter()
      .chain(self.bar.take_opens())
      .collect();
    for card in cards {
      self.open_card(&card, view, at, ctx, out);
    }
  }

  /// Opens a card's page from outside the pages and brings it to the front: what lies over the
  /// content area (the sheet, the fullscreen view, the small layout's player) gives way.
  fn open_card(
    &mut self,
    card: &Card,
    view: &Snapshot,
    at: Instant,
    ctx: &Context,
    out: &mut Vec<Command>,
  ) {
    let Some(page) = crate::egui_ui::pages::Pick::page(card) else {
      return;
    };
    self.prefs.close(ctx);
    self.fullscreen.leave(ctx);
    if self.form.is_small() {
      self.screen = Screen::Content;
    }
    out.extend(self.content.pages.open(page, view, at));
  }

  /// A dialog, a menu or the big image is open over the window: Escape is its own to take.
  fn escape_held(&self, ctx: &Context) -> bool {
    Popup::is_any_open(ctx)
      || self.manage.is_open()
      || self.info.is_open()
      || crate::egui_ui::widgets::image_open(ctx)
  }

  /// What any region may have asked to show over the window: the dialogs, the cheat sheet, the
  /// ghost of dragged tracks and the big image. Every layout ends its frame with this, so a menu
  /// line never waits for another layout to show what it opens.
  fn overlays(
    &mut self,
    ctx: &Context,
    palette: &style::Palette,
    view: &Snapshot,
    covers: &Covers,
    at: Instant,
    out: &mut Vec<Command>,
  ) {
    out.extend(self.manage.show(ctx, palette));
    self.track_info(ctx, palette, view, covers, at, out);
    if self.cheat && cheat::show(ctx, palette) {
      self.cheat = false;
    }
    // The ghost of dragged tracks follows the pointer over everything but the big image.
    super::widgets::dnd::ghost(ctx, covers, palette);
    // The big image view goes over everything else.
    super::widgets::image_viewer(ctx, palette, covers);
    self.typing = ctx.text_edit_focused();
  }

  /// The description a dialog waits for arrived (or could not be read).
  pub fn description_read(&mut self, playlist: &str, text: Result<String, String>) {
    self.manage.description_read(playlist, text);
  }

  /// The Track info dialog: its request for details goes out, and a chosen artist or album opens.
  fn track_info(
    &mut self,
    ctx: &Context,
    palette: &style::Palette,
    view: &Snapshot,
    covers: &Covers,
    at: Instant,
    out: &mut Vec<Command>,
  ) {
    out.extend(crate::egui_ui::widgets::pending::take(ctx));
    let done = self.info.show(ctx, palette, view, covers);
    out.extend(done.commands);
    if let Some(card) = done.open {
      self.open_card(&card, view, at, ctx, out);
    }
  }

  /// Back to the player screen; what is open over the content area closes with it.
  fn go_to_player(&mut self, ctx: &Context) {
    self.screen = Screen::Player;
    self.close_overlays(ctx);
  }

  /// Runs what a key or the search box's command list asked for.
  fn run(&mut self, cmd: Cmd, view: &Snapshot, at: Instant, ctx: &Context, out: &mut Vec<Command>) {
    if self.player_rule(cmd) {
      return;
    }
    if self.cheat {
      // Over the sheet only its own key works; Escape and a click outside close it themselves.
      if cmd == Cmd::Cheat {
        self.cheat = false;
      }
      return;
    }
    if self.fullscreen.is_on() {
      match cmd {
        // It closes what is open over the view first.
        Cmd::Escape if self.escape_held(ctx) => return,
        // Back from the view only leaves it; there is no page ahead of it.
        Cmd::Fullscreen | Cmd::Escape | Cmd::GoBack => {
          self.fullscreen.leave(ctx);
          ctx.request_repaint();
          return;
        }
        // Their targets are not on screen.
        Cmd::GoForward
        | Cmd::FocusSearch
        | Cmd::FocusFilter
        | Cmd::ShowQueue
        | Cmd::ShowHistory
        | Cmd::Devices => return,
        // A page of the window: the view ends and the page opens.
        Cmd::Lyrics
        | Cmd::Visualizer
        | Cmd::Home
        | Cmd::Library
        | Cmd::LikedSongs
        | Cmd::Party
        | Cmd::HostParty
        | Cmd::JoinParty => self.fullscreen.leave(ctx),
        _ => {}
      }
    }
    if cmd == Cmd::LeaveParty {
      self.content.pages.note_party_leave(view);
    }
    if let Some(action) = cmd.action() {
      // Before the engine runs there is nobody to answer; the action would only wait in line.
      if *view.phase == Phase::Running {
        out.push(Command::act(action));
      }
      return;
    }
    let pages = self.pages_showing(view);
    if self.form.is_small()
      && pages
      && matches!(cmd, Cmd::Devices | Cmd::ShowQueue | Cmd::ShowHistory)
      && self.screen == Screen::Content
    {
      // The device button and the lists are on the player screen.
      self.go_to_player(ctx);
    }
    let go = |this: &mut State, page: Page, out: &mut Vec<Command>| {
      // As in the mock, going to a page closes the sheet.
      this.prefs.close(ctx);
      out.extend(this.content.pages.open(page, view, at));
    };
    match cmd {
      Cmd::FocusSearch if pages => self.content.pages.strip.omni.focus(),
      Cmd::FocusFilter if pages => self.content.pages.focus_filter(ctx),
      Cmd::ShowQueue => self.now.tab = now::Tab::Queue,
      Cmd::ShowHistory => self.now.tab = now::Tab::History,
      Cmd::Devices => bar::toggle_devices(ctx, out),
      Cmd::Cheat => self.cheat = true,
      Cmd::Preferences if *view.phase == Phase::Running => self.prefs.toggle(ctx),
      // Escape and Back close the sheet before anything else: it is the thing on top.
      Cmd::Escape | Cmd::GoBack
        if self.prefs.open && !self.prefs.editing() && !Popup::is_any_open(ctx) =>
      {
        self.prefs.close(ctx);
      }
      Cmd::Lyrics => go(self, Page::Lyrics, out),
      Cmd::Visualizer => go(self, Page::Visualizer, out),
      Cmd::VizStyle => out.push(Command::ToggleVizStyle),
      Cmd::GlowStyle => out.push(Command::CycleGlowStyle),
      Cmd::Party => go(self, Page::Party, out),
      Cmd::HostParty => {
        go(self, Page::Party, out);
        if *view.phase == Phase::Running && view.party.is_idle() {
          out.push(Command::DismissError);
          out.push(Command::act(Action::StartParty));
        }
      }
      Cmd::JoinParty => {
        go(self, Page::Party, out);
        self.content.pages.focus_party_code();
      }
      Cmd::Fullscreen if pages => {
        // The mock's route change: the sheet does not wait behind the view.
        self.prefs.close(ctx);
        self.fullscreen.enter(ctx);
      }
      // The mock: on the lyrics page `f` resumes following, anywhere else it likes the track.
      Cmd::LikeOrFollow => {
        if pages && *self.content.pages.nav.current() == Page::Lyrics {
          self.content.pages.resume_lyrics();
        } else if *view.phase == Phase::Running {
          out.push(Command::act(Action::ToggleSaveCurrentItem));
        }
      }
      Cmd::Escape => {
        // A selection in a list on screen takes the Escape that clears it.
        let taken = self.escape_held(ctx)
          || self.content.pages.escape_taken()
          || crate::egui_ui::widgets::select::clear_for_escape(ctx);
        if pages && !taken {
          if self.content.pages.lyrics_paused() {
            self.content.pages.resume_lyrics();
          } else if *self.content.pages.nav.current() != Page::Home {
            out.extend(self.content.pages.back(view, at));
          } else if self.form.is_small() {
            // Nothing left to go back to: the way out of the small layout's content screen.
            self.go_to_player(ctx);
          }
        }
      }
      Cmd::Home => go(self, Page::Home, out),
      Cmd::Library => go(self, Page::Library, out),
      Cmd::LikedSongs => go(self, Page::LikedSongs, out),
      Cmd::GoBack => out.extend(self.content.pages.back(view, at)),
      Cmd::GoForward => out.extend(self.content.pages.forward(view, at)),
      Cmd::Colour(colouring) => out.push(Command::Colour(colouring)),
      _ => {}
    }
    // The effect shows in the next frame.
    ctx.request_repaint();
  }
}

#[allow(clippy::too_many_arguments)]
pub fn show(
  ui: &mut Ui,
  view: &Snapshot,
  state: &mut State,
  covers: &Covers,
  theme: &Theme,
  lyrics_offset_ms: i64,
  colouring: Colouring,
  viz: &VizEnv,
  at: Instant,
) -> Vec<Command> {
  let mut commands = Vec::new();
  now::next::preload(view, covers, at, &mut state.preloaded);
  state.fullscreen.settle(ui.ctx());
  state.follow_size(ui.ctx());
  crate::egui_ui::pages::playlist_manage::share(ui.ctx(), view);
  // A wheel scroll stays with the area it started in, whatever the pointer moves over after.
  let left_edge = if state.form.is_small() {
    0.0
  } else {
    left_width(ui.ctx().content_rect().width())
  };
  scroll::gate(ui.ctx(), &mut state.scroll, left_edge);
  crate::egui_ui::pagescroll::take_keys(ui.ctx());
  // The keys go first, so a widget that still holds the focus never also acts on them.
  for cmd in keys::poll(ui.ctx(), state.typing) {
    state.run(cmd, view, at, ui.ctx(), &mut commands);
  }
  // While the Lyrics page is the one on screen, the surfaces round it take its dark tone, so the
  // window reads as one surface; the fullscreen view and the other pages keep the cover colours.
  let lyrics_visible = state.pages_showing(view)
    && !state.player_showing(view)
    && !state.fullscreen.is_on()
    && *state.content.pages.nav.current() == Page::Lyrics;
  // The mean colour of the backdrop image the page draws (a lookup: it was made with the image).
  let mean = lyrics_visible
    .then(|| view.playback.item.as_ref()?.image_url.as_deref())
    .flatten()
    .and_then(|url| covers.backdrop_mean(url));
  // Subtle toned-down colour everywhere (`theme::subtle`); on the Lyrics page it is the page's own
  // backdrop tone above. Colorful has no tone there: the page recolours like the others.
  let subtle = ui.ctx().animate_bool_with_time(
    Id::unique("colour-amount"),
    theme.amount == ColourAmount::Subtle,
    AMOUNT_FADE,
  );
  let tone = state
    .surround
    .get_or_insert_with(|| Surround::new(at))
    .frame(
      ui.ctx(),
      lyrics_visible && theme.amount == ColourAmount::Subtle,
      theme.track.as_ref(),
      mean,
      at,
    );
  let themed = Theme {
    app: tone.apply(&theme::subtle(&theme.app, subtle)),
    page: tone.apply(&theme::subtle(&theme.page, subtle)),
    fullscreen: theme::subtle(&theme.fullscreen, subtle),
    ..*theme
  };
  let theme = &themed;
  let palette = &theme.app;
  {
    // Links and selections are egui's own widgets: they take the accent too. This frame's root
    // `Ui` has its own copy of the style; the context's is what popups and tooltips start from.
    let (link, selection) = (palette.highlight_text, palette.accent.gamma_multiply(0.45));
    let visuals = &mut ui.style_mut().visuals;
    visuals.hyperlink_color = link;
    visuals.selection.bg_fill = selection;
    if state.tint != Some((link, selection)) {
      state.tint = Some((link, selection));
      ui.ctx().all_styles_mut(|style| {
        style.visuals.hyperlink_color = link;
        style.visuals.selection.bg_fill = selection;
      });
    }
  }
  if state.fullscreen.is_on() {
    let lyrics = LyricsEnv {
      track: theme.track,
      offset_ms: lyrics_offset_ms,
    };
    state.fullscreen.show(ui, view, covers, &lyrics, viz, at);
    if state.fullscreen.is_on() {
      // The bar over the scene always wears the playing track's colours, whatever the source is.
      fullscreen_bar(
        ui,
        view,
        state,
        covers,
        &theme.fullscreen,
        at,
        &mut commands,
      );
      // Above the progress line, and above the bar while it is shown.
      let lift = 30.0 + (BAR_HEIGHT + toast::BAR_GAP - 30.0) * state.fullscreen.controls_amount();
      state.show_toast(ui.ctx(), palette, view, 0.0, lift, &mut commands);
      state.overlays(ui.ctx(), palette, view, covers, at, &mut commands);
      return commands;
    }
  }
  let hairline = Stroke::new(1.0, palette.hairline);
  // The window's gradient goes under everything; the bar and the column are translucent on it.
  let window = ui.max_rect();
  style::gradient(
    ui.painter(),
    window,
    palette.window_top,
    palette.window_bottom,
  );
  let small_order = state.content.pages.library.order();
  state.follow_page();
  if state.player_showing(view) {
    // The pages, the strip and the sheets are not on screen; the visualizer is not watched.
    viz.slot.unwatch();
    CentralPanel::default()
      .frame(style::small_frame())
      .show(ui, |ui| {
        commands.extend(bar::small::show(
          ui,
          view,
          &mut state.bar,
          &mut state.now,
          covers,
          palette,
          small_order,
          at,
        ));
      });
    state.finish_small(view, at, ui.ctx(), &mut commands);
    state.show_toast(ui.ctx(), palette, view, 0.0, toast::BAR_GAP, &mut commands);
    state.overlays(ui.ctx(), palette, view, covers, at, &mut commands);
    return commands;
  }
  // Panels take their space from the parent in the order they are shown: the bar first, so it
  // spans the window; then the column above it; the content area gets what is left.
  // A small window that has no player to show yet (the boot screen) keeps only the content area.
  if !state.form.is_small() {
    let bar = Panel::bottom("bar")
      .exact_size(BAR_HEIGHT)
      .resizable(false)
      .show_separator_line(false)
      .frame(style::bar_frame(palette))
      .show(ui, |ui| {
        commands.extend(bar::show(ui, view, &mut state.bar, covers, palette, at));
      });
    let top = bar.response.rect;
    ui.painter().hline(top.x_range(), top.top() + 0.5, hairline);
    let order = state.content.pages.library.order();
    state.now.playlists_tab = state.content.pages.library.tab;
    let column = Panel::left("now")
      .exact_size(left_width(ui.ctx().content_rect().width()))
      .resizable(false)
      .show_separator_line(false)
      .frame(style::side_frame(palette))
      .show(ui, |ui| {
        commands.extend(now::show(ui, view, &mut state.now, covers, palette, order));
      });
    let side = column.response.rect;
    ui.painter()
      .vline(side.right() - 0.5, side.y_range(), hairline);
  } else if state.pages_showing(view) {
    // The small layout's content screen: the now-playing strip under the pages.
    let strip = Panel::bottom("strip")
      .exact_size(bar::small::STRIP_HEIGHT)
      .resizable(false)
      .show_separator_line(false)
      .frame(style::bar_frame(palette))
      .show(ui, |ui| {
        commands.extend(bar::small::strip(ui, view, &mut state.bar, covers, palette));
      });
    let top = strip.response.rect;
    ui.painter().hline(top.x_range(), top.top() + 0.5, hairline);
  }
  let page_before = state.content.pages.nav.current().clone();
  CentralPanel::default()
    .frame(style::content_frame())
    .show(ui, |ui| {
      // An open page with a palette of its own paints its gradient over the content area; as in
      // the mock it runs on under the bar, so the area ends short of the gradient's bottom.
      let page = &theme.page;
      if page != palette {
        // The whole panel, its top margin included: painted over the margin's band only the
        // window's gradient (the track's colours) would show along the top edge.
        let area = page_gradient_area(ui.max_rect(), style::content_frame().inner_margin);
        let rise = area.height() / (area.height() + BAR_HEIGHT);
        let bottom = style::mix(page.window_top, page.window_bottom, rise);
        style::gradient(ui.painter(), area, page.window_top, bottom);
      }
      // The pages draw with the page's palette: the app's own unless the open page tints it.
      commands.extend(content::show(
        ui,
        view,
        &mut state.content,
        covers,
        page,
        &LyricsEnv {
          track: theme.track,
          offset_ms: lyrics_offset_ms,
        },
        viz,
        at,
      ));
    });
  // A page opened from the strip or a card closes the sheet too, as in the mock.
  if std::mem::take(&mut state.content.open_prefs) {
    state.prefs.open_on(ui.ctx(), prefs::Leaf::Engine);
  } else if *state.content.pages.nav.current() != page_before {
    state.prefs.close(ui.ctx());
  }
  if *view.phase == Phase::Running {
    let env = prefs::Env {
      colouring,
      lyrics_offset_ms,
      viz_style: viz.style,
      smoothing: viz.smoothing,
      glow_style: viz.glow,
      page: state.content.pages.nav.current(),
      folders_first: state.content.pages.library.folders_first,
      tab: state.content.pages.library.tab,
      local: state.content.pages.library.local,
      resolved: theme.resolved,
      amount: theme.amount,
    };
    let sheet = prefs::show(ui.ctx(), view, &mut state.prefs, palette, &env);
    commands.extend(sheet.commands);
    if sheet.close {
      state.prefs.close(ui.ctx());
    }
    for cmd in sheet.asked {
      state.run(cmd, view, at, ui.ctx(), &mut commands);
    }
  }
  state.apply_pick(ui.ctx());
  let (left, under) = if !state.form.is_small() {
    (left_width(ui.ctx().content_rect().width()), BAR_HEIGHT)
  } else if state.pages_showing(view) {
    (0.0, bar::small::STRIP_HEIGHT)
  } else {
    (0.0, 0.0)
  };
  state.show_toast(
    ui.ctx(),
    palette,
    view,
    left,
    under + toast::BAR_GAP,
    &mut commands,
  );
  for cmd in state
    .content
    .pages
    .take_asked()
    .into_iter()
    .chain(state.bar.take_asked())
    .chain(state.now.take_asked())
  {
    state.run(cmd, view, at, ui.ctx(), &mut commands);
  }
  state.open_asked(view, at, ui.ctx(), &mut commands);
  state.overlays(ui.ctx(), palette, view, covers, at, &mut commands);
  commands
}

/// How far above the bar the volume card reaches: the pointer over it keeps the bar shown.
const FULLSCREEN_BAR_REACH: f32 = 140.0;

/// The normal player bar over the fullscreen scene while the view shows its controls (the same
/// `bar::show` as the bottom bar, not a copy). It fades and rises in with the pointer and goes
/// again after the idle time; it stays while the pointer is over it (or the volume card above
/// it), a slider or the cover is being dragged, or a popup or dialog is open. What its buttons asked for
/// (Lyrics, the fullscreen button) runs here, since the fullscreen view skips the normal drain.
fn fullscreen_bar(
  ui: &mut Ui,
  view: &Snapshot,
  state: &mut State,
  covers: &Covers,
  palette: &style::Palette,
  at: Instant,
  commands: &mut Vec<Command>,
) {
  let ctx = ui.ctx().clone();
  let amount = state.fullscreen.controls_amount();
  if amount > 0.01 && *view.phase == Phase::Running {
    let screen = ctx.content_rect();
    let rise = (1.0 - amount) * 24.0;
    let size = vec2(screen.width(), BAR_HEIGHT);
    let at_rest = Rect::from_min_size(
      eframe::egui::pos2(screen.left(), screen.bottom() - BAR_HEIGHT),
      size,
    );
    Area::new(Id::unique("fullscreen-bar"))
      .order(Order::Foreground)
      .fixed_pos(at_rest.min + vec2(0.0, rise))
      .constrain(false)
      .show(&ctx, |ui| {
        ui.multiply_opacity(amount);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        ui.painter()
          .rect_filled(rect, 0.0, Color32::from_black_alpha(0xd0));
        ui.painter().rect_filled(rect, 0.0, palette.bar);
        let mut inner = ui.new_child(UiBuilder::new().max_rect(rect));
        commands.extend(bar::show(
          &mut inner,
          view,
          &mut state.bar,
          covers,
          palette,
          at,
        ));
      });
    let zone = Rect::from_min_max(at_rest.min - vec2(0.0, FULLSCREEN_BAR_REACH), at_rest.max);
    let over = ctx
      .input(|input| input.pointer.hover_pos())
      .is_some_and(|p| zone.contains(p));
    let hold = over || ctx.dragged_id().is_some() || state.escape_held(&ctx) || state.cheat;
    state.fullscreen.hold_controls(hold);
  } else {
    state.fullscreen.hold_controls(false);
  }
  let asked = state.bar.take_asked();
  for cmd in asked {
    state.run(cmd, view, at, &ctx, commands);
  }
  state.open_asked(view, at, &ctx, commands);
}

/// The rectangle a page's own gradient covers: the content panel including the margin its frame
/// leaves round `inner` (the frame's top margin is the band above the strip).
fn page_gradient_area(inner: Rect, margin: Margin) -> Rect {
  Rect::from_min_max(
    inner.min - eframe::egui::vec2(f32::from(margin.left), f32::from(margin.top)),
    inner.max + eframe::egui::vec2(f32::from(margin.right), f32::from(margin.bottom)),
  )
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::action::Action;
  use crate::egui_ui::settings::Colouring;
  use eframe::egui::Context;
  use std::sync::Arc;

  #[test]
  fn the_pages_gradient_reaches_the_window_top_edge_over_the_frames_margin() {
    let inner = Rect::from_min_max(
      eframe::egui::pos2(280.0, 16.0),
      eframe::egui::pos2(1000.0, 700.0),
    );
    let area = page_gradient_area(inner, style::content_frame().inner_margin);
    assert_eq!(area.top(), 0.0, "no band of the window's gradient above it");
    assert_eq!(
      (area.left(), area.right(), area.bottom()),
      (280.0, 1000.0, 700.0)
    );
  }

  fn running() -> Snapshot {
    Snapshot {
      phase: Arc::new(Phase::Running),
      ..Snapshot::default()
    }
  }

  /// Runs `cmd` on `state` and returns what it asked the engine for.
  fn run(state: &mut State, view: &Snapshot, cmd: Cmd) -> Vec<Command> {
    let mut out = Vec::new();
    state.run(cmd, view, Instant::now(), &Context::default(), &mut out);
    out
  }

  #[test]
  fn the_transport_commands_become_their_engine_actions_once_the_engine_runs() {
    let cases = [
      (Cmd::PlayPause, Action::TogglePlayback),
      (Cmd::Next, Action::NextTrack),
      (Cmd::Previous, Action::PreviousTrack),
      (Cmd::SeekBack, Action::SeekBackward),
      (Cmd::SeekForward, Action::SeekForward),
      (Cmd::VolumeUp, Action::VolumeUp),
      (Cmd::VolumeDown, Action::VolumeDown),
      (Cmd::Like, Action::ToggleSaveCurrentItem),
      (Cmd::Shuffle, Action::ToggleShuffle),
      (Cmd::Repeat, Action::CycleRepeat),
      (Cmd::ClearQueue, Action::ClearQueue),
    ];
    for (cmd, action) in cases {
      let mut state = State::default();
      assert_eq!(run(&mut state, &running(), cmd), vec![Command::act(action)]);
      // Before the engine runs there is nobody to answer: nothing is queued up for later.
      assert!(run(&mut state, &Snapshot::default(), cmd).is_empty());
    }
  }

  #[test]
  fn the_colouring_commands_send_the_mode_to_save() {
    let mut state = State::default();
    for mode in [
      Colouring::PlaylistAndTrack,
      Colouring::PlaylistFirst,
      Colouring::Track,
      Colouring::Off,
    ] {
      assert_eq!(
        run(&mut state, &running(), Cmd::Colour(mode)),
        vec![Command::Colour(mode)]
      );
    }
  }

  #[test]
  fn the_navigation_commands_open_pages_and_walk_the_history() {
    let mut state = State::default();
    let view = running();
    run(&mut state, &view, Cmd::Library);
    assert_eq!(*state.content.pages.nav.current(), Page::Library);
    run(&mut state, &view, Cmd::LikedSongs);
    assert_eq!(*state.content.pages.nav.current(), Page::LikedSongs);
    run(&mut state, &view, Cmd::GoBack);
    assert_eq!(*state.content.pages.nav.current(), Page::Library);
    run(&mut state, &view, Cmd::GoForward);
    assert_eq!(*state.content.pages.nav.current(), Page::LikedSongs);
    run(&mut state, &view, Cmd::Home);
    assert_eq!(*state.content.pages.nav.current(), Page::Home);
  }

  #[test]
  fn the_visualizer_command_opens_its_page_and_the_style_command_asks_for_the_switch() {
    let mut state = State::default();
    let view = running();
    assert!(run(&mut state, &view, Cmd::Visualizer).is_empty());
    assert_eq!(*state.content.pages.nav.current(), Page::Visualizer);
    assert_eq!(
      run(&mut state, &view, Cmd::VizStyle),
      vec![Command::ToggleVizStyle]
    );
  }

  #[test]
  fn the_queue_and_history_keys_pick_the_left_column_list() {
    let mut state = State::default();
    run(&mut state, &running(), Cmd::ShowHistory);
    assert_eq!(state.now.tab, now::Tab::History);
    run(&mut state, &running(), Cmd::ShowQueue);
    assert_eq!(state.now.tab, now::Tab::Queue);
  }

  #[test]
  fn the_search_key_focuses_the_box_but_not_behind_the_boot_screen() {
    let mut state = State::default();
    run(&mut state, &Snapshot::default(), Cmd::FocusSearch);
    assert!(!state.content.pages.strip.omni.wants_focus());
    run(&mut state, &running(), Cmd::FocusSearch);
    assert!(state.content.pages.strip.omni.wants_focus());
  }

  #[test]
  fn the_cheat_sheet_opens_from_a_command_and_the_help_key_closes_it_while_nothing_else_works() {
    let mut state = State::default();
    let view = running();
    run(&mut state, &view, Cmd::Cheat);
    assert!(state.cheat);
    // Over the sheet the other keys do nothing.
    assert!(run(&mut state, &view, Cmd::PlayPause).is_empty());
    run(&mut state, &view, Cmd::Library);
    assert_eq!(*state.content.pages.nav.current(), Page::Home);
    run(&mut state, &view, Cmd::Cheat);
    assert!(!state.cheat);
  }

  #[test]
  fn escape_goes_back_a_page_but_not_off_home_nor_over_the_cheat_sheet() {
    let mut state = State::default();
    let view = running();
    run(&mut state, &view, Cmd::Escape);
    assert_eq!(*state.content.pages.nav.current(), Page::Home);
    run(&mut state, &view, Cmd::Library);
    state.cheat = true;
    run(&mut state, &view, Cmd::Escape);
    assert_eq!(*state.content.pages.nav.current(), Page::Library);
    state.cheat = false;
    run(&mut state, &view, Cmd::Escape);
    assert_eq!(*state.content.pages.nav.current(), Page::Home);
  }

  #[test]
  fn escape_over_a_playlist_dialog_does_not_also_leave_the_page() {
    let mut state = State::default();
    let view = running();
    run(&mut state, &view, Cmd::Library);
    state
      .manage
      .open_delete_for_test(crate::egui_ui::pages::playlist_manage::Playlist {
        uri: "spotify:playlist:x".into(),
        name: "X".into(),
        owned: true,
      });
    run(&mut state, &view, Cmd::Escape);
    assert_eq!(*state.content.pages.nav.current(), Page::Library);
  }

  #[test]
  fn the_preferences_command_opens_the_sheet_and_escape_or_back_close_it_before_leaving_a_page() {
    let mut state = State::default();
    let view = running();
    run(&mut state, &view, Cmd::Library);
    run(&mut state, &view, Cmd::Preferences);
    assert!(state.prefs.open);
    run(&mut state, &view, Cmd::Escape);
    assert!(!state.prefs.open);
    assert_eq!(*state.content.pages.nav.current(), Page::Library);
    // The command toggles; Back leaves the sheet and not the page, too.
    run(&mut state, &view, Cmd::Preferences);
    run(&mut state, &view, Cmd::Preferences);
    assert!(!state.prefs.open);
    run(&mut state, &view, Cmd::Preferences);
    run(&mut state, &view, Cmd::GoBack);
    assert!(!state.prefs.open);
    assert_eq!(*state.content.pages.nav.current(), Page::Library);
    // Going to a page closes it, as in the mock.
    run(&mut state, &view, Cmd::Preferences);
    run(&mut state, &view, Cmd::Lyrics);
    assert!(!state.prefs.open);
    assert_eq!(*state.content.pages.nav.current(), Page::Lyrics);
    // The fullscreen view closes it too.
    run(&mut state, &view, Cmd::Preferences);
    run(&mut state, &view, Cmd::Fullscreen);
    assert!(!state.prefs.open);
    assert!(state.fullscreen.is_on());
  }

  #[test]
  fn the_preferences_command_does_nothing_before_the_engine_runs() {
    let mut state = State::default();
    run(&mut state, &Snapshot::default(), Cmd::Preferences);
    assert!(!state.prefs.open);
  }

  #[test]
  fn escape_leaves_the_sheet_alone_while_the_soloist_key_is_being_edited() {
    let mut state = State::default();
    let view = running();
    run(&mut state, &view, Cmd::Preferences);
    state.prefs.soloist = crate::egui_ui::soloist::State::editing_with("x");
    run(&mut state, &view, Cmd::Escape);
    assert!(state.prefs.open);
  }

  #[test]
  fn the_left_column_is_250_wide_up_to_1000_and_280_above() {
    assert_eq!(left_width(999.0), 250.0);
    assert_eq!(left_width(1000.0), 250.0);
    assert_eq!(left_width(1001.0), 280.0);
    assert_eq!(left_width(1200.0), 280.0);
    assert_eq!(left_width(600.0), 250.0);
  }

  #[test]
  fn the_fullscreen_command_toggles_the_mode_and_asks_the_window_for_it() {
    use eframe::egui::{RawInput, ViewportCommand, ViewportId};
    let ctx = Context::default();
    let mut state = State::default();
    let view = running();
    let run_in_frame = |state: &mut State, cmd: Cmd| {
      let mut out = Vec::new();
      let mut output = ctx.run_ui(RawInput::default(), |ui| {
        state.run(cmd, &view, Instant::now(), ui.ctx(), &mut out);
      });
      output.textures_delta.clear();
      let mut sent = output.viewport_output[&ViewportId::ROOT].commands.clone();
      sent.retain(|command| matches!(command, ViewportCommand::Fullscreen(_)));
      sent
    };
    let sent = run_in_frame(&mut state, Cmd::Fullscreen);
    assert!(state.fullscreen.is_on());
    assert!(matches!(sent[..], [ViewportCommand::Fullscreen(true)]));
    let sent = run_in_frame(&mut state, Cmd::Fullscreen);
    assert!(!state.fullscreen.is_on());
    assert!(matches!(sent[..], [ViewportCommand::Fullscreen(false)]));
    // Not behind the boot screen.
    run(&mut state, &Snapshot::default(), Cmd::Fullscreen);
    assert!(!state.fullscreen.is_on());
  }

  #[test]
  fn escape_leaves_the_fullscreen_view_before_anything_else_and_does_not_go_back() {
    let mut state = State::default();
    let view = running();
    run(&mut state, &view, Cmd::Library);
    run(&mut state, &view, Cmd::Fullscreen);
    assert!(state.fullscreen.is_on());
    run(&mut state, &view, Cmd::Escape);
    assert!(!state.fullscreen.is_on());
    assert_eq!(*state.content.pages.nav.current(), Page::Library);
    run(&mut state, &view, Cmd::Escape);
    assert_eq!(*state.content.pages.nav.current(), Page::Home);
  }

  #[test]
  fn entering_and_leaving_the_fullscreen_view_adds_nothing_to_the_history() {
    let mut state = State::default();
    let view = running();
    run(&mut state, &view, Cmd::Library);
    let before = state.content.pages.nav.current().clone();
    run(&mut state, &view, Cmd::Fullscreen);
    run(&mut state, &view, Cmd::Fullscreen);
    assert_eq!(*state.content.pages.nav.current(), before);
    // Back goes to Home, not to a fullscreen entry.
    run(&mut state, &view, Cmd::GoBack);
    assert_eq!(*state.content.pages.nav.current(), Page::Home);
    run(&mut state, &view, Cmd::GoBack);
    assert_eq!(*state.content.pages.nav.current(), Page::Home);
  }

  #[test]
  fn back_in_the_fullscreen_view_only_leaves_it_and_forward_does_nothing() {
    let mut state = State::default();
    let view = running();
    run(&mut state, &view, Cmd::Library);
    run(&mut state, &view, Cmd::LikedSongs);
    run(&mut state, &view, Cmd::Fullscreen);
    run(&mut state, &view, Cmd::GoBack);
    assert!(!state.fullscreen.is_on());
    assert_eq!(*state.content.pages.nav.current(), Page::LikedSongs);
    run(&mut state, &view, Cmd::Fullscreen);
    run(&mut state, &view, Cmd::GoForward);
    assert!(state.fullscreen.is_on());
  }

  #[test]
  fn a_page_key_ends_the_fullscreen_view_and_opens_the_page() {
    let mut state = State::default();
    let view = running();
    run(&mut state, &view, Cmd::Fullscreen);
    run(&mut state, &view, Cmd::Lyrics);
    assert!(!state.fullscreen.is_on());
    assert_eq!(*state.content.pages.nav.current(), Page::Lyrics);
    // The search key has no target over the view and does nothing.
    run(&mut state, &view, Cmd::Fullscreen);
    run(&mut state, &view, Cmd::FocusSearch);
    assert!(state.fullscreen.is_on());
    assert!(!state.content.pages.strip.omni.wants_focus());
  }

  /// One whole frame of the shell, for the watch tests.
  fn shell_frame(state: &mut State, slot: &crate::egui_ui::viz::VizSlot, ctx: &Context) {
    use crate::egui_ui::pages::VizEnv;
    use crate::egui_ui::settings::VizStyle;
    use crate::egui_ui::style::Palette;
    let view = running();
    let theme = Theme {
      app: Palette::NEUTRAL,
      page: Palette::NEUTRAL,
      fullscreen: Palette::NEUTRAL,
      track: None,
      resolved: Default::default(),
      amount: Default::default(),
    };
    let viz = VizEnv {
      slot,
      style: VizStyle::Bars,
      synthetic: None,
      smoothing: crate::egui_ui::settings::VizSmoothing::Medium,
      glow: crate::egui_ui::settings::GlowStyle::Smooth,
    };
    let covers = Covers::off();
    let mut output = ctx.run_ui(eframe::egui::RawInput::default(), |ui| {
      show(
        ui,
        &view,
        state,
        &covers,
        &theme,
        0,
        Colouring::PlaylistFirst,
        &viz,
        Instant::now(),
      );
    });
    output.textures_delta.clear();
  }

  #[test]
  fn the_fullscreen_view_watches_the_visualizer_slot_and_leaving_to_another_page_unwatches() {
    let ctx = Context::default();
    super::super::style::install(&ctx);
    let slot = crate::egui_ui::viz::VizSlot::default();
    let mut state = State::default();
    let view = running();
    run(&mut state, &view, Cmd::Library);
    run(&mut state, &view, Cmd::Fullscreen);
    shell_frame(&mut state, &slot, &ctx);
    assert!(
      slot.watched(Instant::now()),
      "the view is a visualizer on screen"
    );
    run(&mut state, &view, Cmd::Escape);
    shell_frame(&mut state, &slot, &ctx);
    assert!(
      !slot.watched(Instant::now()),
      "the Library is no visualizer"
    );
  }

  /// Runs `frames` whole frames of the shell in a window `width` by `height` and returns the
  /// commands of the last one, with the time moving on by a second a frame.
  fn frames_at(
    state: &mut State,
    ctx: &Context,
    size: (f32, f32),
    frames: usize,
  ) -> (Vec<Command>, std::time::Duration) {
    frames_with(state, ctx, size, frames, &running())
  }

  /// `frames_at` for any snapshot; also returns how soon the last frame asked to be drawn again.
  fn frames_with(
    state: &mut State,
    ctx: &Context,
    (width, height): (f32, f32),
    frames: usize,
    view: &Snapshot,
  ) -> (Vec<Command>, std::time::Duration) {
    use crate::egui_ui::pages::VizEnv;
    use crate::egui_ui::settings::VizStyle;
    use crate::egui_ui::style::Palette;
    let slot = crate::egui_ui::viz::VizSlot::default();
    let theme = Theme {
      app: Palette::NEUTRAL,
      page: Palette::NEUTRAL,
      fullscreen: Palette::NEUTRAL,
      track: None,
      resolved: Default::default(),
      amount: Default::default(),
    };
    let viz = VizEnv {
      slot: &slot,
      style: VizStyle::Bars,
      synthetic: None,
      smoothing: crate::egui_ui::settings::VizSmoothing::Medium,
      glow: crate::egui_ui::settings::GlowStyle::Smooth,
    };
    let covers = Covers::off();
    let mut commands = Vec::new();
    let mut delay = std::time::Duration::MAX;
    for k in 0..frames {
      let input = eframe::egui::RawInput {
        screen_rect: Some(eframe::egui::Rect::from_min_size(
          eframe::egui::Pos2::ZERO,
          eframe::egui::vec2(width, height),
        )),
        time: Some(tick()),
        ..Default::default()
      };
      let mut output = ctx.run_ui(input, |ui| {
        commands = show(
          ui,
          view,
          state,
          &covers,
          &theme,
          0,
          Colouring::PlaylistFirst,
          &viz,
          Instant::now(),
        );
      });
      output.textures_delta.clear();
      delay = output.viewport_output[&eframe::egui::ViewportId::ROOT].repaint_delay;
    }
    (commands, delay)
  }

  fn drawn(ctx: &Context, id: &str) -> bool {
    ctx.read_response(eframe::egui::Id::unique(id)).is_some()
  }

  fn fresh_ctx() -> Context {
    let ctx = Context::default();
    super::super::style::install(&ctx);
    ctx
  }

  #[test]
  fn a_playing_home_page_asks_for_no_immediate_frame_once_it_has_settled() {
    use crate::egui_ui::model::NowPlaying;
    let mut view = running();
    Arc::make_mut(&mut view.playback).item = Some(NowPlaying {
      title: "Song".into(),
      artists: vec!["Artist".into()],
      album: "Album".into(),
      image_url: None,
      duration_ms: 200_000,
      uri: Some("spotify:track:t".into()),
      is_playing: true,
      is_live: false,
      album_id: None,
      artist_refs: Vec::new(),
    });
    assert!(view.is_playing());
    for size in [(1200.0, 750.0), (360.0, 640.0)] {
      let ctx = fresh_ctx();
      let mut state = State::default();
      // Many frames, so every fade and tween of the first ones is over.
      let (_, delay) = frames_with(&mut state, &ctx, size, 60, &view);
      assert!(
        delay >= std::time::Duration::from_millis(100),
        "{size:?}: a playing page asks to be drawn again after {delay:?}"
      );
    }
  }

  #[test]
  fn the_small_layout_draws_the_transport_and_no_tabs_or_search_and_the_normal_one_does() {
    let ctx = fresh_ctx();
    let mut small = State::default();
    frames_at(&mut small, &ctx, (600.0, 500.0), 3);
    assert!(small.form.is_small());
    assert!(drawn(&ctx, "bar-play") && drawn(&ctx, "bar-seek") && drawn(&ctx, "bar-volume"));
    assert!(drawn(&ctx, "bar-heart") && drawn(&ctx, "bar-fullscreen"));
    assert!(!drawn(&ctx, "omni-edit"));
    assert!(ctx
      .read_response(eframe::egui::Id::unique(("content-tab", "Home")))
      .is_none());

    let ctx = fresh_ctx();
    let mut normal = State::default();
    frames_at(&mut normal, &ctx, (1200.0, 750.0), 3);
    assert!(!normal.form.is_small());
    assert!(drawn(&ctx, "bar-play") && drawn(&ctx, "omni-edit"));
    assert!(ctx
      .read_response(eframe::egui::Id::unique(("content-tab", "Home")))
      .is_some());
  }

  #[test]
  fn between_the_thresholds_the_layout_stays_what_it_came_from() {
    for (from, size, small) in [
      ((1200.0, 750.0), (690.0, 700.0), false),
      ((600.0, 700.0), (690.0, 700.0), true),
      ((1200.0, 750.0), (1200.0, 450.0), false),
      ((1200.0, 400.0), (1200.0, 450.0), true),
    ] {
      let ctx = fresh_ctx();
      let mut state = State::default();
      frames_at(&mut state, &ctx, from, 2);
      frames_at(&mut state, &ctx, size, 2);
      assert_eq!(state.form.is_small(), small, "{from:?} to {size:?}");
    }
  }

  #[test]
  fn growing_back_restores_the_same_page_and_its_history() {
    let ctx = fresh_ctx();
    let mut state = State::default();
    let view = running();
    frames_at(&mut state, &ctx, (1200.0, 750.0), 2);
    run(&mut state, &view, Cmd::Library);
    run(&mut state, &view, Cmd::LikedSongs);
    let before = state.content.pages.nav.clone();
    frames_at(&mut state, &ctx, (500.0, 600.0), 3);
    assert!(state.form.is_small());
    assert_eq!(state.content.pages.nav, before, "kept while small");
    frames_at(&mut state, &ctx, (1200.0, 750.0), 3);
    assert!(!state.form.is_small());
    assert_eq!(state.content.pages.nav, before);
    assert_eq!(*state.content.pages.nav.current(), Page::LikedSongs);
    assert!(state.content.pages.nav.can_back());
  }

  #[test]
  fn going_small_closes_the_preferences_sheet_and_the_cheat_sheet_and_their_keys_stay_inert() {
    let ctx = fresh_ctx();
    let mut state = State::default();
    let view = running();
    frames_at(&mut state, &ctx, (1200.0, 750.0), 2);
    run(&mut state, &view, Cmd::Cheat);
    state.prefs.open(&ctx);
    assert!(state.cheat && state.prefs.open);
    frames_at(&mut state, &ctx, (500.0, 600.0), 2);
    assert!(!state.cheat && !state.prefs.open);
    run(&mut state, &view, Cmd::Preferences);
    run(&mut state, &view, Cmd::Cheat);
    assert!(!state.cheat && !state.prefs.open);
  }

  #[test]
  fn a_paused_small_window_asks_for_no_repaint() {
    let ctx = fresh_ctx();
    let mut state = State::default();
    let (_, delay) = frames_at(&mut state, &ctx, (360.0, 560.0), 12);
    assert_eq!(delay, std::time::Duration::MAX);
  }

  #[test]
  fn the_small_layout_does_not_watch_the_visualizer() {
    let ctx = fresh_ctx();
    let mut state = State::default();
    let view = running();
    run(&mut state, &view, Cmd::Visualizer);
    // `frames_at` makes its own slot, so only the call matters: it must not panic or draw
    // the page; the controls are what is on screen.
    frames_at(&mut state, &ctx, (500.0, 600.0), 2);
    assert!(drawn(&ctx, "bar-play"));
    assert_eq!(*state.content.pages.nav.current(), Page::Visualizer);
  }

  /// Moves the pointer onto `id`'s widget, presses and releases, in a window of `size`; returns
  /// what the frames asked for.
  fn click(
    state: &mut State,
    ctx: &Context,
    size: (f32, f32),
    id: eframe::egui::Id,
  ) -> Vec<Command> {
    use eframe::egui::{Event, PointerButton};
    let at = ctx
      .read_response(id)
      .expect("the widget was drawn")
      .rect
      .center();
    let press = |pressed| Event::PointerButton {
      pos: at,
      button: PointerButton::Primary,
      pressed,
      modifiers: eframe::egui::Modifiers::NONE,
    };
    let mut sent = Vec::new();
    for events in [
      vec![Event::PointerMoved(at)],
      vec![press(true)],
      vec![press(false)],
      vec![],
    ] {
      let input = eframe::egui::RawInput {
        screen_rect: Some(eframe::egui::Rect::from_min_size(
          eframe::egui::Pos2::ZERO,
          eframe::egui::vec2(size.0, size.1),
        )),
        events,
        time: Some(tick()),
        ..Default::default()
      };
      let view = running();
      let slot = crate::egui_ui::viz::VizSlot::default();
      let theme = Theme {
        app: crate::egui_ui::style::Palette::NEUTRAL,
        page: crate::egui_ui::style::Palette::NEUTRAL,
        fullscreen: crate::egui_ui::style::Palette::NEUTRAL,
        track: None,
        resolved: Default::default(),
        amount: Default::default(),
      };
      let viz = VizEnv {
        slot: &slot,
        style: crate::egui_ui::settings::VizStyle::Bars,
        synthetic: None,
        smoothing: crate::egui_ui::settings::VizSmoothing::Medium,
        glow: crate::egui_ui::settings::GlowStyle::Smooth,
      };
      let covers = Covers::off();
      let mut output = ctx.run_ui(input, |ui| {
        sent.extend(show(
          ui,
          &view,
          state,
          &covers,
          &theme,
          0,
          Colouring::PlaylistFirst,
          &viz,
          Instant::now(),
        ));
      });
      output.textures_delta.clear();
    }
    sent
  }

  /// A clock that only moves forward, whatever helper draws the frame.
  fn tick() -> f64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static FRAMES: AtomicU64 = AtomicU64::new(0);
    FRAMES.fetch_add(1, Ordering::SeqCst) as f64 * 0.05
  }

  fn id(name: &str) -> eframe::egui::Id {
    eframe::egui::Id::unique(name)
  }

  const PHONE: (f32, f32) = (360.0, 560.0);

  #[test]
  fn a_click_on_the_small_layouts_play_button_asks_for_playback_like_the_bars() {
    let ctx = fresh_ctx();
    let mut state = State::default();
    frames_at(&mut state, &ctx, (600.0, 500.0), 3);
    let sent = click(&mut state, &ctx, (600.0, 500.0), id("bar-play"));
    assert!(
      sent.contains(&Command::act(Action::TogglePlayback)),
      "{sent:?}"
    );
  }

  #[test]
  fn a_page_opened_while_the_player_shows_takes_the_window_to_the_content_screen() {
    let ctx = fresh_ctx();
    let mut state = State::default();
    frames_at(&mut state, &ctx, PHONE, 3);
    assert_eq!(state.screen, Screen::Player);
    state.content.pages.nav.push(Page::Library);
    frames_at(&mut state, &ctx, PHONE, 1);
    assert_eq!(state.screen, Screen::Content);
    // Going back to the player and drawing on keeps it there: nothing navigated.
    state.screen = Screen::Player;
    frames_at(&mut state, &ctx, PHONE, 2);
    assert_eq!(state.screen, Screen::Player);
  }

  #[test]
  fn the_player_has_a_search_pill_and_a_browse_button_and_no_tabs() {
    let ctx = fresh_ctx();
    let mut state = State::default();
    frames_at(&mut state, &ctx, PHONE, 3);
    assert_eq!(state.screen, Screen::Player);
    assert!(drawn(&ctx, "small-search") && drawn(&ctx, "small-browse"));
    assert!(!drawn(&ctx, "omni-edit"));
    assert!(ctx
      .read_response(eframe::egui::Id::unique(("content-tab", "Home")))
      .is_none());
  }

  #[test]
  fn browse_opens_the_content_screen_with_the_tabs_and_the_strip_and_no_player_controls() {
    let ctx = fresh_ctx();
    let mut state = State::default();
    frames_at(&mut state, &ctx, PHONE, 3);
    click(&mut state, &ctx, PHONE, id("small-browse"));
    assert_eq!(state.screen, Screen::Content);
    frames_at(&mut state, &ctx, PHONE, 3);
    assert!(drawn(&ctx, "omni-edit") && drawn(&ctx, "strip-play"));
    assert!(ctx
      .read_response(eframe::egui::Id::unique(("content-tab", "Home")))
      .is_some());
    assert!(!drawn(&ctx, "bar-seek"));
  }

  #[test]
  fn search_opens_the_content_screen_and_focuses_the_search_box() {
    let ctx = fresh_ctx();
    let mut state = State::default();
    frames_at(&mut state, &ctx, PHONE, 3);
    click(&mut state, &ctx, PHONE, id("small-search"));
    assert_eq!(state.screen, Screen::Content);
    assert!(ctx.memory(|memory| memory.has_focus(id("omni-edit"))));
  }

  #[test]
  fn the_strip_goes_back_to_the_player_and_its_play_button_asks_for_playback() {
    let ctx = fresh_ctx();
    let mut state = State::default();
    frames_at(&mut state, &ctx, PHONE, 2);
    state.screen = Screen::Content;
    frames_at(&mut state, &ctx, PHONE, 3);
    let sent = click(&mut state, &ctx, PHONE, id("strip-play"));
    assert!(
      sent.contains(&Command::act(Action::TogglePlayback)),
      "{sent:?}"
    );
    assert_eq!(state.screen, Screen::Content, "its buttons do not leave");
    click(&mut state, &ctx, PHONE, id("small-strip"));
    assert_eq!(state.screen, Screen::Player);
  }

  #[test]
  fn on_the_player_page_keys_and_search_go_to_the_content_screen_and_the_others_are_inert() {
    let view = running();
    for (cmd, page) in [
      (Cmd::Lyrics, Page::Lyrics),
      (Cmd::Visualizer, Page::Visualizer),
      (Cmd::Party, Page::Party),
      (Cmd::Library, Page::Library),
      (Cmd::LikedSongs, Page::LikedSongs),
    ] {
      let ctx = fresh_ctx();
      let mut state = State::default();
      frames_at(&mut state, &ctx, PHONE, 2);
      run(&mut state, &view, cmd);
      assert_eq!(state.screen, Screen::Content, "{cmd:?}");
      assert_eq!(*state.content.pages.nav.current(), page, "{cmd:?}");
    }
    let ctx = fresh_ctx();
    let mut state = State::default();
    frames_at(&mut state, &ctx, PHONE, 2);
    run(&mut state, &view, Cmd::FocusSearch);
    assert_eq!(state.screen, Screen::Content);
    assert!(state.content.pages.strip.omni.wants_focus());
    // Back on the player the rest does nothing.
    state.screen = Screen::Player;
    for cmd in [
      Cmd::Cheat,
      Cmd::Preferences,
      Cmd::FocusFilter,
      Cmd::GoForward,
      Cmd::Escape,
      Cmd::GoBack,
    ] {
      assert!(run(&mut state, &view, cmd).is_empty(), "{cmd:?}");
      assert_eq!(state.screen, Screen::Player, "{cmd:?}");
    }
    assert!(!state.cheat && !state.prefs.open);
    assert_eq!(
      run(&mut state, &view, Cmd::PlayPause),
      vec![Command::act(Action::TogglePlayback)]
    );
    run(&mut state, &view, Cmd::ShowHistory);
    assert_eq!(state.now.tab, now::Tab::History);
  }

  #[test]
  fn on_the_content_screen_sheets_work_and_escape_walks_back_then_returns_to_the_player() {
    let ctx = fresh_ctx();
    let mut state = State::default();
    let view = running();
    frames_at(&mut state, &ctx, PHONE, 2);
    run(&mut state, &view, Cmd::Library);
    run(&mut state, &view, Cmd::LikedSongs);
    run(&mut state, &view, Cmd::Cheat);
    assert!(state.cheat);
    run(&mut state, &view, Cmd::Cheat);
    run(&mut state, &view, Cmd::Preferences);
    assert!(state.prefs.open);
    // The sheet closes first, then the pages go back, then the player comes.
    run(&mut state, &view, Cmd::Escape);
    assert!(!state.prefs.open);
    assert_eq!(state.screen, Screen::Content);
    run(&mut state, &view, Cmd::Escape);
    assert_eq!(*state.content.pages.nav.current(), Page::Library);
    run(&mut state, &view, Cmd::Escape);
    assert_eq!(*state.content.pages.nav.current(), Page::Home);
    assert_eq!(state.screen, Screen::Content);
    run(&mut state, &view, Cmd::Escape);
    assert_eq!(state.screen, Screen::Player);
  }

  #[test]
  fn growing_back_from_the_content_screen_shows_the_normal_layout_on_the_same_page() {
    let ctx = fresh_ctx();
    let mut state = State::default();
    let view = running();
    frames_at(&mut state, &ctx, PHONE, 2);
    run(&mut state, &view, Cmd::Library);
    frames_at(&mut state, &ctx, PHONE, 2);
    frames_at(&mut state, &ctx, (1200.0, 750.0), 3);
    assert!(!state.form.is_small());
    assert_eq!(*state.content.pages.nav.current(), Page::Library);
    assert!(drawn(&ctx, "bar-seek") && drawn(&ctx, "omni-edit"));
    // Going small again starts on the player.
    frames_at(&mut state, &ctx, PHONE, 3);
    assert_eq!(state.screen, Screen::Player);
  }

  #[test]
  fn the_fullscreen_view_works_from_the_small_layout_and_returns_to_it() {
    let ctx = fresh_ctx();
    let mut state = State::default();
    let view = running();
    frames_at(&mut state, &ctx, (500.0, 600.0), 2);
    run(&mut state, &view, Cmd::Fullscreen);
    assert!(state.fullscreen.is_on());
    frames_at(&mut state, &ctx, (500.0, 600.0), 2);
    run(&mut state, &view, Cmd::Escape);
    assert!(!state.fullscreen.is_on());
    frames_at(&mut state, &ctx, (500.0, 600.0), 2);
    assert!(state.form.is_small());
    assert!(drawn(&ctx, "bar-play"));
  }

  #[test]
  fn the_layout_is_held_while_the_window_still_has_the_fullscreen_size_after_the_view_ends() {
    let ctx = fresh_ctx();
    let mut state = State::default();
    let view = running();
    frames_at(&mut state, &ctx, (500.0, 600.0), 2);
    run(&mut state, &view, Cmd::Fullscreen);
    frames_at(&mut state, &ctx, (1920.0, 1080.0), 2);
    assert!(state.form.is_small(), "held while fullscreen");
    run(&mut state, &view, Cmd::Escape);
    // The window has not shrunk yet: still the fullscreen size for a frame or two.
    frames_at(&mut state, &ctx, (1920.0, 1080.0), 2);
    assert!(state.form.is_small(), "no flip to the normal layout");
    // Back at its own size, the layout follows the size again.
    frames_at(&mut state, &ctx, (500.0, 600.0), 2);
    assert!(state.form.is_small());
    frames_at(&mut state, &ctx, (1200.0, 750.0), 2);
    assert!(!state.form.is_small());
  }

  #[test]
  fn a_dialog_and_the_big_image_show_over_every_layout() {
    let picture = id("image-viewing").with("picture");
    // Fullscreen, the small layout's player, the normal layout.
    for (size, fullscreen) in [
      ((1200.0, 750.0), true),
      (PHONE, false),
      ((1200.0, 750.0), false),
    ] {
      let ctx = fresh_ctx();
      let mut state = State::default();
      frames_at(&mut state, &ctx, size, 2);
      if fullscreen {
        run(&mut state, &running(), Cmd::Fullscreen);
      }
      crate::egui_ui::widgets::open_image(&ctx, "https://i.scdn.co/image/abc", "Night");
      frames_at(&mut state, &ctx, size, 1);
      assert!(
        ctx.read_response(picture).is_some(),
        "the big image at {size:?}, fullscreen {fullscreen}"
      );
      state
        .manage
        .open_delete_for_test(crate::egui_ui::pages::playlist_manage::Playlist {
          uri: "spotify:playlist:x".into(),
          name: "X".into(),
          owned: true,
        });
      frames_at(&mut state, &ctx, size, 2);
      assert!(
        ctx.memory(|memory| memory.top_modal_layer()).is_some(),
        "the dialog at {size:?}, fullscreen {fullscreen}"
      );
    }
  }

  #[test]
  fn escape_closes_what_is_open_over_the_fullscreen_view_before_it_leaves_the_view() {
    let ctx = fresh_ctx();
    let mut state = State::default();
    let view = running();
    let escape = |state: &mut State| {
      state.run(Cmd::Escape, &view, Instant::now(), &ctx, &mut Vec::new());
    };
    state.fullscreen.enter(&ctx);
    Popup::open_id(&ctx, id("a-list"));
    escape(&mut state);
    assert!(state.fullscreen.is_on(), "a popup takes the key");
    Popup::close_all(&ctx);
    crate::egui_ui::widgets::open_image(&ctx, "https://i.scdn.co/image/abc", "Night");
    escape(&mut state);
    assert!(state.fullscreen.is_on(), "the big image takes the key");
    let ctx = fresh_ctx();
    state.run(Cmd::Escape, &view, Instant::now(), &ctx, &mut Vec::new());
    assert!(!state.fullscreen.is_on());
  }

  #[test]
  fn a_page_opened_from_the_fullscreen_bar_or_a_dialog_ends_the_view() {
    let ctx = fresh_ctx();
    let mut state = State::default();
    let view = running();
    state.fullscreen.enter(&ctx);
    let card = Card {
      uri: "spotify:album:a".into(),
      name: "A".into(),
      kind: crate::egui_ui::model::CardKind::Album,
      sub: String::new(),
      image_url: None,
      pinned: false,
    };
    state.open_card(&card, &view, Instant::now(), &ctx, &mut Vec::new());
    assert!(!state.fullscreen.is_on());
    assert!(matches!(state.content.pages.nav.current(), Page::Album(_)));
  }

  #[test]
  fn a_window_made_fullscreen_by_the_compositor_takes_the_layout_of_its_size() {
    use eframe::egui::{pos2, RawInput, ViewportId};
    let ctx = fresh_ctx();
    let mut state = State::default();
    let frame = |state: &mut State, (width, height): (f32, f32), fullscreen: bool| {
      let mut input = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, height))),
        ..RawInput::default()
      };
      input
        .viewports
        .entry(ViewportId::ROOT)
        .or_default()
        .fullscreen = Some(fullscreen);
      let mut output = ctx.run_ui(input, |ui| state.follow_size(ui.ctx()));
      output.textures_delta.clear();
    };
    frame(&mut state, (500.0, 600.0), false);
    assert!(state.form.is_small());
    frame(&mut state, (1920.0, 1080.0), true);
    assert!(!state.form.is_small());
    // The view opened and closed on a window that stays fullscreen holds nothing back after.
    state.fullscreen.enter(&ctx);
    frame(&mut state, (1920.0, 1080.0), true);
    state.fullscreen.leave(&ctx);
    state.form = Form::Small;
    frame(&mut state, (1920.0, 1080.0), true);
    assert!(!state.form.is_small());
  }

  #[test]
  fn the_device_and_list_keys_go_to_the_player_from_the_small_content_screen() {
    let view = running();
    for (cmd, tab) in [
      (Cmd::Devices, None),
      (Cmd::ShowQueue, Some(now::Tab::Queue)),
      (Cmd::ShowHistory, Some(now::Tab::History)),
    ] {
      let ctx = fresh_ctx();
      let mut state = State::default();
      frames_at(&mut state, &ctx, PHONE, 2);
      state.screen = Screen::Content;
      frames_at(&mut state, &ctx, PHONE, 2);
      state.run(cmd, &view, Instant::now(), &ctx, &mut Vec::new());
      assert_eq!(state.screen, Screen::Player, "{cmd:?}");
      frames_at(&mut state, &ctx, PHONE, 1);
      match tab {
        Some(tab) => assert_eq!(state.now.tab, tab),
        None => assert!(Popup::is_any_open(&ctx), "the device list is open"),
      }
    }
  }

  #[test]
  fn the_strips_buttons_stay_at_the_right_edge_under_a_short_title() {
    let ctx = fresh_ctx();
    let mut state = State::default();
    frames_at(&mut state, &ctx, PHONE, 2);
    state.screen = Screen::Content;
    frames_at(&mut state, &ctx, PHONE, 2);
    let next = ctx.read_response(id("strip-next")).unwrap().rect;
    assert!(PHONE.0 - next.right() < 12.0, "{next:?}");
    let strip = ctx.read_response(id("small-strip")).unwrap().rect;
    let play = ctx.read_response(id("strip-play")).unwrap().rect;
    assert!(strip.right() <= play.left() + 0.5, "{strip:?} {play:?}");
  }

  #[test]
  fn a_page_key_with_the_sheet_open_leaves_the_page_under_it_alone() {
    use eframe::egui::{Event, Key, Modifiers};
    let ctx = fresh_ctx();
    let mut state = State::default();
    state.prefs.demo = true;
    frames_at(&mut state, &ctx, (1200.0, 750.0), 2);
    state.prefs.open(&ctx);
    frames_at(&mut state, &ctx, (1200.0, 750.0), 2);
    let mut left = false;
    let mut output = ctx.run_ui(
      eframe::egui::RawInput {
        events: vec![Event::Key {
          key: Key::PageDown,
          physical_key: None,
          pressed: true,
          repeat: false,
          modifiers: Modifiers::NONE,
        }],
        ..Default::default()
      },
      |ui| {
        crate::egui_ui::pagescroll::take_keys(ui.ctx());
        left = ui.input(|input| input.key_pressed(Key::PageDown));
      },
    );
    output.textures_delta.clear();
    assert!(left, "the key is still there for the sheet");
  }
}
