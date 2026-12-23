//! The bar's left column (the mock's `.zl`): the 56 point cover, the title and artists, the heart.

use super::logic::Held;
use super::State;
use crate::core::action::Action;
use crate::egui_ui::cache::{Covers, Size};
use crate::egui_ui::link::Command;
use crate::egui_ui::model::{quality_label, Snapshot};
use crate::egui_ui::now::playing::{self, Out};
use crate::egui_ui::now::{typing, words};
use crate::egui_ui::style::{self, Palette};
use crate::egui_ui::widgets::{cover_swapping, Icon, IconButton, Tone};
use eframe::egui::{self, vec2, Id, Rect, Sense, Ui};
use std::time::Instant;

const PAD_LEFT: f32 = 16.0;
const PAD_RIGHT: f32 = 12.0;
const THUMB: f32 = 56.0;
const THUMB_GAP: f32 = 14.0;
const HEART: f32 = 34.0;
const HEART_GAP: f32 = 4.0;
/// The mock's `.tt` block (2 points of padding, a title line box of 15.12 px at 1.45 and an artist
/// one of 12.88 px at 1.45, 44.6 in all), centred in the bar; the line boxes are trimmed by a
/// point so the glyphs land where the mock's do (measured on a render).
const TEXT_TOP: f32 = 2.0;
pub(super) const TEXT_BLOCK: f32 = 45.0;
/// The bar's title size; the small layout's is the mock's 1.2em.
pub(super) const BAR_TITLE: f32 = 15.1;
pub(super) const HEART_WIDTH: f32 = HEART;
const TITLE_LINE: f32 = 20.0;
const ARTIST_LINE: f32 = 19.0;

#[allow(clippy::too_many_arguments)]
pub fn show(
  ui: &mut Ui,
  view: &Snapshot,
  state: &mut State,
  covers: &Covers,
  palette: &Palette,
  fit: super::Fit,
  now: Instant,
  commands: &mut Vec<Command>,
) {
  let item = view.playback.item.as_ref();
  ui.add_space(PAD_LEFT);
  let swap = ui.scope_id().with("bar-cover-swap");
  let thumb = cover_swapping(
    ui,
    palette,
    covers,
    item.and_then(|item| item.image_url.as_deref()),
    Size::Thumb,
    THUMB,
    8.0,
    false,
    swap,
  );
  playing::spot(
    ui,
    ui.scope_id().with("bar-cover"),
    thumb,
    view,
    palette,
    playing::Link::Album,
    Out {
      commands,
      opens: &mut state.opens,
    },
  );
  ui.add_space(THUMB_GAP);
  let heart_room = if fit.heart { HEART + HEART_GAP } else { 0.0 };
  // The text block is as wide as its words (up to the room there is), so the heart follows the
  // text and only reaches the cluster's right edge when the text is long.
  let room = (ui.available_width() - PAD_RIGHT - heart_room).max(0.0);
  let text_width = (natural_width(ui, view, BAR_TITLE) + 2.0).min(room);
  text(
    ui,
    view,
    palette,
    text_width,
    BAR_TITLE,
    Out {
      commands,
      opens: &mut state.opens,
    },
  );
  if fit.heart {
    ui.add_space(HEART_GAP);
    heart(ui, view, state, palette, now, commands);
  }
}

/// The title and the artists with the codec text, in a block `width` wide (the mock's `.tt`).
/// The click areas are the words' own rectangles: a click beside them is not a click on them.
pub(super) fn text(
  ui: &mut Ui,
  view: &Snapshot,
  palette: &Palette,
  width: f32,
  title_size: f32,
  out: Out,
) {
  let (block, _) = ui.allocate_exact_size(vec2(width, TEXT_BLOCK), Sense::hover());
  let title_box = Rect::from_min_size(block.min + vec2(0.0, TEXT_TOP), vec2(width, TITLE_LINE));
  let artist_box = Rect::from_min_size(
    block.min + vec2(0.0, TEXT_TOP + TITLE_LINE),
    vec2(width, ARTIST_LINE),
  );
  match view.playback.item.as_ref() {
    Some(item) => {
      let artists = item.artists.join(", ");
      let tip = format!("{}\n{artists}", item.title);
      let id = ui.scope_id().with("bar-title");
      let (shown_title, shown_artists) = typing::visible(ui.ctx(), &item.title, &artists);
      words::title_line(
        ui,
        title_box,
        id,
        view,
        palette,
        &shown_title,
        &style::semibold(title_size),
        &tip,
        Out {
          commands: &mut *out.commands,
          opens: &mut *out.opens,
        },
      );
      let quality = quality_label(view.playback.quality.as_deref());
      artist_row(
        ui,
        artist_box,
        id.with("artists"),
        view,
        palette,
        (&shown_artists, quality),
        &tip,
        out,
      );
    }
    None => {
      typing::visible(ui.ctx(), "", "");
      let galley = words::lay(
        ui,
        "Nothing playing",
        &style::regular(13.0),
        palette.text_3,
        width,
        false,
      );
      let at = egui::pos2(
        title_box.left(),
        title_box.center().y - galley.size().y / 2.0,
      );
      ui.painter().galley(at, galley, palette.text_3);
    }
  }
}

/// The width the title and the artist line (with the codec text) take at their own size, so a
/// button can sit right after them.
pub(super) fn natural_width(ui: &Ui, view: &Snapshot, title_size: f32) -> f32 {
  let measure = |text: String, font: egui::FontId| {
    ui.painter()
      .layout_no_wrap(text, font, egui::Color32::WHITE)
      .size()
      .x
  };
  let Some(item) = view.playback.item.as_ref() else {
    return measure("Nothing playing".to_owned(), style::regular(13.0));
  };
  let mut artists = item.artists.join(", ");
  if let Some(quality) = quality_label(view.playback.quality.as_deref()) {
    artists.push_str(&quality_text(quality));
  }
  measure(item.title.clone(), style::semibold(title_size))
    .max(measure(artists, style::regular(12.9)))
}

/// The like button (the mock's `#nHeart`); a click shows the new state at once.
pub(super) fn heart(
  ui: &mut Ui,
  view: &Snapshot,
  state: &mut State,
  palette: &Palette,
  now: Instant,
  commands: &mut Vec<Command>,
) {
  let track = (view.playback.item.as_ref()).and_then(|item| item.uri.as_deref());
  let actual = view.playback.liked;
  let liked = Held::settle(&mut state.liked, track, now, |held| held.value == actual);
  let liked = liked.unwrap_or(actual);
  let (icon, tone) = match (view.playback.item.is_some(), liked) {
    (false, _) => (Icon::Heart, Tone::Disabled),
    (true, true) => (Icon::HeartFilled, Tone::Liked),
    (true, false) => (Icon::Heart, Tone::Plain),
  };
  let tip = if liked {
    "Remove from Liked Songs"
  } else {
    "Save to Liked Songs"
  };
  let response = IconButton::new(icon, HEART, 20.0, tone)
    .show(ui, palette, Id::unique("bar-heart"))
    .on_hover_text(tip);
  if response.clicked() {
    state.liked = Some(Held::new(!liked, actual, track, now));
    commands.push(Command::act(Action::ToggleSaveCurrentItem));
  }
}

/// The separator and codec text after the artists, as the web GUI words it: `Artist • FLAC 44.1`.
pub fn quality_text(quality: &str) -> String {
  format!(" • {quality}")
}

/// What the artists may take of `available`: all but the codec part, which stays whole.
pub fn artist_budget(available: f32, quality_width: f32) -> f32 {
  (available - quality_width).max(0.0)
}

/// The artists (each its own link), ellipsised first, then the codec and quality (dimmer than the
/// artists, never shortened) right after them. Returns the rectangles of both parts.
#[allow(clippy::too_many_arguments)]
fn artist_row(
  ui: &Ui,
  rect: Rect,
  id: Id,
  view: &Snapshot,
  palette: &Palette,
  (shown, quality): (&str, Option<&str>),
  tip: &str,
  out: Out,
) -> (Rect, Option<Rect>) {
  let font = style::regular(12.9);
  let quality = quality.map(quality_text);
  let quality_galley = quality
    .as_ref()
    .map(|text| words::lay(ui, text, &font, palette.text_3, f32::INFINITY, false));
  let quality_width = quality_galley
    .as_ref()
    .map_or(0.0, |galley| galley.size().x);
  // The codec part is never drawn in pieces: when even it alone does not fit, it is left out.
  let (quality_galley, quality_width) = if quality_width <= rect.width() {
    (quality_galley, quality_width)
  } else {
    (None, 0.0)
  };
  let budget = artist_budget(rect.width(), quality_width);
  let end = words::artists_line(
    ui,
    Rect::from_min_size(rect.min, vec2(budget, rect.height())),
    id,
    view,
    palette,
    shown,
    &font,
    tip,
    out,
  );
  let artist_rect = Rect::from_min_max(rect.min, egui::pos2(end, rect.max.y));
  let quality_rect = quality_galley.map(|galley| {
    let at = egui::pos2(end, rect.center().y - galley.size().y / 2.0);
    let drawn = Rect::from_min_size(at, galley.size());
    ui.painter().galley(at, galley, palette.text_3);
    drawn
  });
  (artist_rect, quality_rect)
}

#[cfg(test)]
mod tests {
  use super::*;
  use eframe::egui::{Context, Pos2};

  /// Runs the artist line in a block `width` wide and returns the rectangles of its two parts.
  fn place(width: f32, artists: &str, quality: Option<&str>) -> (Rect, Option<Rect>) {
    let ctx = Context::default();
    style::install(&ctx);
    let view = Snapshot {
      playback: std::sync::Arc::new(crate::egui_ui::model::PlaybackView {
        item: Some(crate::egui_ui::model::NowPlaying {
          artists: vec![artists.to_owned()],
          ..Default::default()
        }),
        ..Default::default()
      }),
      ..Snapshot::default()
    };
    let mut out = None;
    for _ in 0..2 {
      let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width + 40.0, 60.0))),
        ..Default::default()
      };
      let mut output = ctx.run_ui(input, |ui| {
        let block = Rect::from_min_size(Pos2::new(10.0, 10.0), vec2(width, ARTIST_LINE));
        let mut commands = Vec::new();
        let mut opens = Vec::new();
        out = Some(artist_row(
          ui,
          block,
          Id::unique("t"),
          &view,
          &Palette::NEUTRAL,
          (artists, quality),
          "",
          Out {
            commands: &mut commands,
            opens: &mut opens,
          },
        ));
      });
      output.textures_delta.clear();
    }
    out.unwrap()
  }

  #[test]
  fn the_codec_text_follows_the_artist_after_a_bullet_as_the_web_player_bar_words_it() {
    assert_eq!(quality_text("FLAC 44.1"), " • FLAC 44.1");
  }

  #[test]
  fn the_artists_get_what_the_codec_part_leaves_and_never_less_than_nothing() {
    assert_eq!(artist_budget(200.0, 80.0), 120.0);
    assert_eq!(artist_budget(50.0, 80.0), 0.0);
    assert_eq!(artist_budget(200.0, 0.0), 200.0);
  }

  #[test]
  fn nothing_is_appended_when_the_engine_has_no_quality() {
    let (artists, quality) = place(300.0, "An artist", None);
    assert!(quality.is_none());
    assert!(artists.width() > 0.0);
  }

  #[test]
  fn a_block_too_narrow_for_the_codec_part_leaves_it_out_instead_of_cutting_it() {
    let (artists, quality) = place(40.0, "An artist", Some("FLAC 44.1"));
    assert!(quality.is_none());
    assert!(artists.right() <= 10.0 + 40.0 + 0.5);
  }

  #[test]
  fn in_a_roomy_block_the_codec_sits_right_after_the_artist() {
    let (artists, quality) = place(400.0, "An artist", Some("FLAC 44.1"));
    let quality = quality.unwrap();
    assert!(quality.left() >= artists.right() - 0.5);
    assert!(quality.right() <= 410.0);
  }

  #[test]
  fn in_a_narrow_block_the_artist_ellipsises_while_the_codec_part_stays_whole_and_inside() {
    let long = "Aurelia Voss, Kenji Mori, The Marlowe Set, Ines Calder";
    let (wide_artists, wide_quality) = place(600.0, long, Some("FLAC 44.1"));
    let (narrow_artists, narrow_quality) = place(150.0, long, Some("FLAC 44.1"));
    let (wide_quality, narrow_quality) = (wide_quality.unwrap(), narrow_quality.unwrap());
    assert!(narrow_artists.width() < wide_artists.width());
    assert!((narrow_quality.width() - wide_quality.width()).abs() < 0.5);
    assert!(narrow_quality.right() <= 10.0 + 150.0 + 0.5);
    assert!(narrow_artists.right() <= narrow_quality.left() + 0.5);
  }
}
