//! What the playing track's cover and title do: a left click opens its album, a right click
//! opens the track's own song menu (the one the table rows have), and "Playing from" names the
//! context it plays in. Shared by the left column, the bar and the small layout, so the three
//! agree. The lookups are plain functions of the snapshot, tested without a window.

use crate::core::plugin_api::TrackInfo;
use crate::egui_ui::link::Command;
use crate::egui_ui::menu::{self, Act, Place, Subject};
use crate::egui_ui::model::{
  can_join_playlist, is_local_uri, playlist_uri_of, Card, CardKind, NowPlaying, Snapshot,
};
use crate::egui_ui::pages::{LIKED_URI, LOCAL_URI};
use crate::egui_ui::style::Palette;
use crate::egui_ui::widgets::dnd;
use eframe::egui::{CursorIcon, Id, Rect, Response, Sense, Ui};

/// The playing item as a track the menu can work with. The engine's playback view carries no
/// album or artist ids, so the full track is looked up by URI among what the window already
/// holds (the queue, the history, the open pages); failing that, a track with only what the
/// playback view says (no album page, no artist pages, but still like, queue and share).
pub fn track(view: &Snapshot) -> Option<TrackInfo> {
  let item = view.playback.item.as_ref()?;
  let found = item.uri.as_deref().and_then(|uri| known(view, uri));
  let mut track = found.unwrap_or_else(|| of_item(item));
  // What the window's own lookup of this very track found beats a copy from a list.
  if item.album_id.is_some() {
    track.album_id = item.album_id.clone();
  }
  if !item.artist_refs.is_empty() {
    track.artist_refs = item.artist_refs.clone();
  }
  // The cover on screen is the one the big view shows.
  if item.image_url.is_some() {
    track.image_url = item.image_url.clone();
  }
  Some(track)
}

/// The last answer for a song file, with the parts of the snapshot it was found in (held, so
/// their addresses cannot be reused while the answer stands).
struct FileLookup {
  uri: String,
  parts: (
    std::sync::Arc<crate::egui_ui::model::QueueView>,
    std::sync::Arc<crate::egui_ui::model::HistoryView>,
    std::sync::Arc<crate::egui_ui::model::Collections>,
    std::sync::Arc<Vec<crate::egui_ui::model::Cached>>,
  ),
  found: Option<TrackInfo>,
}

thread_local! {
  static FILE_LOOKUP: std::cell::RefCell<Option<FileLookup>> = const { std::cell::RefCell::new(None) };
}

/// [`known`] for a file: it is the only uri the Local files list holds, and a list of a whole
/// library is walked once per change of the snapshot, not once per frame (the playing song is
/// looked up by every frame that draws it).
fn known_file(view: &Snapshot, uri: &str) -> Option<TrackInfo> {
  let same = |held: &FileLookup| {
    held.uri == uri
      && std::sync::Arc::ptr_eq(&held.parts.0, &view.queue)
      && std::sync::Arc::ptr_eq(&held.parts.1, &view.history)
      && std::sync::Arc::ptr_eq(&held.parts.2, &view.collections)
      && std::sync::Arc::ptr_eq(&held.parts.3, &view.cached)
  };
  if let Some(found) = FILE_LOOKUP.with(|cell| {
    cell
      .borrow()
      .as_ref()
      .filter(|held| same(held))
      .map(|held| held.found.clone())
  }) {
    return found;
  }
  let found = find_known(view, uri);
  FILE_LOOKUP.with(|cell| {
    *cell.borrow_mut() = Some(FileLookup {
      uri: uri.to_owned(),
      parts: (
        view.queue.clone(),
        view.history.clone(),
        view.collections.clone(),
        view.cached.clone(),
      ),
      found: found.clone(),
    });
  });
  found
}

pub(crate) fn known(view: &Snapshot, uri: &str) -> Option<TrackInfo> {
  if uri.starts_with("file:") {
    known_file(view, uri)
  } else {
    find_known(view, uri)
  }
}

fn find_known(view: &Snapshot, uri: &str) -> Option<TrackInfo> {
  let queue = &view.queue;
  let pages = view
    .collections
    .playlist
    .iter()
    .chain(&view.collections.album)
    .chain(&view.collections.artist)
    .chain(&view.collections.liked)
    // The Local files list holds file uris only: no other uri is looked for in it.
    .chain(
      view
        .collections
        .local
        .iter()
        .filter(|_| uri.starts_with("file:")),
    )
    .map(|page| page.as_ref())
    .chain(view.cached.iter().map(|cached| cached.view.as_ref()));
  let mut matches = queue
    .spotify
    .currently_playing
    .iter()
    .filter_map(|item| item.track.as_ref())
    .chain(&queue.native)
    .chain(
      queue
        .spotify
        .items
        .iter()
        .filter_map(|item| item.track.as_ref()),
    )
    .chain(&view.history.tracks)
    .chain(pages.flat_map(|page| page.tracks.iter()))
    .filter(|track| track.uri.as_deref() == Some(uri));
  // A copy that knows its album is worth more than one that does not.
  let first = matches.next()?;
  if first.album_id.is_some() {
    return Some(first.clone());
  }
  Some(
    matches
      .find(|track| track.album_id.is_some())
      .unwrap_or(first)
      .clone(),
  )
}

fn of_item(item: &NowPlaying) -> TrackInfo {
  TrackInfo {
    generated_name: None,
    uri: item.uri.clone(),
    name: item.title.clone(),
    artists: item.artists.clone(),
    album: item.album.clone(),
    duration_ms: u64::from(item.duration_ms),
    id: item
      .uri
      .as_deref()
      .and_then(|uri| uri.strip_prefix("spotify:track:"))
      .map(str::to_owned),
    album_id: item.album_id.clone(),
    artist_refs: item.artist_refs.clone(),
    is_playable: true,
    is_local: item.uri.as_deref().is_some_and(is_local_uri),
    track_number: 0,
    explicit: false,
    image_url: item.image_url.clone(),
    release_date: None,
  }
}

/// The cover the playing context tints the window with: the engine's (a playlist's or an
/// album's), and for an artist context the artist's own picture from the followed artists or the
/// artist page that is loaded.
pub fn context_cover(view: &Snapshot) -> Option<&str> {
  if let Some(url) = view.playback.context_image_url.as_deref() {
    return Some(url);
  }
  let uri = view.playback.context_uri.as_deref()?;
  let id = uri.strip_prefix("spotify:artist:")?;
  view
    .library
    .artists
    .iter()
    .find(|card| card.uri == uri)
    .and_then(|card| card.image_url.as_deref())
    .or_else(|| {
      view
        .collections
        .artist
        .as_ref()
        .filter(|page| page.key == id)
        .and_then(|page| page.image_url.as_deref())
    })
}

/// What dragging the cover or the title carries: the playing track, when a playlist may take it
/// (`model::playlist_uri_of`: a Spotify track as it is, a local song as its `spotify:local:`
/// entry; an episode cannot go into a playlist).
pub fn tracks(view: &Snapshot) -> Option<dnd::Tracks> {
  let item = view.playback.item.as_ref()?;
  let uri = playlist_uri_of(&track(view)?).filter(|uri| can_join_playlist(uri))?;
  Some(dnd::Tracks::one(
    &uri,
    &item.title,
    item.image_url.as_deref(),
  ))
}

/// What the song menu is for: the playing track.
pub fn subject(view: &Snapshot) -> Option<Subject> {
  let track = track(view)?;
  Some(Subject::of_track(&track, view.playback.liked))
}

/// The card of the playing track's album (an EP or a single is an album page too), when the
/// track's album is known.
pub fn album_card(view: &Snapshot) -> Option<Card> {
  let subject = subject(view)?;
  menu::run(&Act::Album, &subject, &Place::Playing).open
}

/// "Playing from NAME": the name, and the page it opens.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayingFrom {
  pub name: String,
  pub card: Card,
}

/// The context the playing track plays in (a playlist, an album, an artist, a show, Liked Songs),
/// named from the library, else from the name the engine published. `None` when there is no
/// context or no name for it.
pub fn playing_from(view: &Snapshot) -> Option<PlayingFrom> {
  let Some(uri) = view.playback.context_uri.as_deref() else {
    return local_files_context(view);
  };
  let library = &view.library;
  let label = view
    .playback
    .context_label
    .as_ref()
    .map(|(_, name)| name.as_str());
  let by_uri = |cards: &[Card]| cards.iter().find(|card| card.uri == uri).cloned();
  let liked = || named(CardKind::Playlist, LIKED_URI, Some("Liked Songs"));
  let card = match uri.split(':').nth(1)? {
    "playlist" => library
      .playlist_cards()
      .into_iter()
      .find(|card| card.uri == uri)
      .cloned()
      .or_else(|| named(CardKind::Playlist, uri, label)),
    "album" => by_uri(&library.albums).or_else(|| named(CardKind::Album, uri, label)),
    "artist" => by_uri(&library.artists).or_else(|| {
      let id = uri.rsplit(':').next()?;
      let name = track(view)?
        .artist_refs
        .into_iter()
        .find(|artist| artist.id.as_deref() == Some(id))?
        .name;
      named(CardKind::Artist, uri, Some(&name))
    }),
    "show" => by_uri(&library.podcasts).or_else(|| named(CardKind::Podcast, uri, label)),
    "collection" => liked(),
    "user" if uri.ends_with(":collection") => liked(),
    _ => None,
  }?;
  Some(PlayingFrom {
    name: card.name.clone(),
    card,
  })
}

/// A song file plays from the Local files list (the engine has no context for it): the line
/// names that list and opens its page.
fn local_files_context(view: &Snapshot) -> Option<PlayingFrom> {
  let playing = view.playback.item.as_ref()?.uri.as_deref()?;
  if !is_local_uri(playing) {
    return None;
  }
  let card = named(CardKind::Playlist, LOCAL_URI, Some("Local files"))?;
  Some(PlayingFrom {
    name: card.name.clone(),
    card,
  })
}

fn named(kind: CardKind, uri: &str, name: Option<&str>) -> Option<Card> {
  let name = name.map(str::trim).filter(|name| !name.is_empty())?;
  Some(Card {
    kind,
    uri: uri.to_owned(),
    name: name.to_owned(),
    sub: String::new(),
    image_url: None,
    pinned: false,
  })
}

/// Where a spot's results go.
pub struct Out<'a> {
  pub commands: &'a mut Vec<Command>,
  /// Pages to open, for the shell.
  pub opens: &'a mut Vec<Card>,
}

/// Where a click on a spot of the playing track goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
  /// Nowhere: the spot still drags the track and opens the song menu.
  None,
  /// The track's album page.
  Album,
  /// The page of the artist at this index of the playing item's artist names.
  Artist(usize),
}

/// The page a [`Link`] opens, when the playing track's ids are known.
pub fn link_card(view: &Snapshot, link: Link) -> Option<Card> {
  match link {
    Link::None => None,
    Link::Album => album_card(view),
    Link::Artist(at) => artist_card(view, at),
  }
}

/// The page of the `at`th artist named on the playing item: matched by name against the credits
/// the track carries (the credits may list them in another order or fewer).
pub fn artist_card(view: &Snapshot, at: usize) -> Option<Card> {
  let name = view.playback.item.as_ref()?.artists.get(at)?;
  let track = track(view)?;
  let artist = track
    .artist_refs
    .get(at)
    .filter(|artist| artist.name == *name)
    .or_else(|| track.artist_refs.iter().find(|artist| artist.name == *name))?;
  let id = artist.id.as_deref().filter(|id| !id.is_empty())?;
  Some(Card {
    kind: CardKind::Artist,
    uri: format!("spotify:artist:{id}"),
    name: name.clone(),
    sub: "Artist".to_owned(),
    image_url: None,
    pinned: false,
  })
}

/// A rectangle that stands for the playing track: a left click opens the page of `link` (when
/// its id is known), a right click opens the song menu, a drag carries the track. Nothing
/// happens while nothing plays. Returns the response and whether a click goes somewhere (the
/// caller underlines the text then).
pub fn spot(
  ui: &Ui,
  id: Id,
  rect: Rect,
  view: &Snapshot,
  palette: &Palette,
  link: Link,
  out: Out,
) -> Option<(Response, bool)> {
  view.playback.item.as_ref()?;
  let response = ui.interact(rect, id, Sense::click_and_drag());
  dnd::drag_source(&response, || tracks(view));
  let mut linked = false;
  if link != Link::None && (response.hovered() || response.clicked()) {
    let card = link_card(view, link);
    linked = card.is_some();
    if linked {
      ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if response.clicked() {
      out.opens.extend(card);
    }
  }
  song_menu(&response, view, palette, out);
  Some((response, linked))
}

/// The song menu of the playing track on `response`'s secondary click.
pub fn song_menu(response: &Response, view: &Snapshot, palette: &Palette, out: Out) {
  let env = menu::Env {
    palette,
    library: &view.library,
  };
  let chosen = menu::show(response, false, &env, || {
    (subject(view).unwrap_or_default(), Place::Playing)
  });
  if let Some(chosen) = chosen {
    out.commands.extend(chosen.commands);
    out.opens.extend(chosen.open);
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::plugin_api::ArtistRef;
  use crate::egui_ui::model::{HistoryView, LibraryView, Node, PlaybackView};
  use std::sync::Arc;

  fn info(uri: &str, album_id: Option<&str>) -> TrackInfo {
    let mut track = of_item(&NowPlaying {
      title: "Song".into(),
      uri: Some(uri.into()),
      album: "Record".into(),
      ..NowPlaying::default()
    });
    track.album_id = album_id.map(str::to_owned);
    track.artist_refs = vec![ArtistRef {
      id: Some("art1".into()),
      name: "Band".into(),
    }];
    track
  }

  fn playing(context: Option<&str>, label: Option<(&str, &str)>) -> Snapshot {
    Snapshot {
      playback: Arc::new(PlaybackView {
        item: Some(NowPlaying {
          title: "Song".into(),
          artists: vec!["Band".into()],
          album: "Record".into(),
          uri: Some("spotify:track:t1".into()),
          ..NowPlaying::default()
        }),
        context_uri: context.map(str::to_owned),
        context_label: label.map(|(a, b)| (a.to_owned(), b.to_owned())),
        ..PlaybackView::default()
      }),
      ..Snapshot::default()
    }
  }

  fn card(kind: CardKind, uri: &str, name: &str) -> Card {
    Card {
      kind,
      uri: uri.into(),
      name: name.into(),
      sub: String::new(),
      image_url: None,
      pinned: false,
    }
  }

  fn history(tracks: Vec<TrackInfo>) -> Arc<HistoryView> {
    Arc::new(HistoryView { tracks })
  }

  #[test]
  fn the_album_page_comes_from_the_track_the_history_knows() {
    let mut view = playing(None, None);
    assert_eq!(album_card(&view), None, "no ids, no album page");
    view.history = history(vec![info("spotify:track:t1", Some("alb9"))]);
    let album = album_card(&view).unwrap();
    assert_eq!(
      (album.kind, album.uri.as_str(), album.name.as_str()),
      (CardKind::Album, "spotify:album:alb9", "Record")
    );
  }

  #[test]
  fn a_copy_of_the_track_that_knows_its_album_beats_one_that_does_not() {
    let mut view = playing(None, None);
    view.history = history(vec![
      info("spotify:track:t1", None),
      info("spotify:track:t1", Some("alb9")),
    ]);
    assert_eq!(track(&view).unwrap().album_id.as_deref(), Some("alb9"));
  }

  #[test]
  fn dragging_the_playing_track_carries_its_uri_title_and_cover() {
    let mut view = playing(None, None);
    Arc::make_mut(&mut view.playback)
      .item
      .as_mut()
      .unwrap()
      .image_url = Some("https://example.org/c.jpg".into());
    let carried = tracks(&view).unwrap();
    assert_eq!(carried.uris, ["spotify:track:t1"]);
    assert_eq!(carried.ghost_text(), "Song");
    assert_eq!(
      carried.image_url.as_deref(),
      Some("https://example.org/c.jpg")
    );
    assert!(tracks(&Snapshot::default()).is_none());
  }

  #[test]
  fn an_artist_context_takes_the_artists_picture_for_the_colour() {
    let mut view = playing(Some("spotify:artist:art1"), None);
    assert_eq!(context_cover(&view), None);
    let mut artist = card(CardKind::Artist, "spotify:artist:art1", "Band");
    artist.image_url = Some("https://example.org/band.jpg".into());
    view.library = Arc::new(LibraryView {
      artists: vec![artist],
      ..LibraryView::default()
    });
    assert_eq!(context_cover(&view), Some("https://example.org/band.jpg"));
  }

  #[test]
  fn the_playing_view_with_ids_links_the_album_and_each_artist_without_any_list() {
    let mut view = playing(None, None);
    let item = Arc::make_mut(&mut view.playback).item.as_mut().unwrap();
    item.album_id = Some("alb7".into());
    item.artist_refs = vec![ArtistRef {
      id: Some("art9".into()),
      name: "Band".into(),
    }];
    assert_eq!(album_card(&view).unwrap().uri, "spotify:album:alb7");
    assert_eq!(artist_card(&view, 0).unwrap().uri, "spotify:artist:art9");
    assert_eq!(artist_card(&view, 1), None);
  }

  #[test]
  fn nothing_playing_has_no_track_and_no_menu_subject() {
    let view = Snapshot::default();
    assert!(track(&view).is_none() && subject(&view).is_none());
  }

  #[test]
  fn the_playing_menu_lists_the_row_entries_without_the_list_ones() {
    let view = playing(None, None);
    let list = menu::entries(&subject(&view).unwrap(), &Place::Playing);
    let labels: Vec<_> = list.iter().map(|entry| entry.label()).collect();
    assert_eq!(
      labels,
      [
        "Add to playlist",
        "Add to Liked Songs",
        "Add to queue",
        "Track info",
        "Share"
      ]
    );
  }

  #[test]
  fn the_menu_offers_show_cover_when_the_track_has_one() {
    let mut view = playing(None, None);
    Arc::make_mut(&mut view.playback)
      .item
      .as_mut()
      .unwrap()
      .image_url = Some("https://example.org/c.jpg".into());
    let list = menu::entries(&subject(&view).unwrap(), &Place::Playing);
    assert!(list.iter().any(|entry| entry.label() == "Show cover"));
  }

  #[test]
  fn playing_from_names_a_playlist_by_the_library_then_by_the_engines_label() {
    let uri = "spotify:playlist:p1";
    let mut view = playing(Some(uri), Some(("playlist", "From label")));
    assert_eq!(playing_from(&view).unwrap().name, "From label");
    view.library = Arc::new(LibraryView {
      playlists: vec![Node {
        card: card(CardKind::Playlist, uri, "From library"),
        children: Vec::new(),
      }],
      ..LibraryView::default()
    });
    assert_eq!(playing_from(&view).unwrap().name, "From library");
  }

  #[test]
  fn playing_from_covers_album_show_liked_and_artist() {
    let view = playing(Some("spotify:album:a1"), Some(("album", "Record")));
    assert_eq!(playing_from(&view).unwrap().card.kind, CardKind::Album);
    let view = playing(Some("spotify:user:someone:collection"), None);
    let liked = playing_from(&view).unwrap();
    assert_eq!(
      (liked.name.as_str(), liked.card.uri.as_str()),
      ("Liked Songs", LIKED_URI)
    );
    let mut view = playing(Some("spotify:show:s1"), None);
    assert_eq!(playing_from(&view), None, "a show nobody named");
    view.library = Arc::new(LibraryView {
      podcasts: vec![card(CardKind::Podcast, "spotify:show:s1", "Talk")],
      ..LibraryView::default()
    });
    assert_eq!(playing_from(&view).unwrap().name, "Talk");
    // An artist is named after the track's own credit with that id.
    let mut view = playing(Some("spotify:artist:art1"), None);
    assert_eq!(playing_from(&view), None);
    view.history = history(vec![info("spotify:track:t1", Some("a"))]);
    assert_eq!(playing_from(&view).unwrap().name, "Band");
  }

  #[test]
  fn no_context_or_an_unknown_kind_says_nothing() {
    assert_eq!(playing_from(&playing(None, None)), None);
    assert_eq!(
      playing_from(&playing(Some("spotify:station:x"), None)),
      None
    );
  }

  fn playing_file(uri: &str) -> Snapshot {
    let mut view = playing(None, None);
    Arc::make_mut(&mut view.playback).item.as_mut().unwrap().uri = Some(uri.into());
    view
  }

  #[test]
  fn a_playing_song_file_plays_from_the_local_files_list_and_drags_as_its_playlist_entry() {
    let view = playing_file("file:///music/a.mp3");
    let from = playing_from(&view).unwrap();
    assert_eq!(from.name, "Local files");
    assert_eq!(from.card.uri, LOCAL_URI);
    let dragged = tracks(&view).unwrap();
    assert_eq!(dragged.uris.len(), 1);
    assert!(
      dragged.uris[0].starts_with("spotify:local:"),
      "never the file: {:?}",
      dragged.uris
    );
    // A Spotify track with no context still has no "Playing from" line.
    assert_eq!(playing_from(&playing(None, None)), None);
    // A context the engine names wins over the guess.
    let mut named = playing_file("file:///music/a.mp3");
    Arc::make_mut(&mut named.playback).context_uri = Some("spotify:playlist:p".into());
    Arc::make_mut(&mut named.playback).context_label = Some(("playlist".into(), "Mine".into()));
    assert_eq!(playing_from(&named).unwrap().name, "Mine");
  }

  #[test]
  fn the_playing_song_file_is_found_in_the_local_list_and_its_menu_has_the_playlist_but_no_like() {
    use crate::egui_ui::model::Collections;
    let page = crate::egui_ui::demo::local_page();
    let song = page.tracks[7].clone();
    let mut view = playing_file(song.uri.as_deref().unwrap());
    view.collections = Arc::new(Collections {
      local: Some(Arc::new(page)),
      ..Collections::default()
    });
    let found = track(&view).unwrap();
    assert_eq!(found.name, song.name);
    assert!(found.is_local);
    let list = menu::entries(&subject(&view).unwrap(), &Place::Playing);
    let labels: Vec<_> = list.iter().map(menu::Entry::label).collect();
    assert_eq!(labels, vec!["Add to playlist", "Add to queue"]);
    let entry = subject(&view).unwrap().playlist_uri.unwrap();
    assert_eq!(
      entry,
      crate::core::local_entry::build_uri(
        &crate::core::local_entry::join_artists(&song.artists),
        &song.album,
        &song.name,
        song.duration_ms,
      )
    );
  }

  #[test]
  fn a_song_file_known_only_from_the_playback_view_is_still_marked_local() {
    let view = playing_file("file:///music/a.mp3");
    let found = track(&view).unwrap();
    assert!(found.is_local);
    assert_eq!(found.id, None);
  }
}
