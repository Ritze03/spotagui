//! Rearranging the Library by drag and drop (sort "Custom order", playlists section only).
//!
//! The pure part decides where a dragged card would land from the pointer's place over a tile
//! ([`spot`]) and which engine move that is ([`plan`]); `library.rs` feeds it the visible cards
//! and draws the insertion line. The drag carries a [`Dragged`] payload, a type of its own: the
//! track drag (`widgets::dnd::Tracks`) and this one never answer each other's targets.

use crate::egui_ui::link::{Call, Command};
use crate::egui_ui::model::{CardKind, LibraryView, Node};
use eframe::egui::{pos2, Pos2, Rect};
use std::collections::HashSet;

/// What a drag of a Library card carries (egui's drag payload is keyed by type).
#[derive(Debug, Clone, PartialEq)]
pub struct Dragged {
  pub uri: String,
  pub name: String,
}

/// Where the pointer says the card would land.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spot {
  /// In the gap before visible card `n` (`n == len` is the end of the level).
  Gap(usize),
  /// Into the folder shown as card `n`.
  Into(usize),
}

/// The spot for the pointer over the tile of card `index`: a folder takes the middle half as
/// "into" and its outer quarters as gaps; any other tile splits at its middle.
pub fn spot(tile: Rect, pointer: Pos2, index: usize, folder: bool) -> Option<Spot> {
  if !tile.contains(pointer) {
    return None;
  }
  let at = (pointer.x - tile.left()) / tile.width().max(1.0);
  Some(if folder {
    if at < 0.25 {
      Spot::Gap(index)
    } else if at > 0.75 {
      Spot::Gap(index + 1)
    } else {
      Spot::Into(index)
    }
  } else if at < 0.5 {
    Spot::Gap(index)
  } else {
    Spot::Gap(index + 1)
  })
}

/// [`spot`] for a row of a vertical list (the left column's Playlists tab): the same split, with
/// the row's top half as the gap before it and its bottom half as the gap after it; a folder
/// row's middle half is "into". The axes are swapped and the horizontal rule is reused.
pub fn spot_in_column(row: Rect, pointer: Pos2, index: usize, folder: bool) -> Option<Spot> {
  let flip = |r: Rect| Rect::from_min_max(pos2(r.top(), r.left()), pos2(r.bottom(), r.right()));
  spot(flip(row), pos2(pointer.y, pointer.x), index, folder)
}

/// What the planner needs to know about the cards of the Library.
#[derive(Debug, Clone, Default)]
pub struct Rules {
  /// The URIs of the folders.
  pub folders: HashSet<String>,
  /// The playlists the rootlist does not list: the engine cannot place anything before them.
  pub unlisted: HashSet<String>,
  /// Folders lead their level (the setting): a card then only moves inside its own group.
  pub folders_first: bool,
}

impl Rules {
  pub fn of(library: &LibraryView, folders_first: bool) -> Rules {
    fn walk(nodes: &[Node], out: &mut HashSet<String>) {
      for node in nodes {
        if node.card.kind == CardKind::Folder {
          out.insert(node.card.uri.clone());
          walk(&node.children, out);
        }
      }
    }
    let mut folders = HashSet::new();
    walk(library.tree(true), &mut folders);
    Rules {
      folders,
      unlisted: library.unlisted.iter().cloned().collect(),
      folders_first,
    }
  }
}

/// Where a drop lands and the engine move it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drop {
  /// Where the insertion line shows: the pointer's spot, clamped to the dragged card's own group.
  pub spot: Spot,
  /// `(before, into)` for `Call::MoveLibraryItem`.
  pub before: Option<String>,
  pub into: Option<String>,
}

/// The move a drop is. `uris` are the visible cards' URIs in order, `level` the folder that is
/// open (`None`: the top level). `None` when the drop changes nothing (a gap next to the card
/// itself) or is refused (a folder onto itself, an unlisted playlist).
///
/// With folders first, the level is two groups (the folders, then the playlists) and a card only
/// rearranges inside its own: a gap in the other group clamps to the nearest edge of its own. The
/// engine move names the next card of that group (the dragged card skipped) as `before`; with
/// none, or one the rootlist does not list, it is the end of the level.
pub fn plan(
  uris: &[String],
  dragged: &str,
  spot: Spot,
  level: Option<&str>,
  rules: &Rules,
) -> Option<Drop> {
  if rules.unlisted.contains(dragged) {
    return None;
  }
  match spot {
    Spot::Into(n) => {
      let folder = uris.get(n)?;
      (folder != dragged && !rules.unlisted.contains(folder)).then(|| Drop {
        spot,
        before: None,
        into: Some(folder.clone()),
      })
    }
    Spot::Gap(n) => {
      let (low, high) = if rules.folders_first {
        let folders = uris
          .iter()
          .take_while(|uri| rules.folders.contains(*uri))
          .count();
        if rules.folders.contains(dragged) {
          (0, folders)
        } else {
          (folders, uris.len())
        }
      } else {
        (0, uris.len())
      };
      let gap = n.clamp(low, high.max(low));
      if let Some(at) = uris.iter().position(|uri| uri == dragged) {
        if gap == at || gap == at + 1 {
          return None;
        }
      }
      let next = uris
        .get(gap..high.max(gap))
        .unwrap_or_default()
        .iter()
        .find(|uri| *uri != dragged)
        .filter(|uri| !rules.unlisted.contains(*uri));
      Some(Drop {
        spot: Spot::Gap(gap),
        before: next.cloned(),
        into: if next.is_some() {
          None
        } else {
          level.map(str::to_owned)
        },
      })
    }
  }
}

/// The command a drop sends.
pub fn command(dragged: &str, before: Option<String>, into: Option<String>) -> Command {
  Command::Call(Call::MoveLibraryItem {
    item: dragged.to_owned(),
    before,
    into,
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use eframe::egui::{pos2, vec2};

  fn tile() -> Rect {
    Rect::from_min_size(pos2(100.0, 0.0), vec2(100.0, 140.0))
  }

  #[test]
  fn a_row_of_a_column_splits_at_its_middle_from_the_top_and_a_folder_row_has_an_into_zone() {
    let row = Rect::from_min_size(pos2(0.0, 100.0), vec2(250.0, 48.0));
    assert_eq!(
      spot_in_column(row, pos2(30.0, 105.0), 4, false),
      Some(Spot::Gap(4))
    );
    assert_eq!(
      spot_in_column(row, pos2(30.0, 140.0), 4, false),
      Some(Spot::Gap(5))
    );
    assert_eq!(
      spot_in_column(row, pos2(30.0, 105.0), 4, true),
      Some(Spot::Gap(4))
    );
    assert_eq!(
      spot_in_column(row, pos2(30.0, 124.0), 4, true),
      Some(Spot::Into(4))
    );
    assert_eq!(
      spot_in_column(row, pos2(30.0, 146.0), 4, true),
      Some(Spot::Gap(5))
    );
    assert_eq!(spot_in_column(row, pos2(30.0, 99.0), 4, true), None);
  }

  #[test]
  fn a_plain_tile_splits_at_its_middle_and_a_folder_has_an_into_zone() {
    assert_eq!(
      spot(tile(), pos2(120.0, 10.0), 2, false),
      Some(Spot::Gap(2))
    );
    assert_eq!(
      spot(tile(), pos2(180.0, 10.0), 2, false),
      Some(Spot::Gap(3))
    );
    assert_eq!(spot(tile(), pos2(110.0, 10.0), 1, true), Some(Spot::Gap(1)));
    assert_eq!(
      spot(tile(), pos2(150.0, 10.0), 1, true),
      Some(Spot::Into(1))
    );
    assert_eq!(spot(tile(), pos2(190.0, 10.0), 1, true), Some(Spot::Gap(2)));
    assert_eq!(
      spot(tile(), pos2(50.0, 10.0), 1, true),
      None,
      "outside the tile"
    );
  }

  fn rules(folders_first: bool) -> Rules {
    Rules {
      folders: ["f"].map(String::from).into(),
      unlisted: ["u"].map(String::from).into(),
      folders_first,
    }
  }

  fn go(
    uris: &[&str],
    dragged: &str,
    spot: Spot,
    level: Option<&str>,
    rules: &Rules,
  ) -> Option<(Spot, Option<String>, Option<String>)> {
    let uris: Vec<String> = uris.iter().map(|u| (*u).to_owned()).collect();
    plan(&uris, dragged, spot, level, rules).map(|d| (d.spot, d.before, d.into))
  }

  #[test]
  fn a_gap_names_the_card_it_lands_before_and_the_end_names_the_open_folder() {
    let r = rules(false);
    let list = ["a", "f", "b"];
    assert_eq!(
      go(&list, "b", Spot::Gap(0), None, &r),
      Some((Spot::Gap(0), Some("a".into()), None))
    );
    assert_eq!(
      go(&list, "a", Spot::Gap(3), None, &r),
      Some((Spot::Gap(3), None, None))
    );
    assert_eq!(
      go(&list, "a", Spot::Gap(3), Some("spotify:folder:1"), &r),
      Some((Spot::Gap(3), None, Some("spotify:folder:1".into())))
    );
  }

  #[test]
  fn dropping_next_to_itself_or_a_folder_on_itself_does_nothing() {
    let r = rules(false);
    let list = ["a", "f", "b"];
    assert_eq!(go(&list, "f", Spot::Gap(1), None, &r), None);
    assert_eq!(go(&list, "f", Spot::Gap(2), None, &r), None);
    assert_eq!(go(&list, "b", Spot::Gap(3), None, &r), None);
    assert_eq!(go(&list, "f", Spot::Into(1), None, &r), None);
  }

  #[test]
  fn dropping_on_a_folder_moves_into_it() {
    let r = rules(false);
    let list = ["a", "f", "b"];
    assert_eq!(
      go(&list, "a", Spot::Into(1), None, &r),
      Some((Spot::Into(1), None, Some("f".into())))
    );
    assert_eq!(go(&list, "a", Spot::Into(9), None, &r), None);
  }

  #[test]
  fn with_folders_first_a_gap_in_the_other_group_clamps_to_the_edge_of_the_cards_own() {
    // Visible: folders f, g, then playlists a, b, c.
    let r = Rules {
      folders: ["f", "g"].map(String::from).into(),
      ..rules(true)
    };
    let list = ["f", "g", "a", "b", "c"];
    // A playlist over the folders lands at the start of the playlists, before the first one.
    assert_eq!(
      go(&list, "c", Spot::Gap(0), None, &r),
      Some((Spot::Gap(2), Some("a".into()), None))
    );
    assert_eq!(
      go(&list, "c", Spot::Gap(1), None, &r),
      Some((Spot::Gap(2), Some("a".into()), None))
    );
    // A folder over the playlists lands after the last folder: the engine names no later
    // folder, so it is the end of the level.
    assert_eq!(
      go(&list, "f", Spot::Gap(4), None, &r),
      Some((Spot::Gap(2), None, None))
    );
    // A folder dropped before the second folder is a no-op, the clamp makes it next to itself.
    assert_eq!(go(&list, "g", Spot::Gap(4), None, &r), None);
    // Inside a group nothing is clamped, and the dragged card is skipped as the next card.
    assert_eq!(
      go(&list, "a", Spot::Gap(5), None, &r),
      Some((Spot::Gap(5), None, None))
    );
    assert_eq!(
      go(&list, "b", Spot::Gap(2), None, &r),
      Some((Spot::Gap(2), Some("a".into()), None))
    );
  }

  #[test]
  fn without_folders_first_a_folder_and_a_playlist_move_anywhere_in_the_rootlist_order() {
    let r = rules(false);
    let list = ["a", "f", "b"];
    assert_eq!(
      go(&list, "f", Spot::Gap(3), None, &r),
      Some((Spot::Gap(3), None, None))
    );
    assert_eq!(
      go(&list, "b", Spot::Gap(1), None, &r),
      Some((Spot::Gap(1), Some("f".into()), None))
    );
  }

  #[test]
  fn a_drop_before_an_unlisted_playlist_is_the_end_of_the_level_and_an_unlisted_one_cannot_move() {
    let r = rules(true);
    let list = ["f", "a", "u"];
    assert_eq!(
      go(&list, "f", Spot::Gap(0), None, &r),
      None,
      "next to itself"
    );
    assert_eq!(
      go(&list, "a", Spot::Gap(2), None, &r),
      None,
      "a is already before u: nothing visible changes"
    );
    assert_eq!(
      go(&["a", "b", "u"], "a", Spot::Gap(2), None, &r),
      Some((Spot::Gap(2), None, None)),
      "before u: the end of the level"
    );
    assert_eq!(go(&list, "u", Spot::Gap(1), None, &r), None);
    assert_eq!(go(&list, "u", Spot::Into(0), None, &r), None);
  }

  #[test]
  fn a_move_is_the_engine_call_with_the_item_and_its_target() {
    assert_eq!(
      command("a", Some("b".into()), None),
      Command::Call(Call::MoveLibraryItem {
        item: "a".into(),
        before: Some("b".into()),
        into: None
      })
    );
  }
}
