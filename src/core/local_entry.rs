//! Spotify's own address for a local file inside a playlist, `spotify:local:<artist>:<album>:<title>:<seconds>`,
//! and the way back from such an address to a file the app has scanned.
//!
//! Pure: no I/O, no `App`. Building follows librespot's `get_uri_from_file`: each of artist, album
//! and title goes through the form-urlencoded byte serialization (space becomes `+`, every other
//! unreserved-set byte `%XX` in upper case), a missing tag is an empty part, and the seconds are
//! the whole seconds of the duration (floor).
//!
//! Several artists: `build_uri` takes one artist string and [`join_artists`] makes it from a list
//! with [`ARTIST_JOINER`]. Why `", "`: it is what a reader of the playlist expects, and the
//! matcher does not rely on it, because Spotify's own app writes the raw tag, which may use `;`,
//! `,`, `/` or `&`. The matcher compares artists as a set of names split on all of those (see
//! [`artist_key`]), on both sides, so any joiner finds the same file.

use std::collections::HashMap;

/// What joins several artists in the artist part of a built uri.
pub const ARTIST_JOINER: &str = ", ";

/// The prefix of every local entry's uri.
pub const LOCAL_URI_PREFIX: &str = "spotify:local:";

/// Two durations this many seconds apart or less still name the same song: an entry made by
/// Spotify's own app may be a second off from a duration read here.
const DURATION_SLACK_SECONDS: u64 = 2;

/// File extensions a title may carry when the entry used the file name as its title.
const AUDIO_EXTENSIONS: &[&str] = &[
  "mp3", "mp4", "m4a", "m4p", "m4b", "flac", "ogg", "oga", "opus", "wav", "aac", "wma", "aif",
  "aiff", "alac", "ape", "wv",
];

/// True for `spotify:local:...`.
pub fn is_local_uri(uri: &str) -> bool {
  uri.starts_with(LOCAL_URI_PREFIX)
}

/// The parts of a local entry, decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalEntry {
  pub artist: String,
  pub album: String,
  pub title: String,
  /// Whole seconds; 0 when the entry carries none (unknown).
  pub seconds: u64,
}

/// Several artists as one artist part.
pub fn join_artists<S: AsRef<str>>(artists: &[S]) -> String {
  artists
    .iter()
    .map(|artist| artist.as_ref().trim())
    .filter(|artist| !artist.is_empty())
    .collect::<Vec<_>>()
    .join(ARTIST_JOINER)
}

fn encode_part(part: &str) -> String {
  url::form_urlencoded::byte_serialize(part.as_bytes()).collect()
}

/// The uri of a local file with these tags. An empty `artist` or `album` is an empty part; the
/// caller gives an untagged file its file stem as `title`. `duration_ms` is floored to seconds.
pub fn build_uri(artist: &str, album: &str, title: &str, duration_ms: u64) -> String {
  format!(
    "{LOCAL_URI_PREFIX}{}:{}:{}:{}",
    encode_part(artist),
    encode_part(album),
    encode_part(title),
    duration_ms / 1000
  )
}

/// Form decoding of one part: `+` is a space, `%XX` a byte; a malformed escape stays as it is and
/// invalid UTF-8 becomes the replacement character.
fn decode_part(part: &str) -> String {
  let bytes = part.as_bytes();
  let mut out = Vec::with_capacity(bytes.len());
  let mut at = 0;
  while at < bytes.len() {
    match bytes[at] {
      b'+' => {
        out.push(b' ');
        at += 1;
      }
      b'%' => {
        let value = bytes
          .get(at + 1..at + 3)
          .and_then(|hex| std::str::from_utf8(hex).ok())
          .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match value {
          Some(value) => {
            out.push(value);
            at += 3;
          }
          None => {
            out.push(b'%');
            at += 1;
          }
        }
      }
      byte => {
        out.push(byte);
        at += 1;
      }
    }
  }
  String::from_utf8_lossy(&out).into_owned()
}

/// Reads a local entry's uri. `None` for anything that is not `spotify:local:` with the artist,
/// album and title parts; a missing or unreadable seconds part is 0 (unknown).
pub fn parse_uri(uri: &str) -> Option<LocalEntry> {
  let rest = uri.strip_prefix(LOCAL_URI_PREFIX)?;
  let parts: Vec<&str> = rest.splitn(4, ':').collect();
  if parts.len() < 3 {
    return None;
  }
  Some(LocalEntry {
    artist: decode_part(parts[0]),
    album: decode_part(parts[1]),
    title: decode_part(parts[2]),
    seconds: parts
      .get(3)
      .and_then(|seconds| seconds.trim().parse().ok())
      .unwrap_or(0),
  })
}

/// Lower case, trimmed, runs of whitespace collapsed to one space.
fn normalise(text: &str) -> String {
  text
    .split_whitespace()
    .collect::<Vec<_>>()
    .join(" ")
    .to_lowercase()
}

/// `text` without a trailing known audio extension (`"a.b.mp3"` -> `"a.b"`), or as it is.
fn without_audio_extension(text: &str) -> &str {
  if let Some((stem, extension)) = text.rsplit_once('.') {
    if !stem.is_empty() && AUDIO_EXTENSIONS.contains(&extension.trim().to_lowercase().as_str()) {
      return stem;
    }
  }
  text
}

/// The comparable forms of a title: as given, and without an audio extension.
fn title_forms(title: &str, file_name: &str) -> Vec<String> {
  let mut forms = Vec::new();
  for text in [title, without_audio_extension(title), file_name] {
    let form = normalise(text);
    if !form.is_empty() && !forms.contains(&form) {
      forms.push(form);
    }
  }
  let stem = normalise(without_audio_extension(file_name));
  if !stem.is_empty() && !forms.contains(&stem) {
    forms.push(stem);
  }
  forms
}

/// Artists as a set of normalised names, however they were joined: every name is split on `;`,
/// `,`, ` / ` and ` & `, then sorted and deduplicated. Both sides of a comparison go through this,
/// so `"A, B"`, `"A; B"` and `["A", "B"]` agree, and so do two spellings of a name that contains
/// a separator.
fn artist_key<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
  let mut parts: Vec<String> = Vec::new();
  for name in names {
    for part in name
      .replace([';', ','], "\u{1}")
      .replace(" / ", "\u{1}")
      .replace(" & ", "\u{1}")
      .split('\u{1}')
    {
      let part = normalise(part);
      if !part.is_empty() {
        parts.push(part);
      }
    }
  }
  parts.sort();
  parts.dedup();
  parts.join("\u{1}")
}

/// One scanned file to match against.
#[derive(Debug, Clone, Copy)]
pub struct Candidate<'a> {
  pub title: &'a str,
  pub artists: &'a [String],
  pub album: &'a str,
  pub duration_ms: u64,
  /// The file name, with or without its extension; "" when unknown. An entry made by Spotify's own
  /// app may carry it as the title.
  pub file_name: &'a str,
}

struct Indexed {
  artist: String,
  album: String,
  seconds: u64,
  /// The main title form, for telling copies of one song from different songs.
  title: String,
}

/// A prebuilt lookup over scanned files: matching a list of entries costs a hash lookup each, not
/// a pass over every file. The answer is the position of the file in the slice the index was
/// built from.
pub struct LocalIndex {
  items: Vec<Indexed>,
  by_title: HashMap<String, Vec<usize>>,
}

impl LocalIndex {
  pub fn build(candidates: &[Candidate<'_>]) -> Self {
    let mut items = Vec::with_capacity(candidates.len());
    let mut by_title: HashMap<String, Vec<usize>> = HashMap::new();
    for (at, candidate) in candidates.iter().enumerate() {
      let forms = title_forms(candidate.title, candidate.file_name);
      items.push(Indexed {
        artist: artist_key(candidate.artists.iter().map(String::as_str)),
        album: normalise(candidate.album),
        seconds: candidate.duration_ms / 1000,
        title: forms.first().cloned().unwrap_or_default(),
      });
      for form in forms {
        by_title.entry(form).or_default().push(at);
      }
    }
    Self { items, by_title }
  }

  /// The file this entry names: the first of four tiers that has exactly one hit decides.
  ///
  /// Tier 1: title, artist, album and duration. Tier 2: title, artist and duration. Tier 3:
  /// title and duration, when the entry has no artist. Tier 4: title alone, when the entry's
  /// duration is unknown (0).
  ///
  /// The title matches the file's title, its file name, or the file name without the extension, in
  /// any case and spacing. A duration is the same within [`DURATION_SLACK_SECONDS`], and an
  /// unknown one (0) matches any. Several hits in a tier end the search with no answer, unless they
  /// are copies of one song (same title, artists, album and seconds): then the first wins.
  pub fn find(&self, entry: &LocalEntry) -> Option<usize> {
    let mut hits: Vec<usize> = title_forms(&entry.title, "")
      .iter()
      .filter_map(|form| self.by_title.get(form))
      .flatten()
      .copied()
      .collect();
    hits.sort_unstable();
    hits.dedup();
    if hits.is_empty() {
      return None;
    }
    let artist = artist_key([entry.artist.as_str()]);
    let album = normalise(&entry.album);
    let duration_ok = |item: &Indexed| {
      entry.seconds == 0 || item.seconds.abs_diff(entry.seconds) <= DURATION_SLACK_SECONDS
    };
    type Tier<'t> = Box<dyn Fn(&Indexed) -> bool + 't>;
    let mut tiers: Vec<Tier<'_>> = vec![
      Box::new(|item| item.artist == artist && item.album == album && duration_ok(item)),
      Box::new(|item| item.artist == artist && duration_ok(item)),
    ];
    if artist.is_empty() {
      tiers.push(Box::new(duration_ok));
    }
    if entry.seconds == 0 {
      tiers.push(Box::new(|_| true));
    }
    for tier in tiers {
      let found: Vec<usize> = hits
        .iter()
        .copied()
        .filter(|&at| tier(&self.items[at]))
        .collect();
      match found.as_slice() {
        [] => continue,
        [only] => return Some(*only),
        [first, rest @ ..] => {
          let head = &self.items[*first];
          let copies = rest.iter().all(|&at| {
            let item = &self.items[at];
            item.title == head.title
              && item.artist == head.artist
              && item.album == head.album
              && item.seconds == head.seconds
          });
          return copies.then_some(*first);
        }
      }
    }
    None
  }
}

/// One-off [`LocalIndex::build`] + [`LocalIndex::find`]; build the index once to match many.
pub fn find_match(entry: &LocalEntry, candidates: &[Candidate<'_>]) -> Option<usize> {
  LocalIndex::build(candidates).find(entry)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn artists(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
  }

  fn file<'a>(
    title: &'a str,
    artists: &'a [String],
    album: &'a str,
    duration_ms: u64,
  ) -> Candidate<'a> {
    Candidate {
      title,
      artists,
      album,
      duration_ms,
      file_name: "",
    }
  }

  fn entry(artist: &str, album: &str, title: &str, seconds: u64) -> LocalEntry {
    LocalEntry {
      artist: artist.into(),
      album: album.into(),
      title: title.into(),
      seconds,
    }
  }

  #[test]
  fn a_built_uri_follows_librespots_encoding() {
    assert_eq!(
      build_uri("Daft Punk", "Random Access Memories", "Get Lucky", 369_999),
      "spotify:local:Daft+Punk:Random+Access+Memories:Get+Lucky:369"
    );
    assert_eq!(
      build_uri("", "", "Track", 1_000),
      "spotify:local:::Track:1",
      "a missing tag is an empty part"
    );
  }

  #[test]
  fn uris_round_trip_with_spaces_plus_colons_umlauts_and_empty_fields() {
    for (artist, album, title, ms) in [
      (
        "AC/DC",
        "Back in Black",
        "You Shook Me All Night Long",
        210_000,
      ),
      ("A+B", "C:D", "E & F = G?", 61_500),
      ("Björk", "Homogénic", "Jóga", 305_000),
      ("", "", "no tags", 5_000),
      ("Sigur Rós", "", "Hoppípolla", 0),
      ("  spaced  out ", "x", "100% pure", 1_999),
      ("日本語", "アルバム", "曲", 90_000),
    ] {
      let uri = build_uri(artist, album, title, ms);
      assert!(!uri[LOCAL_URI_PREFIX.len()..].contains(' '), "{uri}");
      assert_eq!(
        uri.matches(':').count(),
        5,
        "only the separators stay: {uri}"
      );
      assert_eq!(
        parse_uri(&uri),
        Some(entry(artist, album, title, ms / 1000)),
        "{uri}"
      );
    }
  }

  #[test]
  fn parsing_reads_what_spotifys_own_app_writes() {
    assert_eq!(
      parse_uri("spotify:local:Some+Artist:Some+Album:A+Song%3A+Part+2:187"),
      Some(entry("Some Artist", "Some Album", "A Song: Part 2", 187))
    );
    assert_eq!(
      parse_uri("spotify:local:::name%20with%20escapes:"),
      Some(entry("", "", "name with escapes", 0))
    );
    assert_eq!(
      parse_uri("spotify:local:a:b:c"),
      Some(entry("a", "b", "c", 0)),
      "no seconds part is an unknown duration"
    );
  }

  #[test]
  fn parsing_refuses_other_shapes() {
    for uri in [
      "",
      "spotify:track:4uLU6hMCjMI75M1A2tKUQC",
      "spotify:local:",
      "spotify:local:a",
      "spotify:local:a:b",
      "file:///music/a.mp3",
      "local:a:b:c:1",
    ] {
      assert_eq!(parse_uri(uri), None, "{uri}");
    }
    assert!(is_local_uri("spotify:local:::x:1"));
    assert!(!is_local_uri("spotify:track:x"));
  }

  #[test]
  fn several_artists_join_with_a_comma_and_blanks_drop_out() {
    assert_eq!(join_artists(&["A", " B ", ""]), "A, B");
    assert_eq!(join_artists::<String>(&[]), "");
  }

  #[test]
  fn an_exact_file_matches_in_the_first_tier() {
    let a = artists(&["Daft Punk"]);
    let b = artists(&["Someone Else"]);
    let files = [
      file("Get Lucky", &b, "Other", 369_000),
      file("Get Lucky", &a, "Random Access Memories", 369_400),
    ];
    let uri = build_uri("Daft Punk", "Random Access Memories", "Get Lucky", 369_400);
    assert_eq!(find_match(&parse_uri(&uri).unwrap(), &files), Some(1));
  }

  #[test]
  fn case_and_spacing_do_not_matter() {
    let a = artists(&["Daft  Punk"]);
    let files = [file("  get   LUCKY ", &a, "RAM", 369_000)];
    let found = find_match(&entry("DAFT punk", "ram", "Get Lucky", 369), &files);
    assert_eq!(found, Some(0));
  }

  #[test]
  fn a_second_or_two_of_difference_still_matches_but_three_does_not() {
    let a = artists(&["X"]);
    let files = [file("Song", &a, "Album", 200_000)];
    assert_eq!(
      find_match(&entry("X", "Album", "Song", 202), &files),
      Some(0)
    );
    assert_eq!(
      find_match(&entry("X", "Album", "Song", 198), &files),
      Some(0)
    );
    assert_eq!(find_match(&entry("X", "Album", "Song", 203), &files), None);
  }

  #[test]
  fn tier_two_ignores_the_album() {
    let a = artists(&["X"]);
    let files = [file("Song", &a, "Retagged Album", 200_000)];
    assert_eq!(
      find_match(&entry("X", "Old Album", "Song", 200), &files),
      Some(0)
    );
  }

  #[test]
  fn tier_three_needs_an_entry_without_an_artist() {
    let a = artists(&["X"]);
    let files = [file("Song", &a, "Album", 200_000)];
    assert_eq!(find_match(&entry("", "", "Song", 200), &files), Some(0));
    assert_eq!(
      find_match(&entry("Y", "", "Song", 200), &files),
      None,
      "a named artist that is not the file's is another song"
    );
  }

  #[test]
  fn tier_four_takes_a_unique_title_only_when_the_duration_is_unknown() {
    let a = artists(&["X"]);
    let b = artists(&["Y"]);
    let files = [
      file("Song", &a, "Album", 200_000),
      file("Other", &b, "Album", 100_000),
    ];
    assert_eq!(find_match(&entry("Z", "", "Song", 0), &files), Some(0));
    assert_eq!(find_match(&entry("Z", "", "Song", 50), &files), None);
    let twice = [file("Song", &a, "A", 1_000), file("Song", &b, "B", 99_000)];
    assert_eq!(find_match(&entry("Z", "", "Song", 0), &twice), None);
  }

  #[test]
  fn two_different_songs_with_one_title_are_not_guessed() {
    let a = artists(&["X"]);
    let files = [
      file("Intro", &a, "First", 60_000),
      file("Intro", &a, "Second", 61_000),
    ];
    assert_eq!(find_match(&entry("X", "", "Intro", 60), &files), None);
    assert_eq!(
      find_match(&entry("X", "Second", "Intro", 61), &files),
      Some(1),
      "the album settles it in the first tier"
    );
  }

  #[test]
  fn copies_of_one_song_give_the_first() {
    let a = artists(&["X"]);
    let files = [
      file("Song", &a, "Album", 200_000),
      file("song", &a, "album", 200_500),
    ];
    assert_eq!(
      find_match(&entry("X", "Album", "Song", 200), &files),
      Some(0)
    );
  }

  #[test]
  fn the_file_name_with_or_without_extension_can_be_the_title() {
    let a = artists(&["X"]);
    let files = [Candidate {
      title: "Tagged Title",
      artists: &a,
      album: "Album",
      duration_ms: 100_000,
      file_name: "01 Track.MP3",
    }];
    for title in ["01 Track.MP3", "01 track.mp3", "01 Track", "Tagged Title"] {
      assert_eq!(
        find_match(&entry("X", "Album", title, 100), &files),
        Some(0),
        "{title}"
      );
    }
    let untagged = [Candidate {
      title: "",
      artists: &[],
      album: "",
      duration_ms: 100_000,
      file_name: "loose song.flac",
    }];
    assert_eq!(
      find_match(&entry("", "", "loose song.flac", 100), &untagged),
      Some(0)
    );
    assert_eq!(
      find_match(&entry("", "", "loose song", 100), &untagged),
      Some(0)
    );
  }

  #[test]
  fn a_dot_in_a_title_is_not_an_extension() {
    assert_eq!(without_audio_extension("Mr. Brightside"), "Mr. Brightside");
    assert_eq!(without_audio_extension("a.b.mp3"), "a.b");
    assert_eq!(without_audio_extension(".mp3"), ".mp3");
  }

  #[test]
  fn artists_match_however_they_were_joined() {
    let two = artists(&["Simon", "Garfunkel"]);
    let files = [file("Song", &two, "", 100_000)];
    for joined in [
      "Simon, Garfunkel",
      "Simon; Garfunkel",
      "Simon / Garfunkel",
      "Simon & Garfunkel",
      "garfunkel;simon",
    ] {
      assert_eq!(
        find_match(&entry(joined, "", "Song", 100), &files),
        Some(0),
        "{joined}"
      );
    }
    let one = artists(&["Tyler, The Creator"]);
    let files = [file("Song", &one, "", 100_000)];
    let uri = build_uri(&join_artists(&one), "", "Song", 100_000);
    assert_eq!(find_match(&parse_uri(&uri).unwrap(), &files), Some(0));
  }

  #[test]
  fn a_built_entry_finds_its_own_file_among_many() {
    let names: Vec<(String, Vec<String>)> = (0..2_000)
      .map(|n| {
        (
          format!("Song {n}"),
          artists(&[&format!("Artist {}", n % 50)]),
        )
      })
      .collect();
    let files: Vec<Candidate<'_>> = names
      .iter()
      .enumerate()
      .map(|(n, (title, artists))| file(title, artists, "Album", 100_000 + n as u64 * 7))
      .collect();
    let index = LocalIndex::build(&files);
    for n in [0, 1, 999, 1_999] {
      let (title, who) = &names[n];
      let uri = build_uri(&join_artists(who), "Album", title, 100_000 + n as u64 * 7);
      assert_eq!(index.find(&parse_uri(&uri).unwrap()), Some(n));
    }
    assert_eq!(index.find(&entry("Nobody", "", "Missing", 1)), None);
  }

  #[test]
  fn an_entry_without_a_title_matches_nothing() {
    let a = artists(&["X"]);
    let files = [file("", &a, "", 1_000)];
    assert_eq!(find_match(&entry("X", "", "", 1), &files), None);
  }
}
