//! Home (the mock's `renderHome`): a greeting, where to jump back in, Spotify's made-for-you
//! shelves and the albums played lately. A shelf the engine cannot fill is not drawn.

use super::card::{self, Grid, Tile};
use super::{heading, quiet, scroll, Pick};
use crate::egui_ui::cache::Covers;
use crate::egui_ui::model::{Card, Phase, Snapshot};
use crate::egui_ui::style::Palette;
use crate::egui_ui::widgets::Icon;
use chrono::Timelike;
use eframe::egui::{vec2, Ui};

/// The wide cards' columns: two when the area is wide enough, as the mock does above 1000 px.
const WIDE_TWO_COLUMNS: f32 = 600.0;
const WIDE_GAP: f32 = 12.0;
/// At most this many made-for-you shelves.
const SHELVES: usize = 3;

/// The greeting for an hour of the day (0 to 23).
pub fn greeting(hour: u32) -> &'static str {
  match hour {
    5..=11 => "Good morning",
    12..=17 => "Good afternoon",
    _ => "Good evening",
  }
}

pub fn show(
  ui: &mut Ui,
  view: &Snapshot,
  covers: &Covers,
  palette: &Palette,
  picks: &mut Vec<Pick>,
) {
  let home = &view.home;
  scroll(ui, "home", |ui| {
    super::greet(ui, palette, greeting(chrono::Local::now().hour()));
    quiet(ui, palette, "Pick up where you left off.");
    ui.add_space(4.0);
    if home.is_empty() {
      ui.add_space(22.0);
      let hint = if *view.phase == Phase::Running && !view.connection.spotify_connected {
        "Connect to Spotify and your playlists and recent listening show up here."
      } else {
        "Your playlists and recent listening show up here once Spotify has answered."
      };
      quiet(ui, palette, hint);
      return;
    }
    if !home.jump_back.is_empty() {
      heading(ui, palette, "Jump back in", false);
      tiles(
        ui,
        palette,
        covers,
        ("jump-back", &home.jump_back),
        Tile::Grid,
        picks,
      );
    }
    let many = home.made_for_you.len() > 1;
    for shelf in home.made_for_you.iter().take(SHELVES) {
      let title = if many {
        shelf.title.as_str()
      } else {
        "Made for you"
      };
      heading(ui, palette, title, false);
      wide_cards(ui, palette, covers, (&shelf.title, &shelf.cards), picks);
    }
    if !home.recent.is_empty() {
      heading(ui, palette, "Recently played", false);
      tiles(
        ui,
        palette,
        covers,
        ("recent", &home.recent),
        Tile::Small,
        picks,
      );
    }
  });
}

/// A grid of tiles that fills the width.
fn tiles(
  ui: &mut Ui,
  palette: &Palette,
  covers: &Covers,
  (shelf, cards): (&str, &[Card]),
  look: Tile,
  picks: &mut Vec<Pick>,
) {
  let grid = Grid::new(ui.available_width(), look);
  for row in 0..grid.rows(cards.len()) {
    grid.shelf_row(ui, shelf, row, cards.len(), |ui, index| {
      let card = &cards[index];
      push_pick(
        card::tile(ui, palette, covers, card, grid.width, look, false),
        card,
        picks,
      );
    });
  }
}

/// The two-column (or one-column) grid of wide cards.
fn wide_cards(
  ui: &mut Ui,
  palette: &Palette,
  covers: &Covers,
  (shelf, cards): (&str, &[Card]),
  picks: &mut Vec<Pick>,
) {
  let columns = if ui.available_width() >= WIDE_TWO_COLUMNS {
    2
  } else {
    1
  };
  let width = (ui.available_width() - WIDE_GAP * (columns as f32 - 1.0)) / columns as f32;
  for (row, pair) in cards.chunks(columns).enumerate() {
    ui.horizontal_top(|ui| {
      ui.spacing_mut().item_spacing = vec2(WIDE_GAP, 0.0);
      for (column, card) in pair.iter().enumerate() {
        let out = ui
          .push_id((shelf, row, column), |ui| {
            card::wide(ui, palette, covers, card, width, Some(Icon::Lyrics))
          })
          .inner;
        push_pick(out, card, picks);
      }
    });
    ui.add_space(WIDE_GAP);
  }
}

pub(super) fn push_pick(out: card::Out, card: &Card, picks: &mut Vec<Pick>) {
  if out.play {
    picks.push(Pick::Play(card.clone()));
  } else if out.open {
    picks.push(Pick::Open(card.clone()));
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_greeting_follows_the_hour() {
    assert_eq!(greeting(4), "Good evening");
    assert_eq!(greeting(5), "Good morning");
    assert_eq!(greeting(11), "Good morning");
    assert_eq!(greeting(12), "Good afternoon");
    assert_eq!(greeting(17), "Good afternoon");
    assert_eq!(greeting(18), "Good evening");
    assert_eq!(greeting(23), "Good evening");
  }

  #[test]
  fn a_play_click_wins_over_the_open_click_of_the_same_card() {
    let card = Card {
      kind: crate::egui_ui::model::CardKind::Album,
      uri: "spotify:album:a".into(),
      name: "A".into(),
      sub: String::new(),
      image_url: None,
      pinned: false,
    };
    let mut picks = Vec::new();
    push_pick(
      card::Out {
        open: true,
        play: true,
        dropped: false,
        rect: None,
        drag_started: false,
      },
      &card,
      &mut picks,
    );
    push_pick(card::Out::default(), &card, &mut picks);
    assert_eq!(picks.len(), 1);
    assert!(matches!(picks[0], Pick::Play(_)));
  }

  #[test]
  fn a_card_in_two_shelves_opens_from_either_tile() {
    use eframe::egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect};
    let cards = vec![Card {
      kind: crate::egui_ui::model::CardKind::Album,
      uri: "spotify:album:a".into(),
      name: "A".into(),
      sub: String::new(),
      image_url: None,
      pinned: false,
    }];
    for wide in [false, true] {
      let ctx = Context::default();
      crate::egui_ui::style::install(&ctx);
      let mut tops = Vec::new();
      let mut opened = 0;
      let mut frame = |events: Vec<Event>, tops: &mut Vec<Pos2>| {
        let input = RawInput {
          screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 900.0))),
          events,
          ..Default::default()
        };
        let mut picks = Vec::new();
        tops.clear();
        let mut output = ctx.run_ui(input, |ui| {
          for shelf in ["one", "two"] {
            tops.push(ui.cursor().min);
            let (palette, covers) = (Palette::NEUTRAL, Covers::off());
            if wide {
              wide_cards(ui, &palette, &covers, (shelf, &cards), &mut picks);
            } else {
              tiles(
                ui,
                &palette,
                &covers,
                (shelf, &cards),
                Tile::Small,
                &mut picks,
              );
            }
          }
        });
        output.textures_delta.clear();
        picks.len()
      };
      frame(vec![], &mut tops);
      for shelf in 0..2 {
        let at = tops[shelf] + vec2(20.0, 20.0);
        let press = |pressed| Event::PointerButton {
          pos: at,
          button: PointerButton::Primary,
          pressed,
          modifiers: Modifiers::NONE,
        };
        for event in [Event::PointerMoved(at), press(true), press(false)] {
          opened += frame(vec![event], &mut tops);
        }
        assert_eq!(opened, shelf + 1, "shelf {shelf}, wide {wide}");
      }
    }
  }
}
