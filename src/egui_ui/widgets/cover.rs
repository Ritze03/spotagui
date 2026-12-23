//! A square cover: the texture once it is ready, a flat placeholder while it loads. Also the big
//! image view: a right click on a cover offers "Open image" ([`image_menu`]), and
//! [`open_image`] opens the same view from anywhere that has a `Context` (the track menu's
//! "Show cover", the now-playing cover later). [`viewer`] draws it once a frame, last.

use crate::egui_ui::cache::{largest_url, save_unique, Covers, Size};
use crate::egui_ui::menu::{menu_row, popup_style, MENU_WIDTH};
use crate::egui_ui::style::{self, Palette};
use crate::egui_ui::widgets::Icon;
use eframe::egui::epaint::Shadow;
use eframe::egui::{
  self, pos2, vec2, Align, Color32, Context, CornerRadius, Id, Key, Layout, Modifiers,
  PointerButton, Popup, PopupCloseBehavior, Rect, Response, Sense, SetOpenCommand, Ui, UiBuilder,
};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// A cover of `side` points with rounded corners; `lifted` adds the big cover's drop shadow.
/// Call it every frame the cover is visible: `Covers::get` repaints when the picture arrives.
#[allow(clippy::too_many_arguments)]
pub fn cover(
  ui: &mut Ui,
  palette: &Palette,
  covers: &Covers,
  url: Option<&str>,
  bucket: Size,
  side: f32,
  radius: f32,
  lifted: bool,
) -> Rect {
  cover_with(ui, palette, covers, url, bucket, side, radius, lifted, None)
}

/// [`cover`] for the playing track's cover: when `url` changes, the new picture comes in inside a
/// circle growing from the middle over the old one (`swap` names this cover's state).
#[allow(clippy::too_many_arguments)]
pub fn cover_swapping(
  ui: &mut Ui,
  palette: &Palette,
  covers: &Covers,
  url: Option<&str>,
  bucket: Size,
  side: f32,
  radius: f32,
  lifted: bool,
  swap: Id,
) -> Rect {
  cover_with(
    ui,
    palette,
    covers,
    url,
    bucket,
    side,
    radius,
    lifted,
    Some(swap),
  )
}

#[allow(clippy::too_many_arguments)]
fn cover_with(
  ui: &mut Ui,
  palette: &Palette,
  covers: &Covers,
  url: Option<&str>,
  bucket: Size,
  side: f32,
  radius: f32,
  lifted: bool,
  swap: Option<Id>,
) -> Rect {
  let side = side.max(0.0);
  let (rect, _) = ui.allocate_exact_size(vec2(side, side), Sense::hover());
  if !ui.is_rect_visible(rect) {
    return rect;
  }
  if lifted {
    let shadow = Shadow {
      offset: [0, 14],
      blur: 40,
      spread: 0,
      color: Color32::from_black_alpha(150),
    };
    ui.painter().add(shadow.as_shape(rect, radius));
  }
  match swap {
    Some(id) => paint_swapping(ui, palette, covers, url, bucket, rect, radius, id),
    None => paint(ui, palette, covers, url, bucket, rect, radius),
  }
  rect
}

/// How long the new cover takes to grow over the old one.
pub const REVEAL_SECS: f64 = 0.45;

/// How long the old cover may stand in for a new one that does not come; then the placeholder
/// shows. The window's colours wait as long (`theme::Held`).
pub const PATIENCE: f64 = 2.0;

/// The reveal's easing: fast at first, settling at the end.
pub fn ease_out(t: f32) -> f32 {
  let rest = 1.0 - t.clamp(0.0, 1.0);
  1.0 - rest * rest * rest
}

/// The outline (relative to the middle) of what a circle of radius `r` covers of a square with
/// half side `half` and corner radius `corner`: every point is at `r` from the middle or on the
/// square's rounded edge, whichever is nearer.
pub fn reveal_outline(half: f32, corner: f32, r: f32, points: usize) -> Vec<egui::Vec2> {
  let inner = (half - corner).max(0.0);
  // The signed distance to the rounded square: negative inside.
  let inside = |p: egui::Vec2| {
    let q = vec2(p.x.abs() - inner, p.y.abs() - inner);
    vec2(q.x.max(0.0), q.y.max(0.0)).length() + q.x.max(q.y).min(0.0) - corner
  };
  (0..points)
    .map(|n| {
      let angle = std::f32::consts::TAU * n as f32 / points as f32;
      let dir = vec2(angle.cos(), angle.sin());
      let (mut lo, mut hi) = (0.0f32, half * std::f32::consts::SQRT_2);
      for _ in 0..14 {
        let mid = (lo + hi) / 2.0;
        if inside(dir * mid) < 0.0 {
          lo = mid;
        } else {
          hi = mid;
        }
      }
      dir * lo.min(r)
    })
    .collect()
}

/// `from` painted whole, then `to` over it inside a circle that has grown to `p` (0 to 1, eased)
/// of the way from the middle to the corners. The new picture is a textured circle, so the
/// rounded corners stay. A `to` that is not loaded yet shows nothing of itself.
#[allow(clippy::too_many_arguments)]
pub fn paint_reveal(
  ui: &Ui,
  palette: &Palette,
  covers: &Covers,
  from: Option<&str>,
  to: Option<&str>,
  bucket: Size,
  rect: Rect,
  radius: f32,
  p: f32,
) {
  paint(ui, palette, covers, from, bucket, rect, radius);
  let Some(texture) = to.and_then(|url| covers.get(url, bucket)) else {
    return;
  };
  if p >= 1.0 {
    paint(ui, palette, covers, to, bucket, rect, radius);
    return;
  }
  let half = rect.width() / 2.0;
  let reach = ease_out(p) * half * std::f32::consts::SQRT_2;
  if reach <= 0.5 {
    return;
  }
  let outline = reveal_outline(half, radius, reach, 96);
  let mut mesh = egui::epaint::Mesh::with_texture(texture.id());
  let vertex = |at: egui::Vec2| egui::epaint::Vertex {
    pos: rect.center() + at,
    uv: pos2(
      (at.x + half) / rect.width(),
      (at.y + rect.height() / 2.0) / rect.height(),
    ),
    color: Color32::WHITE,
  };
  mesh.vertices.push(vertex(vec2(0.0, 0.0)));
  mesh.vertices.extend(outline.iter().copied().map(vertex));
  let n = outline.len() as u32;
  for k in 0..n {
    mesh.indices.extend([0, 1 + k, 1 + (k + 1) % n]);
  }
  ui.painter().add(egui::Shape::mesh(mesh));
}

/// What a swapping cover remembers between frames.
#[derive(Debug, Clone, Default, PartialEq)]
struct Swap {
  /// The picture on show when no reveal runs.
  shown: Option<String>,
  /// While a reveal runs: the picture it covers, the one it brings, and when it began (it waits
  /// for the new picture to be loaded: the circle never reveals a placeholder).
  from: Option<String>,
  to: Option<String>,
  began: Option<f64>,
  /// Since when `to` is waited for. Once that is too long, or its load failed, `from` is given up:
  /// another song's cover must not stay beside this one's title.
  since: f64,
}

/// What to draw this frame.
#[derive(Debug, Clone, PartialEq)]
enum Draw {
  Plain(Option<String>),
  Reveal {
    from: Option<String>,
    to: Option<String>,
    p: f32,
  },
}

/// Whether two cover URLs are one picture in two sizes. Spotify's image ids are 40 hex digits:
/// 8 for the kind, 4 zeros, 4 for the size, then 24 that name the picture. A queue row's cover
/// (the smallest at least 300 px) and the polled item's (the largest) are the same song's
/// picture, and the reveal must not play again when one replaces the other.
pub fn same_picture(a: &str, b: &str) -> bool {
  const PREFIX: &str = "https://i.scdn.co/image/";
  let id = |url: &'_ str| {
    url
      .strip_prefix(PREFIX)
      .filter(|id| id.len() == 40)
      .map(str::to_owned)
  };
  match (id(a), id(b)) {
    (Some(a), Some(b)) => a[..8] == b[..8] && a[16..] == b[16..],
    _ => false,
  }
}

impl Swap {
  /// [`Swap::step`], or with `snap` (the change happened while the window was hidden,
  /// `link::snapping`) `want` at once: no reveal starts and a running one ends. It holds for the
  /// whole stale change, so a picture still loading shows the placeholder and then just appears.
  fn frame(
    &mut self,
    want: Option<&str>,
    ready: &dyn Fn(&str) -> bool,
    failed: &dyn Fn(&str) -> bool,
    now: f64,
    snap: bool,
  ) -> Draw {
    if !snap {
      return self.step(want, ready, failed, now);
    }
    let want = want.map(str::to_owned);
    *self = Swap {
      shown: want.clone(),
      ..Swap::default()
    };
    Draw::Plain(want)
  }

  /// Advances to `want` at `now`. `ready` says whether a picture can be drawn, `failed` whether
  /// its load failed.
  fn step(
    &mut self,
    want: Option<&str>,
    ready: &dyn Fn(&str) -> bool,
    failed: &dyn Fn(&str) -> bool,
    now: f64,
  ) -> Draw {
    let want = want.map(str::to_owned);
    let running = self.to.is_some();
    if !running {
      if self.shown == want {
        return Draw::Plain(want);
      }
      // The same picture in another size (the bigger one polled after the queue's): no reveal,
      // the new size takes over once it is loaded.
      if let (Some(old), Some(new)) = (self.shown.as_deref(), want.as_deref()) {
        if same_picture(old, new) {
          if ready(new) {
            self.shown = want.clone();
          }
          return Draw::Plain(self.shown.clone());
        }
      }
      // A first picture, a missing one or an old one that cannot be drawn: no reveal.
      if self.shown.as_deref().is_none_or(|old| !ready(old)) || want.is_none() {
        self.shown = want.clone();
        return Draw::Plain(want);
      }
      self.from = self.shown.take();
      self.to = want;
      self.began = None;
      self.since = now;
    } else if self.to != want
      && !matches!((self.to.as_deref(), want.as_deref()), (Some(a), Some(b)) if same_picture(a, b))
    {
      let Some(next) = want else {
        *self = Swap {
          shown: None,
          ..Swap::default()
        };
        return Draw::Plain(None);
      };
      // Changed again mid-reveal: what shows now is the old picture, or the new one once the
      // circle is mostly out.
      let far = self
        .began
        .is_some_and(|began| (now - began) / REVEAL_SECS > 0.5);
      if far {
        self.from = self.to.take();
      }
      self.to = Some(next);
      self.began = None;
      self.since = now;
    } else if self.began.is_none() && self.to.as_deref().is_some_and(failed) {
      // The same picture in the size asked for now may load where the other one did not.
      self.to = want;
    }
    if self.began.is_none() {
      if self.to.as_deref().is_some_and(ready) {
        self.began = Some(now);
      } else if now - self.since >= PATIENCE || self.to.as_deref().is_some_and(failed) {
        self.from = None;
      }
    }
    let p = self
      .began
      .map_or(0.0, |began| ((now - began) / REVEAL_SECS) as f32);
    if p >= 1.0 {
      let done = self.to.take();
      *self = Swap {
        shown: done.clone(),
        ..Swap::default()
      };
      return Draw::Plain(done);
    }
    Draw::Reveal {
      from: self.from.clone(),
      to: self.to.clone(),
      p,
    }
  }

  /// When the next frame is due: at once while the circle grows, at the end of the patience while
  /// the old picture stands in, and not at all otherwise (`Covers` wakes the window when the
  /// picture arrives or fails).
  fn wake(&self, now: f64) -> Option<Duration> {
    self.to.as_ref()?;
    if self.began.is_some() {
      return Some(Duration::ZERO);
    }
    self.from.as_ref()?;
    Some(Duration::from_secs_f64(
      (self.since + PATIENCE - now).max(0.0),
    ))
  }
}

/// [`paint`] with the reveal between one picture and the next; the state lives in the context
/// under `id`. Asks for the frames it needs (see [`Swap::wake`]).
#[allow(clippy::too_many_arguments)]
fn paint_swapping(
  ui: &Ui,
  palette: &Palette,
  covers: &Covers,
  url: Option<&str>,
  bucket: Size,
  rect: Rect,
  radius: f32,
  id: Id,
) {
  let now = ui.input(|input| input.time);
  let mut swap: Swap = ui.data(|data| data.get_temp(id)).unwrap_or_default();
  let ready = |url: &str| covers.get(url, bucket).is_some();
  let snap = crate::egui_ui::link::snapping(ui.ctx());
  let failed = |url: &str| covers.failed(url, bucket);
  let draw = swap.frame(url, &ready, &failed, now, snap);
  let wake = swap.wake(now);
  ui.data_mut(|data| data.insert_temp(id, swap));
  match draw {
    Draw::Plain(shown) => paint(ui, palette, covers, shown.as_deref(), bucket, rect, radius),
    Draw::Reveal { from, to, p } => paint_reveal(
      ui,
      palette,
      covers,
      from.as_deref(),
      to.as_deref(),
      bucket,
      rect,
      radius,
      p,
    ),
  }
  if let Some(wake) = wake {
    ui.ctx().request_repaint_after(wake);
  }
}

/// The cover (or the flat placeholder) painted into `rect`, which the caller has placed.
pub fn paint(
  ui: &Ui,
  palette: &Palette,
  covers: &Covers,
  url: Option<&str>,
  bucket: Size,
  rect: Rect,
  radius: f32,
) {
  match url.and_then(|url| covers.get(url, bucket)) {
    Some(texture) => {
      textured(ui, texture.id(), rect, radius);
    }
    None => {
      ui.painter().rect_filled(rect, radius, palette.raised);
    }
  }
}

/// The picture in a rounded rectangle, drawn the way the reveal's mesh is: not snapped to the
/// pixel grid. `egui::Image` snaps its rectangle, which at a fractional position moves the
/// texture's sampling and leaves the resting cover harder than the one that grows (round 4, N13).
fn textured(ui: &Ui, texture: egui::TextureId, rect: Rect, radius: f32) {
  let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
  ui.painter().add(
    egui::epaint::RectShape::filled(rect, radius, Color32::WHITE)
      .with_texture(texture, uv)
      .with_round_to_pixels(false),
  );
}

/// The room kept round the big image.
const MARGIN: f32 = 40.0;
/// How long the save's answer stays at the bottom of the view.
const STATUS_FOR: f64 = 4.0;
/// The original is only asked for after this long when the largest size does not come.
const FALLBACK_AFTER: f64 = 3.0;

type Saving = Arc<Mutex<Option<Result<PathBuf, String>>>>;

/// The picture being shown big.
#[derive(Clone)]
struct Viewing {
  url: String,
  name: String,
  opened: f64,
  saving: Option<Saving>,
  status: Option<(String, f64)>,
}

fn viewing_id() -> Id {
  Id::unique("image-viewing")
}

/// Shows the picture at `url` big (named `name` for a download). Safe to call every frame it
/// is wanted; the view closes on a click outside the picture or Escape.
pub fn open_image(ctx: &Context, url: &str, name: &str) {
  let opened = ctx.input(|input| input.time);
  ctx.data_mut(|data| {
    data.insert_temp(
      viewing_id(),
      Viewing {
        url: url.to_owned(),
        name: name.to_owned(),
        opened,
        saving: None,
        status: None,
      },
    );
  });
  ctx.request_repaint();
}

/// Whether the big view is open.
pub fn image_open(ctx: &Context) -> bool {
  ctx.data(|data| data.get_temp::<Viewing>(viewing_id()).is_some())
}

fn close_image(ctx: &Context) {
  ctx.data_mut(|data| data.remove::<Viewing>(viewing_id()));
  ctx.request_repaint();
}

/// A menu of one line that opens at the pointer on a secondary click on `response`; true when
/// the line was chosen.
fn one_line_menu(response: &Response, palette: &Palette, label: &str, icon: Icon) -> bool {
  let ctx = &response.ctx;
  let id = Popup::default_response_id(response);
  let open = Popup::is_id_open(ctx, id);
  let secondary = response.contains_pointer()
    && ctx.input(|input| input.pointer.button_clicked(PointerButton::Secondary));
  if !open && !secondary {
    return false;
  }
  let command = secondary.then_some(SetOpenCommand::Bool(true));
  let palette = *palette;
  let chosen = Popup::menu(response)
    .open_memory(command)
    .at_pointer_fixed()
    .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
    .style(popup_style(palette))
    .gap(2.0)
    .show(|ui| {
      ui.set_width(MENU_WIDTH);
      menu_row(
        ui,
        &palette,
        id.with("line"),
        Some((icon, palette.text_2)),
        label,
        false,
      )
      .clicked()
    });
  let clicked = chosen.is_some_and(|chosen| chosen.inner);
  if clicked {
    Popup::close_id(ctx, id);
  }
  clicked
}

/// The right-click menu of a cover painted into `rect`: "Open image" shows the picture big.
/// Nothing for a cover with no picture. No click sense is taken, so the card around the cover
/// keeps its own clicks.
pub fn image_menu(ui: &Ui, palette: &Palette, rect: Rect, url: Option<&str>, name: &str) {
  let Some(url) = url.filter(|url| !url.is_empty()) else {
    return;
  };
  if !ui.is_rect_visible(rect) {
    return;
  }
  let id = ui
    .scope_id()
    .with(("image-menu", url, rect.min.x as i32, rect.min.y as i32));
  let response = ui.interact(rect, id, Sense::hover());
  if one_line_menu(&response, palette, "Open image", Icon::Expand) {
    open_image(ui.ctx(), url, name);
    // The card under the menu must not also take the click (it would open its page).
    let pass = ui.ctx().cumulative_pass_nr();
    ui.data_mut(|data| data.insert_temp(took_click_id(), pass));
  }
}

/// A menu line over a card took this pass's click (see [`menu_took_click`]).
pub fn note_menu_click(ctx: &Context) {
  let pass = ctx.cumulative_pass_nr();
  ctx.data_mut(|data| data.insert_temp(took_click_id(), pass));
}

fn took_click_id() -> Id {
  Id::unique("image-menu-took-click")
}

/// Whether the image menu's line took the click of this pass, so a card around the cover does
/// not also count it as an open.
pub fn menu_took_click(ctx: &Context) -> bool {
  let pass = ctx.cumulative_pass_nr();
  ctx.data(|data| data.get_temp::<u64>(took_click_id())) == Some(pass)
}

/// The text the save's answer shows.
fn saved_text(result: &Result<PathBuf, String>) -> String {
  match result {
    Ok(path) => {
      let file = path.file_name().and_then(|f| f.to_str()).unwrap_or("image");
      let folder = path
        .parent()
        .and_then(|dir| dir.file_name())
        .and_then(|f| f.to_str())
        .unwrap_or("Downloads");
      format!("Saved {file} to {folder}")
    }
    Err(e) => format!("Could not save the image: {e}"),
  }
}

/// Saves the picture on a thread of its own: the largest size when it can be fetched, else the
/// one the view was opened with.
fn start_save(ctx: &Context, covers: &Covers, viewing: &Viewing) -> Saving {
  let slot: Saving = Arc::default();
  let (covers, ctx, slot_out) = (covers.clone(), ctx.clone(), Arc::clone(&slot));
  let (url, name) = (viewing.url.clone(), viewing.name.clone());
  let spawned = std::thread::Builder::new()
    .name("spotagui-save-image".into())
    .spawn(move || {
      let result = covers
        .bytes(&largest_url(&url))
        .or_else(|_| covers.bytes(&url))
        .and_then(|bytes| {
          let dir = crate::egui_ui::dirs::downloads_dir().ok_or("no downloads folder")?;
          save_unique(&dir, &name, &bytes).map_err(|e| e.to_string())
        });
      *slot_out.lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
      ctx.request_repaint();
    });
  if let Err(e) = spawned {
    *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(Err(e.to_string()));
  }
  slot
}

/// The big image view, drawn over everything once a frame: the picture as large as fits on a
/// dimmed window, a right click on it offers "Download image", a click outside or Escape closes.
pub fn viewer(ctx: &Context, palette: &Palette, covers: &Covers) {
  let Some(mut viewing) = ctx.data(|data| data.get_temp::<Viewing>(viewing_id())) else {
    return;
  };
  let now = ctx.input(|input| input.time);
  if let Some(saving) = viewing.saving.clone() {
    let done = saving.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(result) = done {
      viewing.status = Some((saved_text(&result), now));
      viewing.saving = None;
    }
  }
  let big = largest_url(&viewing.url);
  let texture = covers
    .get(&big, Size::Original)
    .or_else(|| {
      (big != viewing.url && now - viewing.opened > FALLBACK_AFTER)
        .then(|| covers.get(&viewing.url, Size::Original))
        .flatten()
    })
    .or_else(|| covers.get(&viewing.url, Size::Large));
  let screen = ctx.content_rect();
  let inner = screen.shrink(MARGIN);
  let size = match &texture {
    Some(texture) => {
      let natural = texture.size_vec2();
      let scale = (inner.width() / natural.x).min(inner.height() / natural.y);
      natural * scale
    }
    None => {
      let side = inner.width().min(inner.height()).min(480.0);
      vec2(side, side)
    }
  };
  let mut close = false;
  let mut download = false;
  egui::Area::new(Id::unique("image-viewer"))
    .order(egui::Order::Foreground)
    .fixed_pos(screen.min)
    .show(ctx, |ui| {
      let (rect, background) = ui.allocate_exact_size(screen.size(), Sense::click());
      ui.painter()
        .rect_filled(rect, CornerRadius::ZERO, Color32::from_black_alpha(205));
      let mut column = ui.new_child(
        UiBuilder::new()
          .max_rect(inner)
          .layout(Layout::top_down(Align::Center)),
      );
      column.add_space(((inner.height() - size.y) / 2.0).max(0.0));
      let (picture, _) = column.allocate_exact_size(size, Sense::hover());
      ui.painter().add(
        Shadow {
          offset: [0, 18],
          blur: 48,
          spread: 0,
          color: Color32::from_black_alpha(190),
        }
        .as_shape(picture, 10.0),
      );
      match &texture {
        Some(texture) => {
          egui::Image::from_texture(texture)
            .fit_to_exact_size(size)
            .corner_radius(10)
            .paint_at(ui, picture);
        }
        None => {
          ui.painter().rect_filled(picture, 10.0, palette.raised);
        }
      }
      // Registered after the background, so a click on the picture never reaches it.
      let on_picture = ui.interact(picture, viewing_id().with("picture"), Sense::click());
      download = one_line_menu(&on_picture, palette, "Download image", Icon::Down);
      close = background.clicked() && !download;
      if let Some((text, _)) = &viewing.status {
        let galley = ui
          .painter()
          .layout_no_wrap(text.clone(), style::medium(13.0), palette.text);
        let pill = Rect::from_center_size(
          pos2(screen.center().x, screen.bottom() - 28.0),
          galley.size() + vec2(28.0, 16.0),
        );
        ui.painter()
          .rect_filled(pill, CornerRadius::same(99), palette.popup);
        ui.painter()
          .galley(pill.center() - galley.size() / 2.0, galley, palette.text);
      }
    });
  let menu_open = Popup::is_any_open(ctx);
  let escape = !menu_open && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
  if download && viewing.saving.is_none() {
    viewing.saving = Some(start_save(ctx, covers, &viewing));
    viewing.status = None;
  }
  if let Some((_, at)) = viewing.status {
    if now - at > STATUS_FOR {
      viewing.status = None;
    } else {
      ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }
  }
  if viewing.saving.is_some() {
    ctx.request_repaint_after(std::time::Duration::from_millis(100));
  }
  if close || escape {
    close_image(ctx);
  } else {
    ctx.data_mut(|data| data.insert_temp(viewing_id(), viewing));
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn frame(ctx: &Context, events: Vec<egui::Event>) {
    let input = egui::RawInput {
      screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0))),
      events,
      ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| {
      viewer(ui.ctx(), &Palette::NEUTRAL, &Covers::off());
    });
    output.textures_delta.clear();
  }

  #[test]
  fn a_local_songs_cover_key_is_saved_by_its_own_key_and_a_miss_says_so_plainly() {
    let key = "localcover:file:///music/a%20b.mp3";
    assert_eq!(largest_url(key), key, "no Spotify size form applies to it");
    assert_eq!(
      saved_text(&Err("this song has no embedded picture".to_owned())),
      "Could not save the image: this song has no embedded picture"
    );
  }

  #[test]
  fn the_big_view_opens_and_escape_closes_it() {
    let ctx = Context::default();
    style::install(&ctx);
    assert!(!image_open(&ctx));
    open_image(&ctx, "https://i.scdn.co/image/abc", "Night");
    assert!(image_open(&ctx));
    frame(&ctx, vec![]);
    assert!(image_open(&ctx), "a frame alone leaves it open");
    frame(
      &ctx,
      vec![egui::Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
      }],
    );
    assert!(!image_open(&ctx));
  }

  #[test]
  fn a_click_outside_the_picture_closes_the_view_and_one_on_it_does_not() {
    let ctx = Context::default();
    style::install(&ctx);
    let click = |at| {
      vec![
        egui::Event::PointerMoved(at),
        egui::Event::PointerButton {
          pos: at,
          button: PointerButton::Primary,
          pressed: true,
          modifiers: Modifiers::NONE,
        },
        egui::Event::PointerButton {
          pos: at,
          button: PointerButton::Primary,
          pressed: false,
          modifiers: Modifiers::NONE,
        },
      ]
    };
    open_image(&ctx, "https://i.scdn.co/image/abc", "Night");
    frame(&ctx, vec![]);
    // The placeholder is a 480 square in the middle of an 800 x 600 window.
    frame(&ctx, click(pos2(400.0, 300.0)));
    assert!(image_open(&ctx), "a click on the picture keeps it open");
    frame(&ctx, click(pos2(5.0, 5.0)));
    assert!(!image_open(&ctx));
  }

  #[test]
  fn the_save_text_names_the_file_and_the_folder_or_the_error() {
    let saved = saved_text(&Ok(PathBuf::from("/home/u/Downloads/Night-1.jpg")));
    assert_eq!(saved, "Saved Night-1.jpg to Downloads");
    assert_eq!(
      saved_text(&Err("disk full".into())),
      "Could not save the image: disk full"
    );
  }
}

#[cfg(test)]
mod swap_tests {
  use super::*;

  fn all(_: &str) -> bool {
    true
  }

  fn none(_: &str) -> bool {
    false
  }

  #[test]
  fn the_first_cover_and_an_unchanged_one_are_plain() {
    let mut swap = Swap::default();
    assert_eq!(
      swap.step(Some("a"), &all, &none, 0.0),
      Draw::Plain(Some("a".into()))
    );
    assert_eq!(
      swap.step(Some("a"), &all, &none, 1.0),
      Draw::Plain(Some("a".into()))
    );
  }

  #[test]
  fn a_new_cover_grows_over_the_old_one_for_the_reveal_time_and_then_is_plain() {
    let mut swap = Swap::default();
    swap.step(Some("a"), &all, &none, 0.0);
    let Draw::Reveal { from, to, p } = swap.step(Some("b"), &all, &none, 1.0) else {
      panic!("a reveal starts");
    };
    assert_eq!(
      (from.as_deref(), to.as_deref(), p),
      (Some("a"), Some("b"), 0.0)
    );
    let Draw::Reveal { p, .. } = swap.step(Some("b"), &all, &none, 1.0 + REVEAL_SECS / 2.0) else {
      panic!("still running");
    };
    assert!((p - 0.5).abs() < 0.01);
    assert_eq!(
      swap.step(Some("b"), &all, &none, 1.0 + REVEAL_SECS + 0.01),
      Draw::Plain(Some("b".into()))
    );
    assert_eq!(
      swap.step(Some("b"), &all, &none, 5.0),
      Draw::Plain(Some("b".into()))
    );
  }

  const SMALL: &str = "https://i.scdn.co/image/ab67616d00001e02aaaaaaaaaaaaaaaaaaaaaaaa";
  const BIG: &str = "https://i.scdn.co/image/ab67616d0000b273aaaaaaaaaaaaaaaaaaaaaaaa";
  const OTHER: &str = "https://i.scdn.co/image/ab67616d0000b273bbbbbbbbbbbbbbbbbbbbbbbb";

  #[test]
  fn the_same_picture_in_another_size_is_no_new_cover_and_another_picture_is() {
    assert!(same_picture(SMALL, BIG));
    assert!(!same_picture(SMALL, OTHER));
    assert!(!same_picture("a", "b"));
    let mut swap = Swap::default();
    swap.step(Some(SMALL), &all, &none, 0.0);
    // The polled item's bigger copy of the queue's picture: no reveal, the size just changes.
    assert_eq!(
      swap.step(Some(BIG), &all, &none, 1.0),
      Draw::Plain(Some(BIG.into()))
    );
    let only_old = |url: &str| url == BIG;
    assert_eq!(
      swap.step(Some(SMALL), &only_old, &none, 2.0),
      Draw::Plain(Some(BIG.into())),
      "the new size waits until it is loaded, still without a reveal"
    );
    assert!(matches!(
      swap.step(Some(OTHER), &all, &none, 3.0),
      Draw::Reveal { .. }
    ));
  }

  #[test]
  fn the_bigger_copy_arriving_mid_reveal_does_not_restart_it() {
    let mut swap = Swap::default();
    swap.step(Some(OTHER), &all, &none, 0.0);
    swap.step(Some(SMALL), &all, &none, 1.0);
    let Draw::Reveal { p, from, to } = swap.step(Some(BIG), &all, &none, 1.0 + REVEAL_SECS / 2.0)
    else {
      panic!("the reveal goes on");
    };
    assert!((p - 0.5).abs() < 0.01);
    assert_eq!((from.as_deref(), to.as_deref()), (Some(OTHER), Some(SMALL)));
    assert_eq!(
      swap.step(Some(BIG), &all, &none, 1.0 + REVEAL_SECS + 0.01),
      Draw::Plain(Some(SMALL.into()))
    );
    assert_eq!(
      swap.step(Some(BIG), &all, &none, 5.0),
      Draw::Plain(Some(BIG.into()))
    );
  }

  #[test]
  fn the_reveal_waits_for_the_new_picture_to_load() {
    let mut swap = Swap::default();
    swap.step(Some("a"), &all, &none, 0.0);
    let only_old = |url: &str| url == "a";
    for t in [1.0, 2.0, 3.0] {
      let Draw::Reveal { p, .. } = swap.step(Some("b"), &only_old, &none, t) else {
        panic!("waiting");
      };
      assert_eq!(p, 0.0, "no growth until the new cover can be drawn");
    }
    let Draw::Reveal { p, .. } = swap.step(Some("b"), &all, &none, 4.0) else {
      panic!("starts");
    };
    assert_eq!(p, 0.0);
    let Draw::Reveal { p, .. } = swap.step(Some("b"), &all, &none, 4.1) else {
      panic!("grows");
    };
    assert!(p > 0.0);
  }

  #[test]
  fn a_cover_that_changes_again_mid_reveal_starts_over_from_what_shows() {
    let mut swap = Swap::default();
    swap.step(Some("a"), &all, &none, 0.0);
    swap.step(Some("b"), &all, &none, 1.0);
    swap.step(Some("b"), &all, &none, 1.0 + REVEAL_SECS * 0.8);
    let Draw::Reveal { from, to, .. } = swap.step(Some("c"), &all, &none, 1.0 + REVEAL_SECS * 0.8)
    else {
      panic!("a new reveal");
    };
    assert_eq!((from.as_deref(), to.as_deref()), (Some("b"), Some("c")));
  }

  #[test]
  fn no_cover_or_an_old_one_that_cannot_be_drawn_snaps() {
    let mut swap = Swap::default();
    swap.step(Some("a"), &all, &none, 0.0);
    assert_eq!(swap.step(None, &all, &none, 1.0), Draw::Plain(None));
    assert_eq!(
      swap.step(Some("b"), &all, &none, 2.0),
      Draw::Plain(Some("b".into()))
    );
  }

  #[test]
  fn the_circle_starts_as_a_point_and_ends_on_the_rounded_squares_edge() {
    let tiny = reveal_outline(50.0, 10.0, 0.5, 64);
    assert!(tiny.iter().all(|point| point.length() <= 0.51));
    let full = reveal_outline(50.0, 10.0, 80.0, 64);
    for point in &full {
      assert!(
        point.x.abs() <= 50.01 && point.y.abs() <= 50.01,
        "{point:?}"
      );
    }
    // Diagonally the rounded corner cuts in: inside the plain square's corner.
    let corner = full.iter().map(|p| p.length()).fold(0.0f32, f32::max);
    assert!(corner < 50.0 * std::f32::consts::SQRT_2 - 2.0);
    assert!(corner > 60.0);
    let part = reveal_outline(50.0, 10.0, 30.0, 64);
    assert!(part.iter().all(|point| (point.length() - 30.0).abs() < 0.1));
  }

  #[test]
  fn the_easing_starts_fast_and_ends_exactly() {
    assert_eq!(ease_out(0.0), 0.0);
    assert_eq!(ease_out(1.0), 1.0);
    assert!(ease_out(0.2) > 0.4);
  }

  #[test]
  fn a_change_the_window_was_hidden_for_shows_the_new_cover_on_the_first_frame() {
    let mut swap = Swap::default();
    swap.frame(Some("a"), &all, &none, 0.0, false);
    assert_eq!(
      swap.frame(Some("b"), &all, &none, 600.0, true),
      Draw::Plain(Some("b".into())),
      "no reveal starts"
    );
    assert_eq!(
      swap.frame(Some("b"), &all, &none, 600.1, true),
      Draw::Plain(Some("b".into()))
    );
  }

  #[test]
  fn a_stale_change_whose_picture_is_late_shows_it_without_a_reveal_when_it_arrives() {
    let mut swap = Swap::default();
    swap.frame(Some("a"), &all, &none, 0.0, false);
    let only_old = |url: &str| url == "a";
    assert_eq!(
      swap.frame(Some("b"), &only_old, &none, 600.0, true),
      Draw::Plain(Some("b".into()))
    );
    assert_eq!(
      swap.frame(Some("b"), &all, &none, 601.0, true),
      Draw::Plain(Some("b".into())),
      "the texture arriving later is no reveal"
    );
  }

  #[test]
  fn a_live_change_with_a_slow_picture_still_reveals_when_it_arrives() {
    let mut swap = Swap::default();
    swap.frame(Some("a"), &all, &none, 0.0, false);
    let only_old = |url: &str| url == "a";
    assert!(matches!(
      swap.frame(Some("b"), &only_old, &none, 600.0, false),
      Draw::Reveal { .. }
    ));
    swap.frame(Some("b"), &all, &none, 602.0, false);
    assert!(matches!(
      swap.frame(Some("b"), &all, &none, 602.1, false),
      Draw::Reveal { p, .. } if p > 0.0
    ));
  }

  #[test]
  fn a_reveal_running_when_the_window_was_hidden_is_over_on_return() {
    let mut swap = Swap::default();
    swap.frame(Some("a"), &all, &none, 0.0, false);
    swap.frame(Some("b"), &all, &none, 1.0, false);
    swap.frame(Some("b"), &all, &none, 1.1, false);
    // The same cover, drawn again long after (egui's input time is the wall clock).
    assert_eq!(
      swap.frame(Some("b"), &all, &none, 500.0, false),
      Draw::Plain(Some("b".into()))
    );
  }

  #[test]
  fn a_cover_that_does_not_come_gives_way_to_the_placeholder_and_still_reveals_later() {
    let mut swap = Swap::default();
    let only_old = |url: &str| url == "a";
    swap.step(Some("a"), &all, &none, 0.0);
    let from = |draw: Draw| match draw {
      Draw::Reveal { from, .. } => from,
      Draw::Plain(_) => panic!("the new cover is still waited for"),
    };
    assert_eq!(
      from(swap.step(Some("b"), &only_old, &none, 1.0)).as_deref(),
      Some("a")
    );
    // One wake-up at the end of the patience, and none after it: nothing moves.
    assert_eq!(swap.wake(1.0), Some(Duration::from_secs(2)));
    assert_eq!(from(swap.step(Some("b"), &only_old, &none, 3.0)), None);
    assert_eq!(swap.wake(3.0), None);
    let Draw::Reveal { from, p, .. } = swap.step(Some("b"), &all, &none, 9.0) else {
      panic!("the late picture reveals");
    };
    assert_eq!((from, p), (None, 0.0));
    assert_eq!(swap.wake(9.0), Some(Duration::ZERO));
    assert_eq!(
      swap.step(Some("b"), &all, &none, 10.0),
      Draw::Plain(Some("b".into()))
    );
    assert_eq!(swap.wake(10.0), None);
  }

  #[test]
  fn a_cover_that_failed_gives_way_at_once_and_its_other_size_is_tried() {
    let mut swap = Swap::default();
    swap.step(Some(OTHER), &all, &none, 0.0);
    let only_old = |url: &str| url == OTHER;
    let small_failed = |url: &str| url == SMALL;
    let Draw::Reveal { from, .. } = swap.step(Some(SMALL), &only_old, &small_failed, 1.0) else {
      panic!("still waited for");
    };
    assert_eq!(from, None);
    let Draw::Reveal { to, .. } = swap.step(Some(BIG), &only_old, &small_failed, 1.1) else {
      panic!("still waited for");
    };
    assert_eq!(to.as_deref(), Some(BIG));
  }
}
