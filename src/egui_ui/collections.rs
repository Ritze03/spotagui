//! The collection pages' views, built from the engine's `App` for `publish`: a playlist, an album,
//! an artist, a podcast and the liked songs. The engine holds one track table, one album, one
//! artist and one show at a time, so each builder says which page it holds: the view carries its
//! page's key, and a builder that finds nothing it can vouch for returns `None` and the caller
//! keeps the view it published before. A page's header and its rows always come from the same
//! build, so they cannot belong to different pages.

use super::cache::{has_picture, pick, Mosaics, PageKey};
use super::catalogue::{album_card, artist_card};
use super::local_match::Matcher;
use super::model::{CollectionView, Kind, LocalRow};
use crate::core::app::{ActivePeriod, AlbumTableContext, App, EpisodeTableContext};
use crate::core::plugin_api::{AlbumInfo, TrackInfo};
use std::collections::HashSet;

/// The playlist the engine's track table holds, once its rows landed (`playlist_track_table_id`
/// is the table's identity; the table view names it only after the first page arrived). Albums,
/// radio and the other sources' lists also use the table and have no playlist URI, so they give `None`.
pub fn playlist_view(app: &App) -> Option<CollectionView> {
  let table = app.track_table_view();
  let uri = table
    .uri
    .as_deref()
    .filter(|uri| uri.starts_with("spotify:playlist:"))?;
  let info = app
    .all_playlists()
    .iter()
    .find(|playlist| playlist.uri == uri);
  let me = app.user().as_ref().map(|user| user.id.as_str());
  let owner = info.map_or_else(String::new, |playlist| {
    if me.is_some() && playlist.owner_id.as_deref() == me {
      "you".to_owned()
    } else {
      playlist.owner.clone()
    }
  });
  let rows = table.tracks.len() as u32;
  Some(CollectionView {
    kind: Kind::Playlist,
    key: uri.to_owned(),
    title: info
      .map(|playlist| playlist.name.clone())
      .unwrap_or_default(),
    image_url: info.and_then(|playlist| playlist.image_url.clone()),
    owner,
    tracks: table.tracks.clone(),
    positions: table.positions.clone(),
    total: if table.has_more {
      info.map_or(0, |playlist| playlist.track_count).max(rows)
    } else {
      rows
    },
    has_more: table.has_more,
    editable: info.is_some_and(|playlist| app.playlist_is_editable(playlist)),
    liked: liked_among(app, &table.tracks),
    description: made_for_you_description(app, uri),
    ..CollectionView::default()
  })
}

/// Gives each local-file row of an open playlist its entry and the file it matches (or the reason
/// it has none). The entry comes from the engine's record of the playlist's rows
/// (`App::playlist_item_local_uri_for_row`), because `TrackInfo.uri` of such a row stays `None`.
/// A hash lookup per local row; nothing else is touched, so a playlist with no local row costs a
/// scan of its flags.
pub fn resolve_locals(view: &mut CollectionView, app: &App, matcher: &Matcher) {
  view.locals.clear();
  if matcher.is_off()
    || view.kind != Kind::Playlist
    || !view.tracks.iter().any(|track| track.is_local)
  {
    return;
  }
  let locals: Vec<Option<LocalRow>> = view
    .tracks
    .iter()
    .enumerate()
    .map(|(row, track)| {
      if track.uri.is_some() || !track.is_local {
        return None;
      }
      app
        .playlist_item_local_uri_for_row(row)
        .map(|uri| matcher.resolve(uri))
    })
    .collect();
  if locals.iter().any(Option::is_some) {
    view.locals = locals;
  }
}

/// The description of one of Spotify's own playlists from the Made For You shelves (the only
/// place the engine delivers a playlist's description), as plain text; empty for any other.
fn made_for_you_description(app: &App, uri: &str) -> String {
  app
    .discover_view()
    .shelves
    .iter()
    .flat_map(|shelves| shelves.iter())
    .flat_map(|shelf| shelf.playlists.iter())
    .find(|playlist| playlist.uri == uri)
    .and_then(|playlist| playlist.description.as_deref())
    .map(plain_text)
    .unwrap_or_default()
}

/// A description as Spotify writes it (`<a href=...>Artist</a>`, `&amp;`, `&#39;`) as plain text.
pub fn plain_text(html: &str) -> String {
  strip_markup(html, false)
    .split_whitespace()
    .collect::<Vec<_>>()
    .join(" ")
}

/// An artist's biography as Spotify writes it (markup, entities, `<br>` between paragraphs) as
/// plain text: one paragraph per blank-line-separated block, lines kept, links as their text.
pub fn about_text(html: &str) -> String {
  let mut out = String::new();
  let mut blanks = 0;
  for line in strip_markup(html, true).lines() {
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
      blanks += 1;
      continue;
    }
    if !out.is_empty() {
      out.push_str(if blanks > 0 { "\n\n" } else { "\n" });
    }
    blanks = 0;
    out.push_str(&line);
  }
  out
}

/// The text of `html` without its tags, entities decoded; with `breaks`, `<br>` and `<p>` /
/// `</p>` become line breaks. A `<` with no `>` before the next `<` is plain text.
fn strip_markup(html: &str, breaks: bool) -> String {
  let mut text = String::with_capacity(html.len());
  let mut rest = html;
  while let Some(at) = rest.find('<') {
    text.push_str(&rest[..at]);
    let after = &rest[at + 1..];
    match after.find('>') {
      Some(end) if !after[..end].contains('<') => {
        let name = after[..end]
          .trim_start_matches('/')
          .split(|c: char| c.is_whitespace() || c == '/')
          .next()
          .unwrap_or("");
        if breaks && (name.eq_ignore_ascii_case("br") || name.eq_ignore_ascii_case("p")) {
          text.push('\n');
        }
        rest = &after[end + 1..];
      }
      _ => {
        text.push('<');
        rest = after;
      }
    }
  }
  text.push_str(rest);
  let mut out = String::with_capacity(text.len());
  let mut rest = text.as_str();
  while let Some(at) = rest.find('&') {
    out.push_str(&rest[..at]);
    rest = &rest[at..];
    let decoded = rest.find(';').filter(|end| *end <= 8).and_then(|end| {
      let entity = &rest[1..end];
      let c = match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(' '),
        _ => entity
          .strip_prefix('#')
          .and_then(|n| match n.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok(),
            None => n.parse().ok(),
          })
          .and_then(char::from_u32),
      };
      c.map(|c| (c, end + 1))
    });
    match decoded {
      Some((c, used)) => {
        out.push(c);
        rest = &rest[used..];
      }
      None => {
        out.push('&');
        rest = &rest[1..];
      }
    }
  }
  out.push_str(rest);
  out
}

/// The active periods as one line: "Active 1994 to 2009", "Active since 1994", "Active in the
/// 1990s", several joined by commas; empty when there is none worth showing.
pub fn active_line(periods: &[ActivePeriod]) -> String {
  let sane = |year: u16| (1000..=2200).contains(&year);
  let parts: Vec<String> = periods
    .iter()
    .filter_map(|period| match *period {
      ActivePeriod::Span { start, end: None } if sane(start) => Some(format!("since {start}")),
      ActivePeriod::Span {
        start,
        end: Some(end),
      } if sane(start) && start == end => Some(format!("in {start}")),
      ActivePeriod::Span {
        start,
        end: Some(end),
      } if sane(start) && sane(end) && start < end => Some(format!("{start} to {end}")),
      ActivePeriod::Decade(decade) if sane(decade) => Some(format!("in the {}s", decade / 10 * 10)),
      _ => None,
    })
    .collect();
  if parts.is_empty() {
    String::new()
  } else {
    format!("Active {}", parts.join(", "))
  }
}

/// Gives a playlist page without a picture of its own the mosaic of its first four tracks'
/// covers (remembered for the Library and the other views); true when that changed the
/// remembered covers. The rows that landed so far are enough once four distinct covers are
/// in; fewer wait for the whole list.
pub fn dress_playlist(view: &mut CollectionView, mosaics: &mut Mosaics) -> bool {
  let own = has_picture(view.image_url.as_deref());
  let moved = if own {
    mosaics.forget(&view.key)
  } else {
    let covers = pick(
      view
        .tracks
        .iter()
        .filter_map(|track| track.image_url.as_deref()),
      !view.has_more,
    );
    covers.is_some_and(|covers| mosaics.set(view.key.clone(), covers))
  };
  view.image_url = mosaics.dress(&view.key, view.image_url.as_deref());
  moved
}

/// The album page the engine holds (its tracks come with the album).
pub fn album_view(app: &App) -> Option<CollectionView> {
  let album: AlbumInfo = match app.album_table_context {
    AlbumTableContext::Full => app.selected_album_full.as_ref()?.album.clone(),
    AlbumTableContext::Simplified => {
      let selected = app.selected_album_simplified.as_ref()?;
      AlbumInfo {
        tracks: selected.tracks.items.clone(),
        total_tracks: Some(selected.tracks.total),
        ..selected.album.clone()
      }
    }
  };
  let id = album.id.clone()?;
  let year = album
    .release_date
    .as_deref()
    .and_then(|date| date.get(..4))
    .filter(|year| year.chars().all(|c| c.is_ascii_digit()))
    .unwrap_or_default()
    .to_owned();
  Some(CollectionView {
    kind: Kind::Album,
    saved: app.saved_album_ids_set().contains(&id),
    key: id,
    title: album.name.clone(),
    image_url: album.image_url.clone(),
    owner: album
      .artists
      .iter()
      .map(|artist| artist.name.as_str())
      .collect::<Vec<_>>()
      .join(", "),
    year,
    total: album.total_tracks.unwrap_or(album.tracks.len() as u32),
    liked: liked_among(app, &album.tracks),
    tracks: album.tracks,
    ..CollectionView::default()
  })
}

/// The artist page the engine holds: top tracks, albums and related artists.
pub fn artist_view(app: &App) -> Option<CollectionView> {
  let artist = app.artist.as_ref()?;
  if artist.artist_id.is_empty() {
    return None;
  }
  Some(CollectionView {
    kind: Kind::Artist,
    key: artist.artist_id.clone(),
    title: artist.artist_name.clone(),
    image_url: artist.image_url.clone(),
    saved: app.followed_artist_ids_set().contains(&artist.artist_id),
    total: artist.top_tracks.len() as u32,
    liked: liked_among(app, &artist.top_tracks),
    tracks: artist.top_tracks.clone(),
    albums: artist.albums.items.iter().filter_map(album_card).collect(),
    // Parallel to `albums`: the same albums survive `album_card`, so the two stay aligned.
    album_kinds: artist
      .albums
      .items
      .iter()
      .filter(|album| album_card(album).is_some())
      .map(|album| album.album_type.clone().unwrap_or_default())
      .collect(),
    related: artist
      .related_artists
      .iter()
      .filter_map(artist_card)
      .collect(),
    about: about_text(&artist.biography),
    active: active_line(&artist.active_periods),
    ..CollectionView::default()
  })
}

/// The show page the engine holds, once its first episodes landed (the engine clears the
/// episodes of the show before when it opens another, so episodes here are this show's).
pub fn show_view(app: &App) -> Option<CollectionView> {
  let show = match app.episode_table_context {
    EpisodeTableContext::Full => &app.selected_show_full.as_ref()?.show,
    EpisodeTableContext::Simplified => &app.selected_show_simplified.as_ref()?.show,
  };
  let id = show.id.clone()?;
  let mut pages: Vec<_> = app.library().show_episodes.pages.iter().collect();
  if pages.is_empty() {
    return None;
  }
  pages.sort_by_key(|page| page.offset);
  let episodes: Vec<_> = pages
    .iter()
    .flat_map(|page| page.items.iter().cloned())
    .collect();
  Some(CollectionView {
    kind: Kind::Podcast,
    saved: app.saved_show_ids_set().contains(&id),
    key: id,
    title: show.name.clone(),
    image_url: show.image_url.clone(),
    owner: show.publisher.clone(),
    total: pages.last().map_or(0, |page| page.total),
    has_more: pages.last().is_some_and(|page| page.has_next()),
    episodes,
    ..CollectionView::default()
  })
}

/// The liked songs the engine has loaded (from the first page up to the first gap).
pub fn liked_view(app: &App) -> Option<CollectionView> {
  let pages = &app.library().saved_tracks.pages;
  let total = pages.first()?.total;
  let (mut tracks, _, has_more) = app.saved_tracks_prefix();
  // Every saved page marks its songs as liked, so a song without the mark was taken out since:
  // the pages are only read again when the page is opened.
  let held = tracks.len();
  let liked = app.liked_song_ids_set();
  tracks.retain(|track| track.id.as_ref().is_none_or(|id| liked.contains(id)));
  let total = total.saturating_sub((held - tracks.len()) as u32);
  Some(CollectionView {
    kind: Kind::Liked,
    key: "liked".to_owned(),
    total,
    has_more,
    liked: liked_among(app, &tracks),
    tracks,
    ..CollectionView::default()
  })
}

/// The page snapshot a collection is saved under; none for the Local files list, which is read
/// again from the folder at every start instead (`runtime/local_library.rs`).
pub fn page_key(kind: Kind, key: &str) -> Option<PageKey> {
  Some(match kind {
    Kind::Playlist => PageKey::Playlist(key.to_owned()),
    Kind::Album => PageKey::Album(key.to_owned()),
    Kind::Artist => PageKey::Artist(key.to_owned()),
    Kind::Podcast => PageKey::Podcast(key.to_owned()),
    Kind::Liked => PageKey::Liked,
    Kind::Local => return None,
  })
}

/// The ids among `tracks` that the engine counts as liked.
fn liked_among(app: &App, tracks: &[TrackInfo]) -> Vec<String> {
  let marks: HashSet<&str> = app.liked_marks_view().iter().map(String::as_str).collect();
  tracks
    .iter()
    .filter_map(|track| track.id.as_deref())
    .filter(|id| marks.contains(id))
    .map(str::to_owned)
    .collect()
}

/// The ids of the tracks the engine shows that are liked.
pub fn liked_ids(app: &App) -> HashSet<String> {
  app.liked_marks_view().iter().cloned().collect()
}

#[cfg(test)]
mod tests {
  #[test]
  fn a_description_loses_its_links_and_decodes_its_entities() {
    assert_eq!(
      plain_text("Made for <a href=\"spotify:artist:1\">Ines &amp; Co</a>, with &quot;love&quot; &#39;n&#x27; more  \n space &unknown; &"),
      "Made for Ines & Co, with \"love\" 'n' more space &unknown; &"
    );
    assert_eq!(plain_text(""), "");
  }

  use super::*;
  use crate::core::app::TrackTableContext;
  use crate::core::test_helpers::{playlist_info, user_info};
  use crate::egui_ui::demo;
  use rspotify::model::PlaylistId;

  fn app_holding_playlist(id: &'static str, tracks: usize) -> App {
    let mut app = App::default();
    *app.user_mut() = Some(user_info("me"));
    *app.all_playlists_mut() = vec![
      playlist_info("a", "Mine", "me", false),
      playlist_info("b", "Theirs", "someone", false),
    ];
    let rows = (0..tracks)
      .map(|n| demo::track(&format!("Song {n}"), "Artist", n as u32))
      .collect();
    app.set_track_table(rows, TrackTableContext::MyPlaylists);
    app.playlist_track_table_id = Some(PlaylistId::from_id(id).unwrap());
    app.note_display_changes();
    app
  }

  #[test]
  fn the_view_of_the_playlist_in_the_table_carries_its_header_rows_and_may_edit_flag() {
    let app = app_holding_playlist("a", 3);
    let view = playlist_view(&app).unwrap();
    assert_eq!(view.key, "spotify:playlist:a");
    assert_eq!(view.title, "Mine");
    assert_eq!(view.owner, "you");
    assert_eq!(view.tracks.len(), 3);
    assert!(view.editable);
    let theirs = playlist_view(&app_holding_playlist("b", 2)).unwrap();
    assert_eq!(theirs.owner, "someone");
    assert!(!theirs.editable);
  }

  #[test]
  fn a_table_that_is_not_a_playlist_gives_no_playlist_view_so_the_published_one_stays() {
    // Rows from an album search or a radio sit in the same table but name no playlist.
    let mut app = App::default();
    app.set_track_table(
      vec![demo::track("From an album", "Artist", 1)],
      TrackTableContext::AlbumSearch,
    );
    app.note_display_changes();
    assert_eq!(playlist_view(&app), None);
  }

  #[test]
  fn the_window_shows_a_view_only_on_the_page_it_belongs_to() {
    use crate::egui_ui::model::{Collections, Snapshot};
    use crate::egui_ui::nav::{Page, Target};
    use crate::egui_ui::pages::content_of;
    use std::sync::Arc;
    let page = |id: &str| {
      Page::Playlist(Target {
        id: id.into(),
        ..Target::default()
      })
    };
    // The engine's table moved on to playlist b; page a keeps its own cached snapshot (stale).
    let mut view = Snapshot::default();
    let live_b = playlist_view(&app_holding_playlist("b", 2)).unwrap();
    let cached_a = playlist_view(&app_holding_playlist("a", 4)).unwrap();
    view.collections = Arc::new(Collections {
      playlist: Some(Arc::new(live_b)),
      ..Collections::default()
    });
    view.cached = Arc::new(crate::egui_ui::model::Cached::push(&[], cached_a, true));
    let shown_a = content_of(&page("spotify:playlist:a"), &view);
    assert!(
      matches!(&shown_a, crate::egui_ui::pages::Content::Cached(v) if v.tracks.len() == 4),
      "page a must not show playlist b's rows"
    );
    let shown_b = content_of(&page("spotify:playlist:b"), &view);
    assert!(matches!(&shown_b, crate::egui_ui::pages::Content::Live(v) if v.tracks.len() == 2));
    // A page nobody has content for waits.
    let nothing = content_of(&page("spotify:playlist:c"), &view);
    assert!(matches!(nothing, crate::egui_ui::pages::Content::Empty));
  }

  #[test]
  fn an_album_the_engine_holds_becomes_a_view_keyed_by_its_id_with_artists_and_year() {
    let mut app = App::default();
    app.selected_album_full = Some(crate::core::app::SelectedFullAlbum {
      album: AlbumInfo {
        id: Some("alb".into()),
        name: "Night Drive".into(),
        artists: vec![crate::core::plugin_api::ArtistRef {
          id: None,
          name: "Oku".into(),
        }],
        release_date: Some("2021-05-03".into()),
        tracks: vec![demo::track("One", "Oku", 1)],
        ..AlbumInfo::default()
      },
      selected_index: 0,
    });
    app.album_table_context = AlbumTableContext::Full;
    let view = album_view(&app).unwrap();
    assert_eq!((view.key.as_str(), view.owner.as_str()), ("alb", "Oku"));
    assert_eq!(view.year, "2021");
    assert_eq!(view.tracks.len(), 1);
    assert_eq!(view.context_uri().as_deref(), Some("spotify:album:alb"));
  }

  #[test]
  fn a_biography_becomes_plain_paragraphs() {
    assert_eq!(
      about_text("Hi <a href=\"spotify:artist:1\">Ines &amp; Co</a>.<br><br>Second &#39;one&#x27;<BR/>next  line\n\n\n\n<p>Third&nbsp;para</p>"),
      "Hi Ines & Co.\n\nSecond 'one'\nnext line\n\nThird para"
    );
    assert_eq!(about_text(""), "");
    assert_eq!(about_text(" <br> <p></p> "), "");
  }

  #[test]
  fn malformed_markup_in_a_biography_survives() {
    assert_eq!(about_text("a < b and <b>bold"), "a < b and bold");
    assert_eq!(
      about_text("tom &amp jerry &#xZZ; &unknown; &"),
      "tom &amp jerry &#xZZ; &unknown; &"
    );
    assert_eq!(about_text("<a href=\"x"), "<a href=\"x");
  }

  #[test]
  fn active_periods_make_one_short_line() {
    use ActivePeriod::{Decade, Span};
    assert_eq!(
      active_line(&[Span {
        start: 1994,
        end: Some(2009)
      }]),
      "Active 1994 to 2009"
    );
    assert_eq!(
      active_line(&[Span {
        start: 1994,
        end: None
      }]),
      "Active since 1994"
    );
    assert_eq!(active_line(&[Decade(1990)]), "Active in the 1990s");
    assert_eq!(
      active_line(&[
        Span {
          start: 1994,
          end: Some(2001)
        },
        Span {
          start: 2010,
          end: None
        }
      ]),
      "Active 1994 to 2001, since 2010"
    );
    assert_eq!(active_line(&[]), "");
    assert_eq!(
      active_line(&[
        Span {
          start: 0,
          end: None
        },
        Span {
          start: 2009,
          end: Some(1999)
        }
      ]),
      ""
    );
  }

  #[test]
  fn the_artist_view_carries_the_biography_and_years() {
    let mut app = App::default();
    app.artist = Some(crate::core::app::Artist {
      artist_id: "ar".into(),
      artist_name: "Oku".into(),
      image_url: None,
      albums: Default::default(),
      related_artists: Vec::new(),
      top_tracks: Vec::new(),
      biography: "Hello<br>there".into(),
      active_periods: vec![ActivePeriod::Decade(1990)],
      selected_album_index: 0,
      selected_related_artist_index: 0,
      selected_top_track_index: 0,
      artist_hovered_block: crate::core::app::ArtistBlock::Empty,
      artist_selected_block: crate::core::app::ArtistBlock::Empty,
    });
    let view = artist_view(&app).unwrap();
    assert_eq!(
      (view.about.as_str(), view.active.as_str()),
      ("Hello\nthere", "Active in the 1990s")
    );
  }

  #[test]
  fn an_artist_the_engine_holds_publishes_its_albums_with_their_types_aligned() {
    use crate::core::app::{Artist, ArtistBlock};
    use crate::core::pagination::Paged;
    let album = |id: Option<&str>, kind: &str| AlbumInfo {
      id: id.map(str::to_owned),
      name: "A".into(),
      album_type: Some(kind.into()),
      ..AlbumInfo::default()
    };
    let mut app = App::default();
    app.artist = Some(Artist {
      artist_id: "ar".into(),
      artist_name: "Oku".into(),
      albums: Paged {
        items: vec![
          album(Some("x"), "single"),
          album(None, "album"),
          album(Some("y"), "compilation"),
        ],
        ..Paged::default()
      },
      image_url: None,
      related_artists: Vec::new(),
      top_tracks: Vec::new(),
      biography: String::new(),
      active_periods: Vec::new(),
      selected_album_index: 0,
      selected_related_artist_index: 0,
      selected_top_track_index: 0,
      artist_hovered_block: ArtistBlock::Empty,
      artist_selected_block: ArtistBlock::Empty,
    });
    let view = artist_view(&app).unwrap();
    // The album with no id has no card, and no kind either.
    assert_eq!(view.albums.len(), 2);
    assert_eq!(view.album_kinds, ["single", "compilation"]);
  }

  #[test]
  fn nothing_loaded_gives_no_view_for_any_kind() {
    let app = App::default();
    assert!(album_view(&app).is_none() && artist_view(&app).is_none());
    assert!(show_view(&app).is_none() && liked_view(&app).is_none());
  }

  fn view_with_covers(covers: &[&str], image: Option<&str>, has_more: bool) -> CollectionView {
    CollectionView {
      kind: Kind::Playlist,
      key: "spotify:playlist:p".into(),
      image_url: image.map(str::to_owned),
      tracks: covers
        .iter()
        .map(|cover| TrackInfo {
          image_url: (!cover.is_empty()).then(|| (*cover).to_owned()),
          ..demo::track("t", "Artist", 1)
        })
        .collect(),
      has_more,
      ..CollectionView::default()
    }
  }

  #[test]
  fn a_playlist_without_a_picture_shows_the_mosaic_of_its_first_four_covers() {
    let mut mosaics = Mosaics::default();
    let mut view = view_with_covers(&["a", "", "b", "a", "c", "d", "e"], None, true);
    assert!(dress_playlist(&mut view, &mut mosaics));
    assert_eq!(
      view.image_url,
      Some(crate::egui_ui::cache::mosaic_key(
        &["a", "b", "c", "d"].map(str::to_owned)
      ))
    );
    // The same rows again (a fresh build from the engine) change nothing.
    let mut again = view_with_covers(&["a", "", "b", "a", "c", "d", "e"], None, true);
    assert!(!dress_playlist(&mut again, &mut mosaics));
    assert_eq!(again.image_url, view.image_url);
  }

  #[test]
  fn a_playlist_with_few_covers_waits_for_its_rows_then_shows_the_first_alone() {
    let mut mosaics = Mosaics::default();
    let mut paging = view_with_covers(&["a", "b"], None, true);
    assert!(!dress_playlist(&mut paging, &mut mosaics));
    assert_eq!(paging.image_url, None);
    let mut done = view_with_covers(&["a", "b"], None, false);
    assert!(dress_playlist(&mut done, &mut mosaics));
    assert_eq!(
      done.image_url,
      Some(crate::egui_ui::cache::mosaic_key(
        &["a"; 4].map(str::to_owned)
      ))
    );
    let mut none = view_with_covers(&["", ""], None, false);
    assert!(!dress_playlist(&mut none, &mut Mosaics::default()));
    assert_eq!(none.image_url, None);
  }

  #[test]
  fn a_playlist_with_its_own_picture_never_gets_a_mosaic() {
    let mut mosaics = Mosaics::default();
    let mut view = view_with_covers(
      &["a", "b", "c", "d"],
      Some("https://i.scdn.co/image/own"),
      false,
    );
    assert!(!dress_playlist(&mut view, &mut mosaics));
    assert_eq!(
      view.image_url.as_deref(),
      Some("https://i.scdn.co/image/own")
    );
    assert_eq!(mosaics.cover_of("spotify:playlist:p"), None);
  }
}
