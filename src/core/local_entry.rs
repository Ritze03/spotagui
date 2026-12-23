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

use std::collections::{HashMap, HashSet};

/// What joins several artists in the artist part of a built uri.
pub const ARTIST_JOINER: &str = ", ";

/// The prefix of every local entry's uri.
pub const LOCAL_URI_PREFIX: &str = "spotify:local:";

/// Two durations this many seconds apart or less name the same song when title and artists agree
/// and the album does not settle it; the relative [`DURATION_SLACK_PERCENT`] applies when it is
/// larger. Why wide: the seconds Spotify's own app stores for a local file are often off (2 to
/// 3 % too long for MP3s), so a tight window refuses songs whose tags are identical.
const DURATION_SLACK_SECONDS: u64 = 10;

/// The relative form of [`DURATION_SLACK_SECONDS`]: the larger of the two applies.
const DURATION_SLACK_PERCENT: u64 = 5;

/// How much longer than the file an entry's seconds may be, in percent, when several files fit and
/// the closest length has to pick one (see [`LocalIndex::find`]).
const ENTRY_TOO_LONG_PERCENT: u64 = 3;

/// Two candidates whose distances to the entry's length differ by this many seconds or less are
/// equally close: nothing is chosen between them.
const CLEAR_MARGIN_SECONDS: u64 = 2;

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

/// The comparable form of "<artist> - <title>", the name an untagged file often has.
fn artist_title(artist: &str, title: &str) -> String {
  normalise(&format!("{} - {}", artist.trim(), title.trim()))
}

/// Whether two artist keys ([`artist_key`]) share at least one name.
fn artists_overlap(a: &str, b: &str) -> bool {
  !a.is_empty()
    && !b.is_empty()
    && a
      .split('\u{1}')
      .any(|name| b.split('\u{1}').any(|other| other == name))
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
      let mut forms = title_forms(candidate.title, candidate.file_name);
      let main = forms.first().cloned().unwrap_or_default();
      // A tagged file is also found by "<artist> - <title>": the title another member's untagged
      // copy (named so) goes out with.
      let artist = join_artists(candidate.artists);
      if !artist.is_empty() && !candidate.title.trim().is_empty() {
        let form = artist_title(&artist, candidate.title);
        if !forms.contains(&form) {
          forms.push(form);
        }
      }
      items.push(Indexed {
        artist: artist_key(candidate.artists.iter().map(String::as_str)),
        album: normalise(candidate.album),
        seconds: candidate.duration_ms / 1000,
        title: main,
      });
      for form in forms {
        by_title.entry(form).or_default().push(at);
      }
    }
    Self { items, by_title }
  }

  /// The file this entry names. The tags decide; the length only guards weak matches and breaks
  /// ties. The first of four tiers that has a hit decides:
  ///
  /// 1. Title, artists and album equal: a match whatever the length says. An empty album on both
  ///    sides is no evidence and does not count here.
  /// 2. Title and artists equal (the album differs or is empty): a match when the entry's length is
  ///    unknown (0) or within `max(10 s, 5 %)` of the file's.
  /// 3. The entry has no artist: title and length as in tier 2.
  /// 4. Title alone, when the entry's length is unknown (0).
  ///
  /// For two people's copies of one song (a party) three tiers sit between them: after 1, title
  /// and album equal with the artists only sharing a name ("A" and "A, B"), whatever the length;
  /// after 2, title and a shared artist within the length tolerance; then an untagged file named
  /// "<artist> - <title>" for an entry with that artist and title, within the tolerance. A tagged
  /// file is also found by "<artist> - <title>", the title an untagged copy's entry carries.
  ///
  /// The title matches the file's title, its file name, or the file name without the extension, in
  /// any case and spacing.
  ///
  /// Several hits in a tier: copies of one song (same title, artists, album and seconds) give the
  /// first. Files that all carry the entry's own title, artists and album (tier 1, an MP3 and a
  /// FLAC of one song, say) are copies of it too, however long each is: the one closest in length,
  /// else the first. Otherwise the file whose length is closest to the entry's wins, where "distance" is
  /// how far the file's length lies outside `[entry - 3 %, entry]`: an entry may be up to about 3 %
  /// too long (Spotify's own app over-counts MP3s), never too short. If the best two are within
  /// 2 s of equally close, or the entry has no length, there is no answer.
  ///
  /// Why not just a wide tolerance: the stored length can be off by an unknown amount, while three
  /// equal tags name the song, and for the weaker tiers the length is what keeps another song of
  /// the same name away (a live version, a cover by the same artist).
  pub fn find(&self, entry: &LocalEntry) -> Option<usize> {
    // An untagged copy named "<artist> - <title>" is found by that title too (see the tiers).
    let named = (!entry.artist.trim().is_empty() && !entry.title.trim().is_empty())
      .then(|| artist_title(&entry.artist, &entry.title));
    let titled: HashSet<usize> = title_forms(&entry.title, "")
      .iter()
      .filter_map(|form| self.by_title.get(form))
      .flatten()
      .copied()
      .collect();
    let mut hits: Vec<usize> = titled
      .iter()
      .copied()
      .chain(
        named
          .iter()
          .filter_map(|form| self.by_title.get(form))
          .flatten()
          .copied(),
      )
      .collect();
    hits.sort_unstable();
    hits.dedup();
    if hits.is_empty() {
      return None;
    }
    let artist = artist_key([entry.artist.as_str()]);
    let album = normalise(&entry.album);
    let duration_ok = |item: &Indexed| {
      let slack =
        DURATION_SLACK_SECONDS.max(item.seconds.max(entry.seconds) * DURATION_SLACK_PERCENT / 100);
      entry.seconds == 0 || item.seconds.abs_diff(entry.seconds) <= slack
    };
    // Two copies of one song from two people's folders: one tag may name a featured artist the
    // other leaves out ("A" and "A, B"), so in these tiers the artists only have to share a name,
    // and the title has to be the song's own (not only the "<artist> - <title>" form).
    let shares =
      |at: usize, item: &Indexed| titled.contains(&at) && artists_overlap(&item.artist, &artist);
    type Tier<'t> = Box<dyn Fn(usize, &Indexed) -> bool + 't>;
    let mut tiers: Vec<Tier<'_>> = Vec::new();
    if !album.is_empty() {
      tiers.push(Box::new(|_, item| {
        item.artist == artist && item.album == album
      }));
      tiers.push(Box::new(|at, item| shares(at, item) && item.album == album));
    }
    tiers.push(Box::new(|_, item| {
      item.artist == artist && duration_ok(item)
    }));
    tiers.push(Box::new(|at, item| shares(at, item) && duration_ok(item)));
    // An untagged copy named "<artist> - <title>".
    if let Some(named) = &named {
      tiers.push(Box::new(move |_, item| {
        item.artist.is_empty() && &item.title == named && duration_ok(item)
      }));
    }
    if artist.is_empty() {
      tiers.push(Box::new(|_, item| duration_ok(item)));
    }
    if entry.seconds == 0 {
      tiers.push(Box::new(|_, _| true));
    }
    for tier in tiers {
      let found: Vec<usize> = hits
        .iter()
        .copied()
        .filter(|&at| tier(at, &self.items[at]))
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
          if copies {
            return Some(*first);
          }
          let title = normalise(&entry.title);
          let named =
            |item: &Indexed| item.title == title && item.artist == artist && item.album == album;
          let same = !album.is_empty() && found.iter().all(|&at| named(&self.items[at]));
          return self.ranked(&found, entry.seconds, same);
        }
      }
    }
    None
  }

  /// The one of `found` whose length is clearly closest to `seconds`, or none; with `same` (they
  /// are copies of one song) the closest or first in any case (see [`Self::find`]).
  fn ranked(&self, found: &[usize], seconds: u64, same: bool) -> Option<usize> {
    if seconds == 0 {
      return found.first().copied().filter(|_| same);
    }
    let low = seconds * (100 - ENTRY_TOO_LONG_PERCENT) / 100;
    let distance = |at: usize| {
      let own = self.items[at].seconds;
      if own > seconds {
        own - seconds
      } else {
        low.saturating_sub(own)
      }
    };
    let mut ranked: Vec<(u64, usize)> = found.iter().map(|&at| (distance(at), at)).collect();
    ranked.sort_unstable();
    match ranked.as_slice() {
      [(best, at), (next, _), ..] if same || next.abs_diff(*best) > CLEAR_MARGIN_SECONDS => {
        Some(*at)
      }
      _ => None,
    }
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
  fn equal_tags_match_whatever_the_length_says() {
    let a = artists(&["X"]);
    let files = [file("Song", &a, "Album", 280_200)];
    // Spotify's own app stored 287 s for a 280.2 s file.
    assert_eq!(
      find_match(&entry("X", "Album", "Song", 287), &files),
      Some(0)
    );
    assert_eq!(
      find_match(&entry("X", "Album", "Song", 900), &files),
      Some(0),
      "three equal tags name the song even far off"
    );
  }

  #[test]
  fn an_empty_album_on_both_sides_is_no_evidence() {
    let a = artists(&["X"]);
    let files = [file("Song", &a, "", 200_000)];
    assert_eq!(find_match(&entry("X", "", "Song", 204), &files), Some(0));
    assert_eq!(
      find_match(&entry("X", "", "Song", 260), &files),
      None,
      "the length guards it like any weak match"
    );
  }

  #[test]
  fn title_and_artist_with_another_album_need_a_near_length() {
    let a = artists(&["X"]);
    let files = [file("Song", &a, "Album", 200_000)];
    assert_eq!(
      find_match(&entry("X", "Other", "Song", 204), &files),
      Some(0)
    );
    assert_eq!(
      find_match(&entry("X", "Other", "Song", 196), &files),
      Some(0)
    );
    assert_eq!(find_match(&entry("X", "Other", "Song", 260), &files), None);
    assert_eq!(
      find_match(&entry("X", "Other", "Song", 0), &files),
      Some(0),
      "an unknown length is not a guard"
    );
  }

  #[test]
  fn a_copy_that_names_one_more_artist_matches_by_title_album_and_a_shared_artist() {
    // Two people's copies of one song: one tag names the featured artist, the other does not,
    // and their lengths (bitrate estimates) are far apart.
    let host = artists(&["Lil Peep"]);
    let files = [file("2008", &host, "2008", 104_000)];
    assert_eq!(
      find_match(&entry("Lil Peep, Lil Tracy", "2008", "2008", 160), &files),
      Some(0)
    );
    let other = artists(&["Somebody Else"]);
    let files = [file("2008", &other, "2008", 104_000)];
    assert_eq!(
      find_match(&entry("Lil Peep", "2008", "2008", 104), &files),
      None,
      "no shared artist: another song of that name"
    );
  }

  #[test]
  fn a_shared_artist_without_the_album_still_needs_a_near_length() {
    let host = artists(&["Lil Peep", "Lil Tracy"]);
    let files = [file("Song", &host, "Mixtape", 200_000)];
    assert_eq!(
      find_match(&entry("Lil Peep", "Single", "Song", 205), &files),
      Some(0)
    );
    assert_eq!(
      find_match(&entry("Lil Peep", "Single", "Song", 300), &files),
      None,
      "a far length with another album is another recording"
    );
  }

  #[test]
  fn an_untagged_copy_named_artist_dash_title_matches_a_tagged_one_both_ways() {
    let none: Vec<String> = Vec::new();
    let untagged = [Candidate {
      title: "Lil Peep - 2008",
      artists: &none,
      album: "",
      duration_ms: 104_000,
      file_name: "Lil Peep - 2008.mp3",
    }];
    assert_eq!(
      find_match(&entry("Lil Peep", "2008", "2008", 105), &untagged),
      Some(0),
      "a tagged entry finds the untagged file"
    );
    assert_eq!(
      find_match(&entry("Lil Peep", "2008", "2008", 200), &untagged),
      None,
      "the length still guards the file-name form"
    );
    let a = artists(&["Lil Peep"]);
    let tagged = [file("2008", &a, "2008", 104_000)];
    assert_eq!(
      find_match(&entry("", "", "Lil Peep - 2008", 104), &tagged),
      Some(0),
      "an untagged entry finds the tagged file"
    );
  }

  #[test]
  fn the_slack_is_five_percent_for_long_songs() {
    let a = artists(&["X"]);
    let files = [file("Long", &a, "Album", 600_000)];
    assert_eq!(find_match(&entry("X", "", "Long", 628), &files), Some(0));
    assert_eq!(find_match(&entry("X", "", "Long", 640), &files), None);
  }

  #[test]
  fn a_studio_and_a_live_version_are_told_apart_by_length() {
    let a = artists(&["X"]);
    let files = [
      file("Song", &a, "Live Night", 262_000),
      file("Song", &a, "Studio Disc", 200_000),
    ];
    // The entry is 2.4 % too long for the studio file and names an album neither file has.
    assert_eq!(
      find_match(&entry("X", "Best Of", "Song", 205), &files),
      Some(1)
    );
    assert_eq!(
      find_match(&entry("X", "Best Of", "Song", 268), &files),
      Some(0)
    );
    assert_eq!(
      find_match(&entry("X", "Studio Disc", "Song", 999), &files),
      Some(1),
      "an equal album decides at once"
    );
  }

  #[test]
  fn two_equally_close_different_songs_give_none() {
    let a = artists(&["X"]);
    let files = [
      file("Song", &a, "One", 200_000),
      file("Song", &a, "Two", 201_000),
    ];
    assert_eq!(
      find_match(&entry("X", "Best Of", "Song", 201), &files),
      None
    );
    assert_eq!(find_match(&entry("X", "Best Of", "Song", 0), &files), None);
  }

  #[test]
  fn an_entry_without_an_artist_uses_the_same_slack_and_stays_ambiguous() {
    let a = artists(&["X"]);
    let b = artists(&["Y"]);
    let one = [file("Song", &a, "Album", 200_000)];
    assert_eq!(find_match(&entry("", "", "Song", 207), &one), Some(0));
    assert_eq!(find_match(&entry("", "", "Song", 230), &one), None);
    let two = [
      file("Song", &a, "Album", 200_000),
      file("Song", &b, "Album", 201_000),
    ];
    assert_eq!(find_match(&entry("", "", "Song", 202), &two), None);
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
  fn an_mp3_and_a_flac_with_the_entrys_own_tags_give_the_closer_one_and_never_none() {
    let a = artists(&["X"]);
    let files = [
      file("Song", &a, "Album", 202_000),
      file("Song", &a, "Album", 201_000),
    ];
    let find = |seconds| find_match(&entry("X", "Album", "Song", seconds), &files);
    assert_eq!(find(201), Some(1));
    assert_eq!(find(202), Some(0), "both fit: the first");
    assert_eq!(find(0), Some(0));
    // Without the album the lengths still have to settle it.
    assert_eq!(find_match(&entry("X", "Other", "Song", 201), &files), None);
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
