//! The keys of a track list: Delete, Ctrl+C, Ctrl+X and Ctrl+V, and the window's clipboard of
//! tracks. Lists read them next to Ctrl+A ([`super::select::select_all_pressed`]): only while the
//! pointer is over the list, never while a text field has the keyboard, a popup is open or a
//! modal dialog is up.
//!
//! egui turns Ctrl+C, Ctrl+X and Ctrl+V into [`Event::Copy`], [`Event::Cut`] and
//! [`Event::Paste`] (no key event comes with them), so those events are what is read here.
//!
//! Why two clipboards: the window keeps the copied uris (exact, any track) and puts the tracks'
//! links on the system clipboard (so they paste anywhere). A paste is the window's own tracks
//! only while the system clipboard still holds what the window put there; once it holds anything
//! else (copied in another program since) the pasted text is read for links, so a stale copy is
//! never pasted over a newer one.

use crate::egui_ui::link::Command;
use eframe::egui::{Context, Event, Id, Key, Modifiers, Popup};

/// A list key that went down this frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Press {
  Delete,
  Copy,
  Cut,
  /// The text the system clipboard held.
  Paste(String),
}

/// What a list's keys did: commands to send and tracks (their uris) to put on the clipboard.
#[derive(Debug, Default, PartialEq)]
pub struct Keyed {
  pub commands: Vec<Command>,
  pub copy: Option<Vec<String>>,
}

/// What the window copied last: the uris, and the text it put on the system clipboard for them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Held {
  pub uris: Vec<String>,
  pub text: String,
}

fn held_id() -> Id {
  Id::unique("track-clipboard")
}

/// The keys of a list this frame, taken out of the input so nothing else acts on them. `hot` says
/// the pointer is over the list.
pub fn pressed(ctx: &Context, hot: bool) -> Vec<Press> {
  if !hot
    || ctx.text_edit_focused()
    || Popup::is_any_open(ctx)
    || ctx.memory(|memory| memory.top_modal_layer().is_some())
  {
    return Vec::new();
  }
  ctx.input_mut(|input| {
    let mut out = Vec::new();
    if input.consume_key(Modifiers::NONE, Key::Delete) {
      out.push(Press::Delete);
    }
    input.events.retain(|event| match event {
      Event::Copy => {
        out.push(Press::Copy);
        false
      }
      Event::Cut => {
        out.push(Press::Cut);
        false
      }
      Event::Paste(text) => {
        out.push(Press::Paste(text.clone()));
        false
      }
      _ => true,
    });
    out
  })
}

/// What the window copied last.
pub fn held(ctx: &Context) -> Held {
  ctx
    .data(|data| data.get_temp(held_id()))
    .unwrap_or_default()
}

/// Remembers `uris` as the window's clipboard and puts their links on the system clipboard.
/// Nothing is copied when none of them has a link.
pub fn copy(ctx: &Context, uris: Vec<String>) {
  let text = links_of(&uris);
  if text.is_empty() {
    return;
  }
  ctx.copy_text(text.clone());
  ctx.data_mut(|data| data.insert_temp(held_id(), Held { uris, text }));
}

/// The track uris a paste of `text` means: the window's own copy while the text is still what it
/// put on the system clipboard, else the links and uris found in the text.
pub fn pasted(held: &Held, text: &str) -> Vec<String> {
  if !held.uris.is_empty() && text.trim() == held.text.trim() {
    return held.uris.clone();
  }
  parse(text)
}

/// The text of the copied uris, one per line: `https://open.spotify.com/track/<id>` for a Spotify
/// track, and for a local song its own `spotify:local:...` entry (it has no link; the entry is
/// what pastes back into a playlist, here or in a text a person can read).
pub fn links_of(uris: &[String]) -> String {
  uris
    .iter()
    .filter_map(|uri| match track_id(uri) {
      Some(id) => Some(format!("https://open.spotify.com/track/{id}")),
      None => local_entry(uri).map(str::to_owned),
    })
    .collect::<Vec<_>>()
    .join("\n")
}

/// `uri` when it is a well-formed local entry.
fn local_entry(uri: &str) -> Option<&str> {
  crate::core::local_entry::parse_uri(uri).map(|_| uri)
}

fn track_id(uri: &str) -> Option<&str> {
  let id = uri.strip_prefix("spotify:track:")?;
  valid_id(id).then_some(id)
}

fn valid_id(id: &str) -> bool {
  !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric())
}

/// The track uris written in `text`: `open.spotify.com/track/<id>` links (any scheme, any
/// `intl-xx/` part or `?si=` query), `spotify:track:<id>` uris and `spotify:local:...` entries,
/// in the order they appear.
pub fn parse(text: &str) -> Vec<String> {
  text
    .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
    .filter_map(|word| {
      let word = word.trim_matches(|c: char| matches!(c, '<' | '>' | '"' | '\'' | '(' | ')'));
      if let Some(id) = word.strip_prefix("spotify:track:") {
        return valid_id(id).then(|| format!("spotify:track:{id}"));
      }
      if word.starts_with("spotify:local:") {
        return local_entry(word).map(str::to_owned);
      }
      let (_, after) = word.split_once("open.spotify.com/")?;
      let mut parts = after.split('/');
      let mut kind = parts.next()?;
      // `intl-de/track/<id>`: Spotify's language prefix.
      if kind.starts_with("intl-") {
        kind = parts.next()?;
      }
      if kind != "track" {
        return None;
      }
      let id: String = parts
        .next()?
        .chars()
        .take_while(char::is_ascii_alphanumeric)
        .collect();
      valid_id(&id).then(|| format!("spotify:track:{id}"))
    })
    .collect()
}

/// Where the pasted tracks go in a playlist of `len` rows when the `selected` rows (indexes into
/// the playlist, any order) are marked: right after the last marked one, else at the end.
pub fn insert_at(selected: &[usize], len: usize) -> usize {
  selected
    .iter()
    .copied()
    .max()
    .map_or(len, |last| (last + 1).min(len))
}

/// The message a removal of `count` tracks shows.
pub fn removed_text(count: usize) -> String {
  if count == 1 {
    "Removed 1 track".to_owned()
  } else {
    format!("Removed {count} tracks")
  }
}

/// A notice for the toast that says `count` tracks were removed.
pub fn removed_notice(count: usize) -> Command {
  Command::Notice(Box::new(crate::egui_ui::toast::Notice::plain(
    removed_text(count),
  )))
}

#[cfg(test)]
mod tests {
  use super::*;

  fn uris(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| format!("spotify:track:{id}")).collect()
  }

  #[test]
  fn links_are_built_for_spotify_tracks_and_local_entries_only_one_per_line() {
    let mut list = uris(&["abc123", "def456"]);
    list.push("spotify:episode:ep1".into());
    list.push("spotify:local:x:y:z:1".into());
    list.push("file:///music/a.mp3".into());
    list.push("spotify:local:broken".into());
    assert_eq!(
      links_of(&list),
      "https://open.spotify.com/track/abc123\nhttps://open.spotify.com/track/def456\n\
       spotify:local:x:y:z:1"
    );
    assert_eq!(links_of(&[]), "");
  }

  #[test]
  fn links_and_uris_in_a_text_are_read_in_order_whatever_surrounds_them() {
    let text = "look: https://open.spotify.com/track/abc123?si=zzz\n\
      <https://open.spotify.com/intl-de/track/def456>, spotify:track:ghi789 and\n\
      http://open.spotify.com/track/jkl000/";
    assert_eq!(parse(text), uris(&["abc123", "def456", "ghi789", "jkl000"]));
  }

  #[test]
  fn a_local_entry_in_a_text_is_read_back_whole_and_never_a_file_uri() {
    let entry = "spotify:local:The+Band%2C+Guest:Live+Album:Song+One:187";
    let text = format!("copied: {entry}, file:///music/a.mp3 spotify:local:broken");
    assert_eq!(parse(&text), vec![entry.to_owned()]);
  }

  #[test]
  fn other_links_and_malformed_ids_are_not_tracks() {
    let text = "https://open.spotify.com/album/abc spotify:track: spotify:track:a-b \
      https://open.spotify.com/track/ https://example.com/track/abc plain words";
    assert!(parse(text).is_empty(), "{:?}", parse(text));
  }

  #[test]
  fn a_paste_of_what_the_window_copied_is_its_own_copy_and_anything_else_is_read_for_links() {
    let held = Held {
      uris: uris(&["a", "b"]),
      text: links_of(&uris(&["a", "b"])),
    };
    assert_eq!(pasted(&held, &held.text), uris(&["a", "b"]));
    assert_eq!(
      pasted(&held, &format!("{}\n", held.text)),
      uris(&["a", "b"])
    );
    // Copied elsewhere since: the old internal copy is not pasted.
    assert_eq!(
      pasted(&held, "https://open.spotify.com/track/zzz"),
      uris(&["zzz"])
    );
    assert!(pasted(&held, "nothing useful").is_empty());
    assert_eq!(pasted(&Held::default(), "spotify:track:q"), uris(&["q"]));
  }

  #[test]
  fn pasted_tracks_go_after_the_last_marked_row_or_at_the_end() {
    assert_eq!(insert_at(&[], 10), 10);
    assert_eq!(insert_at(&[2, 5, 3], 10), 6);
    assert_eq!(insert_at(&[9], 10), 10);
    assert_eq!(insert_at(&[40], 10), 10, "never past the end");
  }

  #[test]
  fn the_removal_toast_counts_the_tracks() {
    assert_eq!(removed_text(1), "Removed 1 track");
    assert_eq!(removed_text(4), "Removed 4 tracks");
  }

  fn run(ctx: &Context, events: Vec<Event>, hot: bool) -> Vec<Press> {
    let mut got = Vec::new();
    let input = eframe::egui::RawInput {
      events,
      ..Default::default()
    };
    ctx
      .run_ui(input, |ui| {
        got = pressed(ui.ctx(), hot);
      })
      .textures_delta
      .clear();
    got
  }

  fn key(key: Key) -> Vec<Event> {
    vec![Event::Key {
      key,
      physical_key: Some(key),
      pressed: true,
      repeat: false,
      modifiers: Modifiers::NONE,
    }]
  }

  #[test]
  fn delete_copy_cut_and_paste_are_read_only_over_the_list() {
    let ctx = Context::default();
    assert_eq!(run(&ctx, key(Key::Delete), true), [Press::Delete]);
    assert_eq!(run(&ctx, vec![Event::Copy], true), [Press::Copy]);
    assert_eq!(run(&ctx, vec![Event::Cut], true), [Press::Cut]);
    assert_eq!(
      run(&ctx, vec![Event::Paste("x".into())], true),
      [Press::Paste("x".into())]
    );
    for events in [
      key(Key::Delete),
      vec![Event::Copy],
      vec![Event::Paste("x".into())],
    ] {
      assert!(run(&ctx, events, false).is_empty(), "pointer elsewhere");
    }
  }
}
