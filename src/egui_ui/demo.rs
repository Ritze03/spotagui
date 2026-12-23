//! Invented demo data for the offline development window (`spotagui --offline DIR`): a playing
//! track, a 30 item queue, 50 history rows and four devices. `spotagui --write-demo-pages DIR`
//! writes the first three as page files; the devices are not cached, so the offline window
//! seeds them itself. The titles are invented; the one cover is a real album cover that already
//! sits in the app's own cover cache.

use super::cache::{PageKey, Pages};
use super::model::{
  Card, CardKind, CollectionView, HistoryView, HomeView, Kind, LibraryView, LyricLine, LyricsState,
  LyricsView, Node, NowPlaying, PlaybackView, QueueView, Repeat, SavedPlayback, SearchView, Shelf,
};
use crate::core::app::ActivePeriod;
use crate::core::plugin_api::{
  AlbumInfo, ArtistInfo, ArtistRef, DeviceInfo, EpisodeInfo, PlaylistInfo, QueueItemSnapshot,
  QueueSnapshot, ShowInfo, TrackInfo,
};
use anyhow::{Context, Result};
use std::path::Path;
use std::time::Duration;

/// The cover the app's own cache holds from an earlier session.
pub const COVER: &str = "https://i.scdn.co/image/ab67616d0000b27329011f20153c0346debdf4d0";

const TITLES: [&str; 20] = [
  "Neon Harbor",
  "Paper Moons",
  "Slow Static",
  "Glass Orchard",
  "Midnight Cartography",
  "The Long Way Round",
  "Velvet Signals",
  "Hollow Summer",
  "Salt and Static",
  "Quiet Machines",
  "Lanterns",
  "Afterimage",
  "Wild Geometry",
  "Blue Hour Radio",
  "Small Hours",
  "Paper Planes Over Water",
  "Ferrous",
  "Sundial",
  "Night Shift Choir",
  "A Very Long Title That Will Not Fit The Column At All",
];

const ARTISTS: [&str; 8] = [
  "The Marlowe Set",
  "Ines Calder",
  "Hush Parade",
  "Oku",
  "Daniel Verhoeven",
  "Low Tide Club",
  "Aurelia Voss, Kenji Mori",
  "Static Bloom",
];

/// A track with invented text, the demo cover on every third one.
/// The demo's id for an artist: the one the artist page is keyed by for "The Marlowe Set".
fn artist_id(name: &str) -> String {
  if name == "The Marlowe Set" {
    return "ar0".to_owned();
  }
  format!("ar{}", 1 + name.bytes().map(u32::from).sum::<u32>() % 97)
}

pub fn track(name: &str, artist: &str, n: u32) -> TrackInfo {
  TrackInfo {
    generated_name: None,
    uri: Some(format!("spotify:track:demo{n:018}")),
    name: name.to_owned(),
    artists: vec![artist.to_owned()],
    album: "Demo".to_owned(),
    duration_ms: 150_000 + u64::from(n % 11) * 9_000,
    id: Some(format!("demo{n:018}")),
    album_id: None,
    // The artists as the engine lists them, one reference each, so a row's menu can go to them.
    artist_refs: artist
      .split(", ")
      .map(|name| ArtistRef {
        id: Some(artist_id(name)),
        name: name.to_owned(),
      })
      .collect(),
    is_playable: true,
    is_local: false,
    track_number: 1,
    explicit: false,
    image_url: n.is_multiple_of(3).then(|| COVER.to_owned()),
    release_date: None,
  }
}

fn nth(index: u32) -> TrackInfo {
  let i = index as usize;
  let mut track = track(
    TITLES[i % TITLES.len()],
    ARTISTS[(i * 3) % ARTISTS.len()],
    index + 1,
  );
  track.album_id = Some(format!("al{}", 1 + index % 3));
  track
}

pub fn devices() -> Vec<DeviceInfo> {
  let device = |id: &str, name: &str, kind: &str, active: bool| DeviceInfo {
    id: Some(id.to_owned()),
    name: name.to_owned(),
    kind: kind.to_owned(),
    is_active: active,
    volume_percent: Some(40),
  };
  vec![
    device("d1", "This computer", "computer", true),
    device("d2", "Living room", "speaker", false),
    device("d3", "Pixel 8", "smartphone", false),
    device("d4", "Kitchen TV", "tv", false),
  ]
}

pub fn playback() -> SavedPlayback<PlaybackView> {
  SavedPlayback {
    view: PlaybackView {
      item: Some(NowPlaying {
        title: "Knife Under My Pillow".into(),
        artists: vec!["Maggie Lindemann".into()],
        album: "PARANOIA".into(),
        image_url: Some(COVER.into()),
        duration_ms: 122_998,
        uri: Some("spotify:track:3sFW3Wru7nPZkhf4BDTXUf".into()),
        is_playing: true,
        is_live: false,
        album_id: None,
        artist_refs: Vec::new(),
      }),
      volume_percent: 62,
      device: Some("This computer".into()),
      liked: true,
      engine: None,
      quality: None,
      context_image_url: None,
      context_label: None,
      context_uri: Some("spotify:playlist:pl0".into()),
      shuffle: false,
      repeat: Repeat::Off,
    },
    position_ms: 41_000,
  }
}

/// Invented lyrics for the demo track: a few long lines that wrap, short ones and a gap.
const LYRICS: [(u64, &str); 21] = [
  (6_000, "Pins and paper lanterns in the hall"),
  (10_500, "Nobody learned the names of the ones who stayed"),
  (15_000, "We kept the porch light burning for the weather"),
  (20_000, "Salt on the windowsill"),
  (24_500, "And a map with all the roads rubbed out by hand"),
  (30_000, "I could hear the radio from three rooms away, still playing the song we both pretended not to know"),
  (37_000, "Hold the line"),
  (41_000, "Every window in the street goes quiet when the last train leaves the yard and the river keeps on talking"),
  (49_500, "Count the lanterns, count them twice"),
  (54_000, "Nothing here was ever meant to last"),
  (60_000, "Tell me where the morning goes when it is done with us"),
  (67_000, "Carry the weight of a borrowed coat"),
  (72_500, "Past the harbour lights and the sleeping boats"),
  (78_000, "♪"),
  (84_000, "Somebody left a candle in the glass, and it is burning down to a small, steady, stubborn flame"),
  (92_000, "We were louder than the water once"),
  (97_500, "Now the house is learning how to breathe"),
  (103_000, "Pins and paper lanterns in the hall"),
  (108_500, "Nobody learned the names of the ones who stayed"),
  (113_000, "Turn the porch light off"),
  (117_000, "Let the weather come"),
];

/// The demo track's lyrics, timed or plain, tied to the demo track.
pub fn lyrics(synced: bool) -> LyricsView {
  let track = playback()
    .view
    .item
    .map(|item| (item.title, item.artists.join(", ")));
  LyricsView {
    track,
    state: LyricsState::Found,
    synced,
    // Plain lyrics get the stamps the engine makes up: evenly spread over the track.
    lines: LYRICS
      .iter()
      .enumerate()
      .map(|(n, (at_ms, text))| LyricLine {
        at_ms: if synced { *at_ms } else { n as u64 * 5_500 },
        text: (*text).to_owned(),
      })
      .collect(),
    words: Vec::new(),
  }
}

/// The demo lyrics with invented word timing: each line's words share 80% of the time to the
/// next line (at most four seconds).
pub fn with_words(mut view: LyricsView) -> LyricsView {
  view.words = view
    .lines
    .iter()
    .enumerate()
    .map(|(n, line)| {
      let next = view
        .lines
        .get(n + 1)
        .map_or(line.at_ms + 4_000, |l| l.at_ms);
      let span = ((next - line.at_ms).min(4_000) as f64 * 0.8) as u64;
      let words: Vec<&str> = line.text.split(' ').collect();
      let step = span / words.len().max(1) as u64;
      words
        .iter()
        .enumerate()
        .map(|(i, word)| crate::egui_ui::model::LyricWord {
          start_ms: line.at_ms + i as u64 * step,
          end_ms: (i + 1 < words.len()).then(|| line.at_ms + (i as u64 + 1) * step - 60),
          text: if i + 1 < words.len() {
            format!("{word} ")
          } else {
            (*word).to_owned()
          },
        })
        .collect()
    })
    .collect();
  view
}

/// Five items in the native queue and 25 in the Spotify queue.
pub fn queue() -> QueueView {
  let item = |track: TrackInfo| QueueItemSnapshot {
    kind: "track".into(),
    track: Some(track),
    episode: None,
  };
  QueueView {
    native: (0..5).map(nth).collect(),
    spotify: QueueSnapshot {
      currently_playing: None,
      items: (5..30).map(|i| item(nth(i))).collect(),
    },
    // Two of the Spotify entries were queued by hand, the rest is the playing playlist.
    manual: 2,
    loaded: true,
    editable: true,
    origin: Vec::new(),
    coming: Vec::new(),
    coming_shuffled: false,
    switch: None,
    locals: Vec::new(),
    party: None,
    shared: false,
  }
}

pub fn history() -> HistoryView {
  // The playing track was played last, so the window can look its album up (the engine's
  // playback view carries no album id).
  let mut tracks = vec![playlist_page().tracks.swap_remove(0)];
  tracks.extend((30..80).map(nth));
  HistoryView { tracks }
}

/// How many differently coloured demo covers there are (`cover_url(0..COVERS)`).
pub const COVERS: usize = 12;

/// The URL of demo cover `n`; the visual check writes a coloured picture under its cache name.
pub fn cover_url(n: usize) -> String {
  format!("https://i.scdn.co/image/demo{:02}", n % COVERS)
}

/// What the offline echo answers a search with: a few hits of every kind, named after the query
/// (invented, like the rest of the demo), under the query itself.
pub fn search(query: &str) -> SearchView {
  let query = query.trim();
  let mut head = query.chars();
  let name = head
    .next()
    .map(|first| first.to_uppercase().chain(head).collect::<String>())
    .unwrap_or_default();
  let cover = |n: usize| Some(cover_url(n));
  let tracks = [
    "Echoes",
    "(Slow Version)",
    "In Blue",
    "Afterglow",
    "Reprise",
  ]
  .iter()
  .enumerate()
  .map(|(i, suffix)| {
    let mut found = track(
      &format!("{name} {suffix}"),
      ARTISTS[(i * 2 + 1) % ARTISTS.len()],
      100 + i as u32,
    );
    found.album = format!("{name} Sessions");
    found.album_id = Some(format!("srch{i}"));
    found.image_url = cover(i + 1);
    found
  })
  .collect();
  let artists = ["", " Collective", " & The Static"]
    .iter()
    .enumerate()
    .map(|(i, suffix)| ArtistInfo {
      id: Some(format!("srar{i}")),
      uri: Some(format!("spotify:artist:srar{i}")),
      name: format!("{name}{suffix}"),
      image_url: cover(i + 4),
    })
    .collect();
  let albums = ["Sessions", "Live", "Remixed"]
    .iter()
    .enumerate()
    .map(|(i, suffix)| AlbumInfo {
      id: Some(format!("sral{i}")),
      uri: Some(format!("spotify:album:sral{i}")),
      name: format!("{name} {suffix}"),
      artists: vec![ArtistRef {
        id: None,
        name: ARTISTS[i % ARTISTS.len()].to_owned(),
      }],
      release_date: Some(format!("{}-03-01", 2019 + i)),
      image_url: cover(i + 7),
      ..AlbumInfo::default()
    })
    .collect();
  let playlists = ["Essentials", "Deep Cuts"]
    .iter()
    .enumerate()
    .map(|(i, suffix)| PlaylistInfo {
      generated_name: None,
      uri: format!("spotify:playlist:srpl{i}"),
      name: format!("{name} {suffix}"),
      owner: "Spotify".to_owned(),
      track_count: 40,
      id: Some(format!("srpl{i}")),
      owner_id: Some("spotify".to_owned()),
      collaborative: false,
      public: Some(true),
      image_url: cover(i + 2),
    })
    .collect();
  let shows = ["Daily", "Stories"]
    .iter()
    .enumerate()
    .map(|(i, suffix)| ShowInfo {
      id: Some(format!("srsh{i}")),
      uri: Some(format!("spotify:show:srsh{i}")),
      name: format!("{name} {suffix}"),
      publisher: "Demo Audio".to_owned(),
      image_url: cover(i + 10),
      ..ShowInfo::default()
    })
    .collect();
  SearchView {
    query: Some(query.to_owned()),
    tracks,
    artists,
    albums,
    playlists,
    shows,
  }
}

fn hits<T>(items: Vec<T>) -> super::model::HitList<T> {
  super::model::HitList {
    total: items.len() as u32,
    items,
    ..Default::default()
  }
}

/// How many demo hits of each kind the search page can list in all.
pub const SEARCH_PAGE_TOTAL: usize = 24;

/// What the offline echo answers the search page's request with: every kind's demo list, all
/// `SEARCH_PAGE_TOTAL` hits of it (the echo hands them out in pages), named after the query.
pub fn search_page_all(query: &str) -> super::model::SearchPageView {
  use super::model::SearchPageView;
  const WORDS: [&str; 8] = [
    "Echoes",
    "In Blue",
    "Afterglow",
    "Reprise",
    "Slow Light",
    "Harbour",
    "Paper Sun",
    "Static",
  ];
  let query = query.trim();
  let mut head = query.chars();
  let name = head
    .next()
    .map(|first| first.to_uppercase().chain(head).collect::<String>())
    .unwrap_or_default();
  let cover = |n: usize| Some(cover_url(n));
  let label = |i: usize| {
    let round = i / WORDS.len();
    let word = WORDS[i % WORDS.len()];
    if round == 0 {
      format!("{name} {word}")
    } else {
      format!("{name} {word} {}", round + 1)
    }
  };
  let range = 0..SEARCH_PAGE_TOTAL;
  SearchPageView {
    query: Some(query.to_owned()),
    tracks: hits(
      range
        .clone()
        .map(|i| {
          let mut found = track(
            &label(i),
            ARTISTS[(i * 2 + 1) % ARTISTS.len()],
            100 + i as u32,
          );
          found.album = format!("{name} Sessions");
          found.album_id = Some(format!("srch{}", i % 5));
          found.image_url = cover(i + 1);
          found
        })
        .collect(),
    ),
    artists: hits(
      range
        .clone()
        .map(|i| ArtistInfo {
          id: Some(format!("srar{i}")),
          uri: Some(format!("spotify:artist:srar{i}")),
          name: if i == 0 { name.clone() } else { label(i) },
          image_url: cover(i + 4),
        })
        .collect(),
    ),
    albums: hits(
      range
        .clone()
        .map(|i| AlbumInfo {
          id: Some(format!("sral{i}")),
          uri: Some(format!("spotify:album:sral{i}")),
          name: label(i),
          artists: vec![ArtistRef {
            id: None,
            name: ARTISTS[i % ARTISTS.len()].to_owned(),
          }],
          release_date: Some(format!("{}-03-01", 2010 + i % 14)),
          image_url: cover(i + 7),
          ..AlbumInfo::default()
        })
        .collect(),
    ),
    playlists: hits(
      range
        .clone()
        .map(|i| PlaylistInfo {
          generated_name: None,
          uri: format!("spotify:playlist:srpl{i}"),
          name: label(i),
          owner: "Spotify".to_owned(),
          track_count: 40,
          id: Some(format!("srpl{i}")),
          owner_id: Some("spotify".to_owned()),
          collaborative: false,
          public: Some(true),
          image_url: cover(i + 2),
        })
        .collect(),
    ),
    shows: hits(
      range
        .map(|i| ShowInfo {
          id: Some(format!("srsh{i}")),
          uri: Some(format!("spotify:show:srsh{i}")),
          name: label(i),
          publisher: "Demo Audio".to_owned(),
          image_url: cover(i + 10),
          ..ShowInfo::default()
        })
        .collect(),
    ),
  }
}

fn card(kind: CardKind, id: &str, name: &str, sub: &str, cover: usize, pinned: bool) -> Card {
  let noun = match kind {
    CardKind::Playlist => "playlist",
    CardKind::Album => "album",
    CardKind::Artist => "artist",
    CardKind::Podcast => "show",
    CardKind::Folder => "user:demo:folder",
  };
  Card {
    kind,
    uri: format!("spotify:{noun}:{id}"),
    name: name.to_owned(),
    sub: sub.to_owned(),
    image_url: (kind != CardKind::Folder).then(|| cover_url(cover)),
    pinned,
  }
}

fn playlists() -> Vec<Card> {
  [
    ("Late Shift", 10, true),
    ("Morning Gravel", 11, true),
    ("Focus, Quietly", 2, false),
    ("Road Trip Static", 5, false),
    ("Rainy Arcade ☔ 🎧", 7, false),
    ("Sunday Kitchen ▌", 1, false),
    ("▌DEEP PINES 森の音", 8, false),
    ("Mixtape for Marlowe", 0, false),
  ]
  .iter()
  .enumerate()
  .map(|(i, (name, cover, pinned))| {
    card(
      CardKind::Playlist,
      &format!("pl{i}"),
      name,
      &format!("{} tracks", 14 + i * 3),
      *cover,
      *pinned,
    )
  })
  .collect()
}

fn albums() -> Vec<Card> {
  [
    ("Glass Orchard", "The Marlowe Set · 2021", 3),
    ("Paper Moons", "Ines Calder · 2019", 4),
    ("Hollow Summer", "Hush Parade · 2022", 6),
    ("Velvet Signals", "Oku · 2020", 9),
    ("Blue Hour Radio", "Low Tide Club · 2018", 0),
    ("Ferrous", "Static Bloom · 2023", 2),
    ("Sundial", "Daniel Verhoeven · 2017", 7),
    ("Afterimage", "Aurelia Voss · 2021", 11),
    ("Lanterns", "Kenji Mori · 2016", 5),
    ("Small Hours", "Oku · 2024", 1),
  ]
  .iter()
  .enumerate()
  .map(|(i, (name, sub, cover))| card(CardKind::Album, &format!("al{i}"), name, sub, *cover, false))
  .collect()
}

/// Home: pinned and recent playlists with albums, two made-for-you shelves, recent albums.
pub fn home() -> HomeView {
  let made = |i: usize, name: &str, cover: usize, shelf: &str| {
    card(
      CardKind::Playlist,
      &format!("mix{i}"),
      name,
      shelf,
      cover,
      false,
    )
  };
  HomeView {
    jump_back: playlists()
      .into_iter()
      .chain(albums().into_iter().take(4))
      .collect(),
    made_for_you: vec![
      Shelf {
        title: "Your Daily Mixes".into(),
        cards: vec![
          made(1, "Daily Mix 1", 3, "Your Daily Mixes"),
          made(2, "Daily Mix 2", 9, "Your Daily Mixes"),
          made(3, "Discover Weekly", 6, "Your Daily Mixes"),
          made(4, "Release Radar", 4, "Your Daily Mixes"),
        ],
      },
      Shelf {
        title: "Time capsule".into(),
        cards: vec![made(5, "Summer 2016", 8, "Time capsule")],
      },
    ],
    recent: albums().into_iter().skip(2).collect(),
  }
}

/// The Library: playlists with a folder, albums, artists, podcasts and a liked songs count.
pub fn library() -> LibraryView {
  let node = |card: Card| Node {
    card,
    children: Vec::new(),
  };
  let mut playlists: Vec<Node> = playlists().into_iter().map(node).collect();
  let mut folder = card(
    CardKind::Folder,
    "road",
    "Road trips",
    "2 playlists",
    0,
    false,
  );
  folder.uri = "spotify:user:demo:folder:road".into();
  playlists.insert(
    2,
    Node {
      card: folder,
      children: vec![
        node(card(
          CardKind::Playlist,
          "rt1",
          "Highway Static",
          "21 tracks",
          5,
          false,
        )),
        node(card(
          CardKind::Playlist,
          "rt2",
          "Gas Station Gospel",
          "17 tracks",
          10,
          false,
        )),
      ],
    },
  );
  let artists = [
    ("The Marlowe Set", 3),
    ("Ines Calder", 4),
    ("Hush Parade", 6),
    ("Oku", 9),
    ("Daniel Verhoeven", 0),
    ("Low Tide Club", 2),
    ("Static Bloom", 7),
  ];
  let podcasts = [
    ("The Long Fade", 8),
    ("Notes on Static", 3),
    ("Small Hours", 11),
  ];
  LibraryView {
    custom: playlists.clone(),
    unlisted: Vec::new(),
    playlists,
    albums: albums(),
    albums_more: false,
    artists: artists
      .iter()
      .enumerate()
      .map(|(i, (name, cover))| {
        card(
          CardKind::Artist,
          &format!("ar{i}"),
          name,
          "Artist",
          *cover,
          i == 0,
        )
      })
      .collect(),
    artists_more: false,
    podcasts: podcasts
      .iter()
      .enumerate()
      .map(|(i, (name, cover))| {
        card(
          CardKind::Podcast,
          &format!("po{i}"),
          name,
          "Podcast",
          *cover,
          false,
        )
      })
      .collect(),
    podcasts_more: false,
    liked_total: 482,
    // The demo user owns every playlist but the one made by "Marlowe".
    editable: [
      "pl0", "pl1", "pl2", "pl3", "pl4", "pl5", "pl6", "rt1", "rt2",
    ]
    .iter()
    .map(|id| format!("spotify:playlist:{id}"))
    .collect(),
    owned: [
      "pl0", "pl1", "pl2", "pl3", "pl4", "pl5", "pl6", "rt1", "rt2",
    ]
    .iter()
    .map(|id| format!("spotify:playlist:{id}"))
    .collect(),
    played: Default::default(),
  }
}

fn tracks(count: u32, from: u32) -> Vec<TrackInfo> {
  (from..from + count).map(nth).collect()
}

fn liked_ids_of(tracks: &[TrackInfo]) -> Vec<String> {
  tracks
    .iter()
    .enumerate()
    .filter(|(i, _)| i % 5 == 0)
    .filter_map(|(_, track)| track.id.clone())
    .collect()
}

/// A page of the collection `kind` for `key`, the rows filled in by the caller.
fn page(kind: Kind, key: &str, title: &str, cover: Option<usize>) -> CollectionView {
  CollectionView {
    kind,
    key: key.to_owned(),
    title: title.to_owned(),
    image_url: cover.map(cover_url),
    ..CollectionView::default()
  }
}

/// "Late Shift": 240 tracks, so the table has to scroll and virtualise.
pub fn playlist_page() -> CollectionView {
  let mut tracks = tracks(240, 0);
  // The track that plays in the bar is the playlist's first row, so the page shows the playing mark.
  let playing = playback().view.item.expect("the demo plays a track");
  tracks[0].name = playing.title;
  tracks[0].artists = playing.artists;
  tracks[0].album = playing.album;
  tracks[0].uri = playing.uri;
  tracks[0].image_url = playing.image_url;
  CollectionView {
    owner: "you".into(),
    positions: Some((0..tracks.len()).collect()),
    total: tracks.len() as u32,
    editable: true,
    liked: liked_ids_of(&tracks),
    tracks,
    ..page(
      Kind::Playlist,
      "spotify:playlist:pl0",
      "Late Shift",
      Some(10),
    )
  }
}

/// "Glass Orchard" by The Marlowe Set.
pub fn album_page() -> CollectionView {
  let mut tracks = tracks(11, 40);
  for (n, track) in tracks.iter_mut().enumerate() {
    track.album = "Glass Orchard".into();
    track.artists = vec!["The Marlowe Set".into()];
    track.image_url = None;
    track.track_number = n as u32 + 1;
    track.album_id = Some("al0".into());
  }
  CollectionView {
    owner: "The Marlowe Set".into(),
    year: "2021".into(),
    total: tracks.len() as u32,
    saved: true,
    liked: liked_ids_of(&tracks),
    tracks,
    ..page(Kind::Album, "al0", "Glass Orchard", Some(3))
  }
}

/// The artist "The Marlowe Set": top tracks, discography of every type and related artists.
pub fn artist_page() -> CollectionView {
  let tracks = tracks(10, 60);
  // Ten releases of The Marlowe Set (one guest appearance), their types in `album_kinds`.
  let kinds = [
    "album",
    "album",
    "single",
    "album",
    "single",
    "compilation",
    "album",
    "single",
    "album",
    "album",
  ];
  let mut albums = albums();
  for (card, year) in albums
    .iter_mut()
    .zip([2021, 2019, 2022, 2020, 2018, 2023, 2017, 2021, 2016, 2024])
  {
    card.sub = format!("The Marlowe Set · {year}");
  }
  albums[9].sub = "Oku · 2024".into();
  CollectionView {
    total: tracks.len() as u32,
    saved: true,
    liked: liked_ids_of(&tracks),
    tracks,
    albums,
    album_kinds: kinds.iter().map(|kind| (*kind).to_owned()).collect(),
    related: library().artists.into_iter().skip(1).take(7).collect(),
    about: super::collections::about_text(LONG_BIO),
    active: super::collections::active_line(&[ActivePeriod::Span {
      start: 2009,
      end: None,
    }]),
    ..page(Kind::Artist, "ar0", "The Marlowe Set", Some(3))
  }
}

/// "Ines Calder": a few top tracks and nothing else (no albums, nobody related), not followed.
pub fn artist_bare_page() -> CollectionView {
  let tracks = tracks(3, 80);
  CollectionView {
    total: tracks.len() as u32,
    liked: liked_ids_of(&tracks),
    tracks,
    about: super::collections::about_text(
      "Singer-songwriter from the <a href=\"spotify:artist:ar2\">north coast</a>.",
    ),
    active: super::collections::active_line(&[ActivePeriod::Decade(2010)]),
    ..page(Kind::Artist, "ar1", "Ines Calder", Some(4))
  }
}

/// "Hush Parade": a few top tracks and no biography or years, so the About section is absent.
pub fn artist_quiet_page() -> CollectionView {
  let tracks = tracks(4, 90);
  CollectionView {
    total: tracks.len() as u32,
    liked: liked_ids_of(&tracks),
    tracks,
    ..page(Kind::Artist, "ar2", "Hush Parade", Some(6))
  }
}

/// A biography as Spotify sends it: links, `<br>` paragraph breaks and entities.
const LONG_BIO: &str = "The Marlowe Set formed in 2009 when <a href=\"spotify:artist:ar1\">Ines Calder</a> and Oku met at a rehearsal room above a bakery &amp; started trading demos.<br><br>Their first record, recorded in three days on a borrowed tape machine, found an audience through word of mouth. Critics called it &quot;warm, slightly out of tune and impossible to stop playing&quot;.<br><br>Since then the band has toured widely, released four albums, several singles and a compilation, and worked with <a href=\"spotify:artist:ar5\">Low Tide Club</a> on a record that was never meant to leave the studio. They still rehearse above the bakery.";

/// The show "The Long Fade" with twelve episodes.
pub fn podcast_page() -> CollectionView {
  let episodes: Vec<EpisodeInfo> = (0..12u32)
    .map(|n| EpisodeInfo {
      id: Some(format!("ep{n:02}")),
      uri: Some(format!("spotify:episode:ep{n:02}")),
      name: format!("{}. {}", 12 - n, TITLES[n as usize % TITLES.len()]),
      duration_ms: 1_500_000 + u64::from(n) * 130_000,
      show_name: "The Long Fade".into(),
      description: "A quiet hour about the things that wear down slowly.".into(),
      release_date: format!("2024-0{}-1{}", 1 + n % 9, n % 9),
      is_playable: true,
      resume_point: None,
      image_url: None,
    })
    .collect();
  CollectionView {
    owner: "Fen & Hollow".into(),
    total: episodes.len() as u32,
    episodes,
    ..page(Kind::Podcast, "po0", "The Long Fade", Some(8))
  }
}

/// The liked songs: sixty of the 482 loaded.
pub fn liked_page() -> CollectionView {
  let tracks = tracks(60, 100);
  CollectionView {
    total: 482,
    has_more: true,
    liked: tracks.iter().filter_map(|t| t.id.clone()).collect(),
    tracks,
    ..page(Kind::Liked, "liked", "Liked Songs", None)
  }
}

/// The Local files list: a hundred and twenty invented songs in nested folders, listed folder by
/// folder as a scan lists them. Their covers are keys (`model::local_cover_key`) no file backs.
pub fn local_page() -> CollectionView {
  let tracks: Vec<TrackInfo> = (0..120u32)
    .map(|n| {
      let artist = ARTISTS[(n as usize / 10) % ARTISTS.len()];
      let album = format!("Album {}", n / 10 + 1);
      let name = TITLES[n as usize % TITLES.len()];
      // Mostly Artist/Album/NN Title; a few lie directly in the music folder and in an artist's
      // folder, so a folder can hold songs beside its subfolders.
      let file = format!("{:02}%20{}.mp3", n % 10 + 1, name.replace(' ', "%20"));
      let artist_dir = artist.replace(' ', "%20");
      let uri = match n {
        0..=2 => format!("file:///demo/Music/{file}"),
        10..=12 => format!("file:///demo/Music/{artist_dir}/{file}"),
        _ => format!(
          "file:///demo/Music/{artist_dir}/{}/{file}",
          album.replace(' ', "%20")
        ),
      };
      TrackInfo {
        image_url: super::model::local_cover_key(&uri),
        uri: Some(uri),
        id: None,
        album,
        artist_refs: Vec::new(),
        is_local: true,
        track_number: n % 10 + 1,
        ..track(name, artist, n + 1)
      }
    })
    .collect();
  CollectionView {
    kind: Kind::Local,
    key: super::model::LOCAL_KEY.to_owned(),
    title: "Local files".to_owned(),
    total: tracks.len() as u32,
    tracks,
    ..CollectionView::default()
  }
}

/// Writes the page files into `dir`.
pub fn write_pages(dir: &Path) -> Result<()> {
  std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
  let pages = Pages::open(dir.to_path_buf(), 64 << 20, Duration::from_millis(1));
  pages.store(&PageKey::Playback, &playback());
  pages.store(&PageKey::Queue, &queue());
  pages.store(&PageKey::History, &history());
  pages.store(&PageKey::Home, &home());
  pages.store(&PageKey::Library, &library());
  for view in [
    playlist_page(),
    album_page(),
    artist_page(),
    artist_bare_page(),
    artist_quiet_page(),
    podcast_page(),
    liked_page(),
  ] {
    if let Some(key) = super::collections::page_key(view.kind, &view.key) {
      pages.store(&key, &view);
    }
  }
  pages.flush();
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_demo_pages_load_back_as_a_playing_track_a_queue_and_a_history() {
    let dir = tempfile::tempdir().unwrap();
    write_pages(dir.path()).unwrap();
    let pages = Pages::open(dir.path().to_path_buf(), 64 << 20, Duration::from_millis(1));
    let playback = pages
      .load::<SavedPlayback<PlaybackView>>(&PageKey::Playback)
      .unwrap();
    assert!(playback.view.liked);
    assert_eq!(pages.load::<QueueView>(&PageKey::Queue).unwrap().len(), 30);
    assert_eq!(
      pages.load::<HistoryView>(&PageKey::History).unwrap().len(),
      51
    );
    assert_eq!(devices().len(), 4);
    assert_eq!(pages.load::<HomeView>(&PageKey::Home), Some(home()));
    assert_eq!(
      pages.load::<LibraryView>(&PageKey::Library),
      Some(library())
    );
  }

  #[test]
  fn the_demo_collections_load_back_under_their_keys_with_a_long_playlist() {
    let dir = tempfile::tempdir().unwrap();
    write_pages(dir.path()).unwrap();
    let pages = Pages::open(dir.path().to_path_buf(), 64 << 20, Duration::from_millis(1));
    let load = |key| pages.load::<CollectionView>(&key);
    let playlist = load(PageKey::Playlist("spotify:playlist:pl0".into())).unwrap();
    assert!(playlist.len() >= 200 && playlist.editable);
    assert_eq!(load(PageKey::Album("al0".into())).unwrap().len(), 11);
    assert!(!load(PageKey::Artist("ar0".into()))
      .unwrap()
      .albums
      .is_empty());
    assert_eq!(load(PageKey::Podcast("po0".into())).unwrap().len(), 12);
    assert_eq!(load(PageKey::Liked).unwrap().total, 482);
  }

  #[test]
  fn the_demo_home_and_library_have_several_cards_in_every_section() {
    let home = home();
    assert!(home.jump_back.len() >= 8 && home.recent.len() >= 4);
    assert_eq!(home.made_for_you.len(), 2);
    let library = library();
    assert!(library.playlist_cards().len() >= 8);
    assert!(library
      .playlists
      .iter()
      .any(|n| n.card.kind == CardKind::Folder));
    assert!(library.albums.len() >= 8 && library.artists.len() >= 4 && library.podcasts.len() >= 3);
  }
}

/// Invented details for any track the info dialog asks about (the offline window has no engine
/// to ask): a plausible release, rights, formats and sound analysis.
pub fn details(uri: &str) -> crate::core::track_details::TrackDetails {
  use crate::core::smart_order::TrackFeatures;
  use crate::core::track_details::{
    AlbumDetails, ArtistCredit, AudioFormat, AudioStatus, AudioSummary, CopyrightLine, TrackDetails,
  };
  TrackDetails {
    uri: uri.to_owned(),
    title: Some("Porch Light".into()),
    version_title: Some("Radio Edit".into()),
    artists: vec![
      ArtistCredit {
        name: "Nia Okafor".into(),
        uri: Some("spotify:artist:demo-nia".into()),
        role: Some("main".into()),
      },
      ArtistCredit {
        name: "Tomás Reyes".into(),
        uri: Some("spotify:artist:demo-tomas".into()),
        role: Some("featured".into()),
      },
    ],
    album: Some(AlbumDetails {
      name: "Let The Weather Come".into(),
      uri: Some("spotify:album:demo-weather".into()),
      album_type: Some("album".into()),
      total_tracks: Some(12),
      label: Some("Night Owl Records".into()),
      popularity: Some(58),
    }),
    disc_number: Some(1),
    track_number: Some(3),
    duration_ms: Some(187_000),
    explicit: Some(false),
    content_ratings: vec!["DE: none".into()],
    popularity: Some(64),
    isrc: Some("QZDEM1900003".into()),
    label: Some("Night Owl Records".into()),
    copyrights: vec![
      CopyrightLine {
        kind: "C".into(),
        text: "2019 Night Owl Records".into(),
      },
      CopyrightLine {
        kind: "P".into(),
        text: "2019 Night Owl Records, under license".into(),
      },
    ],
    release_date: Some("2019-03-12".into()),
    release_date_precision: Some("day".into()),
    languages: vec!["en".into()],
    has_lyrics: Some(true),
    audio_formats: vec![
      AudioFormat {
        format: "OGG_VORBIS_320".into(),
        bitrate_kbps: Some(320),
      },
      AudioFormat {
        format: "OGG_VORBIS_160".into(),
        bitrate_kbps: Some(160),
      },
      AudioFormat {
        format: "AAC_24".into(),
        bitrate_kbps: Some(24),
      },
    ],
    audio: Some(AudioSummary {
      features: TrackFeatures {
        tempo: Some(123.6),
        key: Some(9),
        mode: Some(0),
        loudness: Some(-8.46),
        time_signature: Some(4),
        ..TrackFeatures::default()
      },
      source: "audio-analysis".into(),
    }),
    audio_status: AudioStatus::Ready,
    metadata_status: AudioStatus::Ready,
    ..TrackDetails::default()
  }
}

/// Invented added-on dates for the 240 rows of the demo playlist: the first rows are from the
/// last days and weeks, the rest reach back over years.
pub fn added_dates(now: chrono::DateTime<chrono::Utc>) -> std::collections::HashMap<usize, String> {
  (0..240)
    .map(|position| {
      let days = match position {
        0..=5 => position as i64 / 2,
        6..=30 => 3 + position as i64,
        _ => 20 + position as i64 * 9,
      };
      let at = now - chrono::Duration::days(days) - chrono::Duration::hours(position as i64 % 7);
      (
        position,
        at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
      )
    })
    .collect()
}
