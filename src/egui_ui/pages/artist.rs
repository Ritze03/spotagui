//! What is the artist page's own: the Popular list's length, the discography shelves (albums,
//! singles and EPs, compilations, appears on) and the "Fans also like" shelf. The rest of the page
//! (header, buttons, track table) is the collection page's.

use super::card::{self, Grid, Tile};
use super::home::push_pick;
use super::Pick;
use crate::egui_ui::cache::Covers;
use crate::egui_ui::model::{Card, CollectionView};
use crate::egui_ui::style::{self, Palette};
use eframe::egui::text::LayoutJob;
use eframe::egui::{Align, CursorIcon, Layout, RichText, Sense, Ui};

/// Popular shows this many top tracks, and this many after "See more".
pub const POPULAR: usize = 5;
pub const POPULAR_MORE: usize = 10;

/// How many of the `listed` top tracks Popular draws: five, ten when expanded, all of them
/// while a filter narrows the list.
pub fn popular_rows(listed: usize, expanded: bool, filtering: bool) -> usize {
  if filtering {
    return listed;
  }
  listed.min(if expanded { POPULAR_MORE } else { POPULAR })
}

/// More top tracks exist than the collapsed list shows.
pub fn can_expand(listed: usize) -> bool {
  listed > POPULAR
}

pub const FANS: &str = "Fans also like";

/// A row of cards under one title.
pub struct Shelf<'a> {
  pub title: &'static str,
  pub cards: Vec<&'a Card>,
}

/// The release year a card's line ends with ("Artist · 2021", "2021"), or empty.
pub fn year_of(card: &Card) -> &str {
  let tail = card.sub.rsplit(" · ").next().unwrap_or("");
  if tail.len() == 4 && tail.bytes().all(|b| b.is_ascii_digit()) {
    tail
  } else {
    ""
  }
}

/// The line under a release's title: the year, then what it is.
pub fn release_line(card: &Card, kind: &str) -> String {
  let what = match kind {
    "single" => "Single",
    "compilation" => "Compilation",
    _ => "Album",
  };
  match year_of(card) {
    "" => what.to_owned(),
    year => format!("{year} · {what}"),
  }
}

/// The artist's albums grouped as Spotify's page does, each shelf newest first. A release whose
/// artist line does not name this artist is one they appear on.
pub fn shelves(view: &CollectionView) -> Vec<Shelf<'_>> {
  let mut groups: [Vec<&Card>; 4] = Default::default();
  let name = view.title.to_lowercase();
  for (index, card) in view.albums.iter().enumerate() {
    let kind = view.album_kinds.get(index).map_or("album", String::as_str);
    let names = card
      .sub
      .strip_suffix(year_of(card))
      .unwrap_or(&card.sub)
      .trim_end_matches([' ', '·'])
      .to_lowercase();
    let guest = !name.is_empty() && !names.is_empty() && !names.contains(&name);
    let group = match (guest, kind) {
      (true, _) => 3,
      (_, "single") => 1,
      (_, "compilation") => 2,
      _ => 0,
    };
    groups[group].push(card);
  }
  let titles = ["Albums", "Singles and EPs", "Compilations", "Appears on"];
  groups
    .into_iter()
    .zip(titles)
    .filter(|(cards, _)| !cards.is_empty())
    .map(|(mut cards, title)| {
      // Stable: releases of one year keep the engine's order.
      cards.sort_by(|a, b| year_of(b).cmp(year_of(a)));
      Shelf { title, cards }
    })
    .collect()
}

pub(super) fn link(ui: &mut Ui, palette: &Palette, text: &str) -> bool {
  let galley = ui
    .painter()
    .layout_no_wrap(text.to_owned(), style::semibold(13.0), palette.text_2);
  let (rect, response) = ui.allocate_exact_size(galley.size(), Sense::click());
  let colour = if response.hovered() {
    palette.text
  } else {
    palette.text_2
  };
  ui.painter().galley(rect.min, galley, colour);
  response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

/// A shelf's title with "Show all" / "Show less" at the right when it holds more than a row.
pub(super) fn shelf_head(ui: &mut Ui, palette: &Palette, title: &str, more: Option<bool>) -> bool {
  ui.add_space(22.0);
  let mut toggled = false;
  ui.horizontal(|ui| {
    ui.label(
      RichText::new(title)
        .font(style::semibold(18.2))
        .color(palette.text),
    );
    if let Some(open) = more {
      ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        toggled = link(ui, palette, if open { "Show less" } else { "Show all" });
      });
    }
  });
  ui.add_space(14.0);
  toggled
}

/// The "See more" / "Show less" link under Popular; true when clicked.
pub fn see_more(ui: &mut Ui, palette: &Palette, expanded: bool) -> bool {
  ui.add_space(8.0);
  let clicked = link(ui, palette, if expanded { "Show less" } else { "See more" });
  ui.add_space(4.0);
  clicked
}

/// The discography shelves, then the related artists. `open` holds the titles of the shelves
/// that show every card; the others show one row.
pub fn sections(
  ui: &mut Ui,
  palette: &Palette,
  covers: &Covers,
  view: &CollectionView,
  open: &mut Vec<&'static str>,
  picks: &mut Vec<Pick>,
) {
  let mut all: Vec<Shelf> = shelves(view);
  if !view.related.is_empty() {
    all.push(Shelf {
      title: FANS,
      cards: view.related.iter().collect(),
    });
  }
  for shelf in all {
    let grid = Grid::new(ui.available_width(), Tile::Grid);
    let expanded = open.contains(&shelf.title);
    let more = (shelf.cards.len() > grid.columns).then_some(expanded);
    if shelf_head(ui, palette, shelf.title, more) {
      if expanded {
        open.retain(|title| *title != shelf.title);
      } else {
        open.push(shelf.title);
      }
    }
    let shown = if expanded {
      shelf.cards.len()
    } else {
      shelf.cards.len().min(grid.columns)
    };
    for row in 0..grid.rows(shown) {
      grid.shelf_row(ui, shelf.title, row, shown, |ui, index| {
        let card = shelf.cards[index];
        let mut tile = card.clone();
        if shelf.title != FANS {
          tile.sub = release_line(card, kind_of(view, card));
        }
        push_pick(
          card::tile(ui, palette, covers, &tile, grid.width, Tile::Grid, false),
          card,
          picks,
        );
      });
    }
  }
}

/// How many lines of the biography show before "Show more", and the widest a line of it gets.
const ABOUT_LINES: usize = 4;
const ABOUT_WIDTH: f32 = 680.0;

/// The "About" section at the page's end: the active years, then the biography cut at
/// [`ABOUT_LINES`] lines with "Show more" / "Show less" when it is longer. Nothing without both.
/// *Why last:* it is read after the music, as on Spotify's page, and a long text there pushes
/// nothing else down. The galleys come from egui's cache (the job is the same every frame).
pub fn about(ui: &mut Ui, palette: &Palette, view: &CollectionView, open: &mut bool) {
  if view.about.is_empty() && view.active.is_empty() {
    return;
  }
  shelf_head(ui, palette, "About", None);
  if !view.active.is_empty() {
    ui.label(
      RichText::new(&view.active)
        .font(style::regular(13.0))
        .color(palette.text_2),
    );
  }
  if view.about.is_empty() {
    return;
  }
  ui.add_space(8.0);
  let width = ui.available_width().min(ABOUT_WIDTH);
  let font = style::regular(14.0);
  let job = |max_rows: usize| {
    let mut job = LayoutJob::simple(view.about.clone(), font.clone(), palette.text, width);
    job.wrap.max_rows = max_rows;
    job.wrap.break_anywhere = false;
    job
  };
  let full = ui.painter().layout_job(job(usize::MAX));
  let long = full.rows.len() > ABOUT_LINES;
  let galley = if long && !*open {
    ui.painter().layout_job(job(ABOUT_LINES))
  } else {
    full
  };
  let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
  ui.painter().galley(rect.left_top(), galley, palette.text);
  if long {
    ui.add_space(8.0);
    if link(ui, palette, if *open { "Show less" } else { "Show more" }) {
      *open = !*open;
    }
  }
  ui.add_space(4.0);
}

/// The `album_type` of `card`, `album` when the snapshot has none.
fn kind_of<'a>(view: &'a CollectionView, card: &Card) -> &'a str {
  view
    .albums
    .iter()
    .position(|album| album.uri == card.uri)
    .and_then(|index| view.album_kinds.get(index))
    .map_or("album", String::as_str)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::egui_ui::model::{CardKind, Kind};

  fn release(name: &str, sub: &str) -> Card {
    Card {
      kind: CardKind::Album,
      uri: format!("spotify:album:{name}"),
      name: name.into(),
      sub: sub.into(),
      image_url: None,
      pinned: false,
    }
  }

  fn artist(releases: &[(&str, &str, &str)]) -> CollectionView {
    CollectionView {
      kind: Kind::Artist,
      key: "ar".into(),
      title: "Oku".into(),
      albums: releases.iter().map(|(n, _, s)| release(n, s)).collect(),
      album_kinds: releases.iter().map(|(_, k, _)| (*k).to_owned()).collect(),
      ..CollectionView::default()
    }
  }

  #[test]
  fn popular_shows_five_then_ten_and_everything_while_filtering() {
    assert_eq!(popular_rows(10, false, false), 5);
    assert_eq!(popular_rows(10, true, false), 10);
    assert_eq!(popular_rows(14, true, false), 10);
    assert_eq!(popular_rows(3, true, false), 3);
    assert_eq!(popular_rows(10, false, true), 10);
    assert!(can_expand(6) && !can_expand(5));
  }

  #[test]
  fn the_discography_is_grouped_by_type_and_each_shelf_is_newest_first() {
    let view = artist(&[
      ("Old", "album", "Oku · 2016"),
      ("Cut", "single", "Oku · 2020"),
      ("New", "album", "Oku · 2024"),
      ("Best", "compilation", "Oku · 2022"),
      ("Mid", "album", "Oku · 2020"),
      ("Guest", "album", "Someone Else · 2023"),
    ]);
    let shelves = shelves(&view);
    let titles: Vec<_> = shelves.iter().map(|s| s.title).collect();
    assert_eq!(
      titles,
      ["Albums", "Singles and EPs", "Compilations", "Appears on"]
    );
    let names = |n: usize| {
      shelves[n]
        .cards
        .iter()
        .map(|c| c.name.as_str())
        .collect::<Vec<_>>()
    };
    assert_eq!(names(0), ["New", "Mid", "Old"]);
    assert_eq!(names(1), ["Cut"]);
    assert_eq!(names(3), ["Guest"]);
  }

  #[test]
  fn an_artist_with_no_albums_has_no_shelves_and_an_old_snapshot_files_them_as_albums() {
    assert!(shelves(&artist(&[])).is_empty());
    let mut old = artist(&[("A", "single", "Oku · 2020")]);
    old.album_kinds.clear();
    let shelves = shelves(&old);
    assert_eq!((shelves.len(), shelves[0].title), (1, "Albums"));
  }

  fn about_height(view: &CollectionView, open: bool) -> f32 {
    let ctx = eframe::egui::Context::default();
    style::install(&ctx);
    let mut height = 0.0;
    let mut state = open;
    let mut output = ctx.run_ui(eframe::egui::RawInput::default(), |ui| {
      let before = ui.min_rect().height();
      about(ui, &Palette::NEUTRAL, view, &mut state);
      height = ui.min_rect().height() - before;
    });
    output.textures_delta.clear();
    height
  }

  #[test]
  fn the_about_section_is_absent_without_data_and_collapses_a_long_text() {
    let none = artist(&[]);
    assert_eq!(about_height(&none, false), 0.0);
    let years = CollectionView {
      active: "Active since 1994".into(),
      ..artist(&[])
    };
    assert!(about_height(&years, false) > 0.0);
    let short = CollectionView {
      about: "One line.".into(),
      ..artist(&[])
    };
    assert_eq!(about_height(&short, false), about_height(&short, true));
    let long = CollectionView {
      about: "A paragraph of text that goes on for a while. ".repeat(40),
      ..artist(&[])
    };
    assert!(about_height(&long, false) < about_height(&long, true));
  }

  #[test]
  fn an_old_artist_snapshot_without_about_still_loads() {
    let mut old = serde_json::to_value(crate::egui_ui::demo::artist_page()).unwrap();
    let object = old.as_object_mut().unwrap();
    object.remove("about");
    object.remove("active");
    let loaded: CollectionView = serde_json::from_value(old).unwrap();
    assert!(loaded.about.is_empty() && loaded.active.is_empty());
  }

  #[test]
  fn a_release_line_gives_the_year_and_what_it_is() {
    let card = release("X", "Oku · 2021");
    assert_eq!(release_line(&card, "single"), "2021 · Single");
    assert_eq!(release_line(&release("Y", "Oku"), ""), "Album");
  }
}
