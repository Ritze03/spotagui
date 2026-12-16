//! Dragging tracks onto playlists, on egui's own drag-and-drop payload (`Response::dnd_*`;
//! Escape and a release elsewhere cancel by themselves). A drag carries a [`Tracks`] payload: a
//! list of track URIs and a label, so one track and a later selection travel the same way.
//!
//! - A source calls [`drag_source`] with its response (`Sense::click_and_drag`: a click that
//!   does not move stays a click, egui's drag threshold decides).
//! - A target that takes tracks calls [`over`] with its response: it paints the highlight while
//!   a payload is over it and says when it is dropped. Only playlists the user can edit accept
//!   ([`accepts`], the list the song menu's "Add to playlist" uses); the others show nothing.
//! - [`add_commands`] is what a drop sends: the very command the menu's entry sends, per track.
//! - A collapsed folder under the pointer opens after [`DWELL`] ([`dwell_step`] decides).
//! - [`ghost`] draws the small card that follows the pointer; the shell calls it once a frame.

use super::cover::paint as paint_cover;
use crate::egui_ui::cache::{Covers, Size};
use crate::egui_ui::link::Command;
use crate::egui_ui::menu::{self, Act, Place, Subject};
use crate::egui_ui::style::{self, Palette};
use crate::egui_ui::toast::Notice;
use eframe::egui::{
  self, pos2, vec2, Area, Color32, Context, CornerRadius, Id, Order, Rect, Response, Sense, Stroke,
  StrokeKind, Ui,
};
use std::sync::Arc;

/// How long a drag rests on a collapsed folder before it opens.
pub const DWELL: f64 = 0.7;

/// What a drag carries.
#[derive(Debug, Clone, PartialEq)]
pub struct Tracks {
  /// The tracks' URIs, in the order they go in.
  pub uris: Vec<String>,
  /// The name of one track (the ghost's text); a list shows "N tracks".
  pub label: String,
  /// The cover of the first track, for the ghost.
  pub image_url: Option<String>,
  /// Where the rows were dragged from, when their own list can reorder them.
  pub from: Option<Origin>,
}

/// The rows a drag took out of a list that can reorder them (the native queue).
#[derive(Debug, Clone, PartialEq)]
pub struct Origin {
  pub list: &'static str,
  /// The rows' indices, ascending.
  pub rows: Vec<usize>,
}

impl Tracks {
  pub fn one(uri: &str, title: &str, image_url: Option<&str>) -> Tracks {
    Tracks {
      uris: vec![uri.to_owned()],
      label: title.to_owned(),
      image_url: image_url.map(str::to_owned),
      from: None,
    }
  }

  /// The tracks a playlist may take (`model::can_join_playlist`: callers pass `playlist_uri_of`) among `rows` (URI, title, cover), in the order given: one track is
  /// named, several are "N tracks"; the cover is the first one's. None when no row is a track.
  pub fn of_rows<'a>(
    rows: impl IntoIterator<Item = (&'a str, &'a str, Option<&'a str>)>,
  ) -> Option<Tracks> {
    let mut tracks: Option<Tracks> = None;
    for (uri, title, image) in rows {
      if !crate::egui_ui::model::can_join_playlist(uri) {
        continue;
      }
      match &mut tracks {
        None => tracks = Some(Tracks::one(uri, title, image)),
        Some(held) => held.uris.push(uri.to_owned()),
      }
    }
    tracks
  }

  /// How many rows are dragged (the tracks a playlist could take can be fewer).
  pub fn count(&self) -> usize {
    self
      .from
      .as_ref()
      .map_or(self.uris.len(), |from| from.rows.len())
  }

  /// The ghost's text.
  pub fn ghost_text(&self) -> String {
    match self.count() {
      1 => self.label.clone(),
      n => format!("{n} tracks"),
    }
  }
}

/// Makes `response` a drag source when the drag starts; `make` is only called then, and may
/// decline (a row with no URI carries nothing).
pub fn drag_source(response: &Response, make: impl FnOnce() -> Option<Tracks>) {
  if response.drag_started() {
    if let Some(tracks) = make() {
      response.dnd_set_drag_payload(tracks);
    }
  }
}

/// The tracks being dragged.
pub fn payload(ctx: &Context) -> Option<Arc<Tracks>> {
  egui::DragAndDrop::payload::<Tracks>(ctx)
}

/// Whether a playlist takes dropped tracks: the user's own and collaborative ones.
pub fn accepts(editable: &[String], playlist: &str) -> bool {
  editable.iter().any(|uri| uri == playlist)
}

/// What dropping `tracks` on `playlist` sends: the menu's "Add to playlist" command, per track.
pub fn add_commands(tracks: &Tracks, playlist: &str) -> Vec<Command> {
  tracks
    .uris
    .iter()
    .flat_map(|uri| {
      let subject = Subject::of_playlist_uri(uri);
      menu::run(&Act::AddTo(playlist.to_owned()), &subject, &Place::Search).commands
    })
    .collect()
}

/// What dropping `tracks` on the playlist card or row `playlist` (called `title`) sends, checked
/// against the membership record: tracks the playlist already holds are skipped, with the
/// "Already in <playlist>" notice and its "Add anyway" action. Where the record does not know the
/// playlist, everything is added.
pub fn add_checked(ctx: &Context, tracks: &Tracks, playlist: &str, title: &str) -> Vec<Command> {
  let record = crate::egui_ui::cache::membership_of(ctx);
  checked(tracks, playlist, title, |uri| {
    record
      .as_ref()
      .and_then(|record| record.contains(playlist, uri))
  })
}

fn checked(
  tracks: &Tracks,
  playlist: &str,
  title: &str,
  held: impl Fn(&str) -> Option<bool>,
) -> Vec<Command> {
  let (already, new): (Vec<String>, Vec<String>) = tracks
    .uris
    .iter()
    .cloned()
    .partition(|uri| held(uri) == Some(true));
  let with = |uris: Vec<String>| Tracks {
    uris,
    ..tracks.clone()
  };
  let mut out = Vec::new();
  if !new.is_empty() {
    out.extend(add_commands(&with(new), playlist));
  }
  if !already.is_empty() {
    let text = if out.is_empty() {
      format!("Already in {title}")
    } else {
      format!("{} already there", already.len())
    };
    out.push(Command::Notice(Box::new(Notice {
      text,
      action: Some((
        "Add anyway".to_owned(),
        add_commands(&with(already), playlist),
      )),
    })));
  }
  out
}

/// What a target sees of a drag over it.
#[derive(Debug, Clone, PartialEq)]
pub enum Over {
  /// Nothing is over it, or it does not take the tracks.
  Nothing,
  /// Tracks are over it (the highlight is drawn).
  Hover,
  /// The tracks were released on it.
  Drop(Arc<Tracks>),
}

/// The drag over `response`: with `accepting` set, paints the highlight over `rect` while tracks
/// are above it and reports the drop. A target that does not accept shows nothing.
pub fn over(
  ui: &Ui,
  response: &Response,
  rect: Rect,
  radius: f32,
  palette: &Palette,
  accepting: bool,
) -> Over {
  zone(
    ui,
    response.contains_pointer(),
    rect,
    radius,
    palette,
    accepting,
  )
}

/// [`over`] for an area that has no widget of its own (a whole table): `inside` says whether the
/// pointer is in it.
pub fn zone(
  ui: &Ui,
  inside: bool,
  rect: Rect,
  radius: f32,
  palette: &Palette,
  accepting: bool,
) -> Over {
  let Some(tracks) = payload(ui.ctx()).filter(|_| inside && accepting) else {
    return Over::Nothing;
  };
  let fill = palette.accent.gamma_multiply(0.22);
  ui.painter().rect_filled(rect, radius, fill);
  ui.painter().rect_stroke(
    rect,
    CornerRadius::same(radius as u8),
    Stroke::new(1.5, palette.accent),
    StrokeKind::Inside,
  );
  if ui.input(|input| input.pointer.any_released()) {
    Over::Drop(tracks)
  } else {
    Over::Hover
  }
}

/// One step of the folder timer: `since` is when the drag came over the folder. Returns the new
/// `since` and whether the folder opens now (the timer then starts over).
pub fn dwell_step(since: Option<f64>, hovering: bool, now: f64) -> (Option<f64>, bool) {
  if !hovering {
    return (None, false);
  }
  match since {
    None => (Some(now), false),
    Some(start) if now - start >= DWELL => (None, true),
    Some(start) => (Some(start), false),
  }
}

/// The folder timer of the folder row or card `response`: true on the frame it opens. Asks for
/// the repaint that ends the wait.
pub fn dwell(ctx: &Context, response: &Response) -> bool {
  let id = response.id.with("dwell");
  let now = ctx.input(|input| input.time);
  let hovering = response.dnd_hover_payload::<Tracks>().is_some();
  let since: Option<f64> = ctx.data(|data| data.get_temp(id));
  let (next, open) = dwell_step(since, hovering, now);
  ctx.data_mut(|data| {
    if let Some(start) = next {
      data.insert_temp(id, start);
    } else {
      data.remove::<f64>(id);
    }
  });
  if let Some(start) = next {
    ctx.request_repaint_after(std::time::Duration::from_secs_f64(
      (DWELL - (now - start)).max(0.0) + 0.02,
    ));
  }
  open
}

/// The ghost under the pointer while tracks are dragged: the first cover and the text on a dark
/// pill. Not interactive, so it never takes the drop from what is under it.
pub fn ghost(ctx: &Context, covers: &Covers, palette: &Palette) {
  let Some(tracks) = payload(ctx) else { return };
  let Some(pointer) = ctx.input(|input| input.pointer.latest_pos()) else {
    return;
  };
  Area::new(Id::unique("dnd-ghost"))
    .order(Order::Tooltip)
    .fixed_pos(pointer + vec2(14.0, 14.0))
    .interactable(false)
    .show(ctx, |ui| {
      let font = style::medium(12.8);
      let label = tracks.ghost_text();
      let galley = ui.painter().layout_no_wrap(
        crate::egui_ui::glyphs::readable(&label).into_owned(),
        font,
        palette.text,
      );
      let size = vec2(6.0 + 28.0 + 8.0 + galley.size().x.min(220.0) + 12.0, 36.0);
      let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
      ui.painter().rect(
        rect,
        CornerRadius::same(18),
        palette.popup,
        Stroke::new(1.0, palette.hairline),
        StrokeKind::Inside,
      );
      let art = Rect::from_min_size(rect.min + vec2(4.0, 4.0), vec2(28.0, 28.0));
      paint_cover(
        ui,
        palette,
        covers,
        tracks.image_url.as_deref(),
        Size::Thumb,
        art,
        14.0,
      );
      let at = pos2(art.right() + 8.0, rect.center().y - galley.size().y / 2.0);
      ui.painter()
        .with_clip_rect(Rect::from_min_max(
          at,
          pos2(rect.right() - 10.0, rect.bottom()),
        ))
        .galley(at, galley, Color32::WHITE);
    });
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::action::Action;
  use eframe::egui::{pos2, Event, Modifiers, PointerButton, Pos2, RawInput};

  #[test]
  fn only_a_playlist_in_the_editable_list_takes_tracks() {
    let editable = vec!["spotify:playlist:mine".to_owned()];
    assert!(accepts(&editable, "spotify:playlist:mine"));
    assert!(!accepts(&editable, "spotify:playlist:theirs"));
    assert!(!accepts(&[], "spotify:playlist:mine"));
  }

  fn two_tracks() -> Tracks {
    let mut tracks = Tracks::one("spotify:track:a", "A", None);
    tracks.uris.push("spotify:track:b".into());
    tracks
  }

  #[test]
  fn a_drop_of_tracks_the_playlist_holds_is_skipped_with_an_add_anyway_notice() {
    let sent = checked(&two_tracks(), "spotify:playlist:p", "Mine", |_| Some(true));
    assert_eq!(sent.len(), 1);
    match &sent[0] {
      Command::Notice(notice) => {
        assert_eq!(notice.text, "Already in Mine");
        assert_eq!(
          notice.action.as_ref().map(|(label, _)| label.as_str()),
          Some("Add anyway")
        );
      }
      _ => panic!("expected a notice"),
    }
  }

  #[test]
  fn a_drop_with_unknown_membership_adds_everything_without_a_notice() {
    let sent = checked(&two_tracks(), "spotify:playlist:p", "Mine", |_| None);
    assert_eq!(sent, add_commands(&two_tracks(), "spotify:playlist:p"));
  }

  #[test]
  fn a_mixed_drop_adds_the_new_track_and_counts_the_ones_already_there() {
    let sent = checked(&two_tracks(), "spotify:playlist:p", "Mine", |uri| {
      Some(uri == "spotify:track:a")
    });
    let new = Tracks::one("spotify:track:b", "B", None);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0], add_commands(&new, "spotify:playlist:p")[0]);
    assert!(matches!(&sent[1], Command::Notice(n) if n.text == "1 already there"));
  }

  #[test]
  fn a_drop_sends_the_add_to_playlist_command_per_track() {
    let mut tracks = Tracks::one("spotify:track:a", "A", None);
    tracks.uris.push("spotify:track:b".into());
    let sent = add_commands(&tracks, "spotify:playlist:p");
    let expect = |track: &str| {
      Command::act(Action::AddTrackToPlaylist {
        playlist: "spotify:playlist:p".into(),
        track: track.into(),
      })
    };
    assert_eq!(
      sent,
      vec![expect("spotify:track:a"), expect("spotify:track:b")]
    );
  }

  #[test]
  fn rows_make_one_payload_of_their_spotify_tracks_in_order_with_the_first_cover() {
    let rows = [
      ("spotify:track:a", "First", Some("img-a")),
      ("local:file", "Local", None),
      ("spotify:track:b", "Second", Some("img-b")),
    ];
    let tracks = Tracks::of_rows(rows).unwrap();
    assert_eq!(tracks.uris, ["spotify:track:a", "spotify:track:b"]);
    assert_eq!(tracks.label, "First");
    assert_eq!(tracks.image_url.as_deref(), Some("img-a"));
    assert_eq!(tracks.ghost_text(), "2 tracks");
    assert_eq!(Tracks::of_rows([("local:file", "Local", None)]), None);
    // A bare song file is no drag payload: a Spotify playlist cannot take a `file://` uri, so
    // the callers hand over the entry (`model::playlist_uri_of`) and this refuses the file.
    assert_eq!(
      Tracks::of_rows([("file:///music/a.mp3", "Local", None)]),
      None
    );
    let entry = "spotify:local:Band:Album:Song:200";
    assert_eq!(
      Tracks::of_rows([(entry, "Song", None)]).unwrap().uris,
      [entry]
    );
  }

  #[test]
  fn dropping_a_local_entry_sends_the_add_with_that_entry_and_a_file_sends_nothing() {
    let entry = "spotify:local:Band:Album:Song:200";
    let tracks = Tracks {
      uris: vec![entry.into(), "file:///music/a.mp3".into()],
      ..Tracks::one(entry, "Song", None)
    };
    assert_eq!(
      add_commands(&tracks, "spotify:playlist:p"),
      vec![Command::act(Action::AddTrackToPlaylist {
        playlist: "spotify:playlist:p".into(),
        track: entry.into(),
      })]
    );
  }

  #[test]
  fn the_ghost_names_one_track_and_counts_a_list() {
    let mut tracks = Tracks::one("spotify:track:a", "Song", None);
    assert_eq!(tracks.ghost_text(), "Song");
    tracks.uris.push("spotify:track:b".into());
    tracks.uris.push("spotify:track:c".into());
    assert_eq!(tracks.ghost_text(), "3 tracks");
  }

  #[test]
  fn a_folder_opens_after_the_drag_rests_on_it_for_the_dwell_time() {
    let (since, open) = dwell_step(None, true, 10.0);
    assert_eq!((since, open), (Some(10.0), false));
    let (since, open) = dwell_step(since, true, 10.5);
    assert_eq!((since, open), (Some(10.0), false));
    let (since, open) = dwell_step(since, true, 10.8);
    assert_eq!((since, open), (None, true));
  }

  #[test]
  fn leaving_the_folder_starts_the_wait_over() {
    let (since, _) = dwell_step(None, true, 1.0);
    let (since, open) = dwell_step(since, false, 1.4);
    assert_eq!((since, open), (None, false));
    assert_eq!(dwell_step(since, true, 1.5), (Some(1.5), false));
  }

  /// One frame of a gesture: the time, the pointer's place and a button press (true) or release.
  type Step = (f64, Option<Pos2>, Option<bool>);

  /// Runs the frames of a pointer gesture over a source and a target; returns whether the source
  /// was clicked, what the target saw on each frame and whether a payload was ever carried.
  fn gesture(moves: &[Step], accepting: bool) -> (bool, Vec<Over>, bool) {
    let ctx = Context::default();
    let source = Rect::from_min_size(pos2(50.0, 80.0), vec2(100.0, 40.0));
    let target = Rect::from_min_size(pos2(50.0, 150.0), vec2(100.0, 40.0));
    let palette = Palette::NEUTRAL;
    let mut clicked = false;
    let mut seen = Vec::new();
    let mut carried = false;
    // A first frame lays the widgets out, so the gesture's first event finds them.
    let first: Step = (0.0, None, None);
    for (time, at, button) in std::iter::once(&first).chain(moves.iter()) {
      let mut events = Vec::new();
      if let Some(at) = at {
        events.push(Event::PointerMoved(*at));
      }
      if let (Some(down), Some(at)) = (button, at) {
        events.push(Event::PointerButton {
          pos: *at,
          button: PointerButton::Primary,
          pressed: *down,
          modifiers: Modifiers::NONE,
        });
      }
      let input = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(300.0, 300.0))),
        time: Some(*time),
        events,
        ..Default::default()
      };
      let mut output = ctx.run_ui(input, |ui| {
        let drag = ui.interact(source, Id::unique("src"), Sense::click_and_drag());
        drag_source(&drag, || Some(Tracks::one("spotify:track:a", "A", None)));
        clicked |= drag.clicked();
        let drop = ui.interact(target, Id::unique("dst"), Sense::hover());
        seen.push(over(ui, &drop, target, 8.0, &palette, accepting));
        carried |= payload(ui.ctx()).is_some();
      });
      output.textures_delta.clear();
    }
    (clicked, seen, carried)
  }

  #[test]
  fn a_press_and_release_without_moving_is_a_click_and_carries_nothing() {
    let at = Some(pos2(100.0, 100.0));
    let (clicked, seen, carried) = gesture(
      &[
        (0.1, at, None),
        (0.2, at, Some(true)),
        (0.3, at, Some(false)),
      ],
      true,
    );
    assert!(clicked && !carried);
    assert!(seen.iter().all(|over| *over == Over::Nothing));
  }

  #[test]
  fn dragging_off_the_source_onto_an_accepting_target_highlights_it_and_drops() {
    let start = Some(pos2(100.0, 100.0));
    let end = Some(pos2(100.0, 170.0));
    let moves = [
      (0.1, start, None),
      (0.2, start, Some(true)),
      (0.3, Some(pos2(100.0, 130.0)), None),
      (0.4, end, None),
      (0.5, end, None),
      (0.6, end, Some(false)),
    ];
    let (clicked, seen, carried) = gesture(&moves, true);
    assert!(carried && !clicked);
    assert!(seen.contains(&Over::Hover));
    assert!(matches!(seen.last(), Some(Over::Drop(t)) if t.uris == ["spotify:track:a"]));
    // A target that does not take tracks shows and drops nothing.
    let (_, seen, _) = gesture(&moves, false);
    assert!(seen.iter().all(|over| *over == Over::Nothing));
  }
}
