//! The pure rules of what a listening party shares about its list: which part of a list goes over
//! the wire, what is taken from other people, and how a guest keeps its player's next song equal
//! to the host's. See `superdoc/features/pages/party-sync.md`.

/// How many upcoming songs the host sends.
pub(crate) const NEXT_MAX: usize = 20;
/// How many songs of a list a guest's pick carries.
pub(crate) const LIST_MAX: usize = 100;
/// How many of them come before the picked song (so Previous works at the host).
const LIST_BEFORE: usize = 10;
/// The longest uri taken in or sent.
const URI_MAX: usize = 300;
/// The same for a song file's tags. Why longer: they are percent-encoded, a Japanese letter takes
/// nine characters, so an ordinary song was over the common limit and nobody was told. Three of
/// this length (a pick, its list, the song it was made at) still fit in one message.
const LOCAL_URI_MAX: usize = 1000;
/// How long the songs of one add to the host's queue may be together.
const QUEUE_ADD_MAX: usize = 3000;
/// A Spotify id's length.
const ID_LEN: usize = 22;

/// A song as it goes over the wire: a track by its bare id, an episode or a song file's tags
/// (`spotify:local:...`) by the uri. `None` for anything else, above all a `file:` uri: a path
/// never leaves this machine.
pub(crate) fn wire_uri(uri: &str) -> Option<String> {
  let uri = read_uri(uri)?;
  Some(match uri.strip_prefix("spotify:track:") {
    Some(id) => id.to_string(),
    None => uri,
  })
}

/// A song another person sent, as a canonical uri, or `None` when it is not one.
pub(crate) fn read_uri(text: &str) -> Option<String> {
  use rspotify::prelude::Id;
  let local = crate::core::local_entry::is_local_uri(text);
  let max = if local { LOCAL_URI_MAX } else { URI_MAX };
  if text.len() > max || text.chars().any(char::is_control) {
    return None;
  }
  if local {
    return crate::core::local_entry::parse_uri(text).map(|_| text.to_string());
  }
  let uri = crate::infra::network::ids::playable_id(text)?.uri();
  (uri.rsplit(':').next()?.len() == ID_LEN).then_some(uri)
}

/// [`read_uri`] for a list, at most `max` of it; a broken entry is left out.
pub(crate) fn read_list(list: &[String], max: usize) -> Vec<String> {
  list
    .iter()
    .take(max)
    .filter_map(|uri| read_uri(uri))
    .collect()
}

/// The songs of `list` one request can carry: the relay drops a longer message without a word.
pub(crate) fn queue_add(list: impl Iterator<Item = String>) -> Vec<String> {
  let mut length = 0;
  list
    .take(LIST_MAX)
    .take_while(|uri| {
      length += uri.len() + 3;
      length <= QUEUE_ADD_MAX
    })
    .collect()
}

/// Under repeat one the song's end is next to its start: where the host is in the song, or `None`
/// when a guest at `current_ms` is within `near_ms` of it around the loop.
pub(crate) fn place_in_loop(
  host_ms: u64,
  current_ms: u64,
  length_ms: u64,
  near_ms: u64,
) -> Option<u64> {
  let host_ms = host_ms % length_ms.max(1);
  let apart = host_ms.abs_diff(current_ms % length_ms.max(1));
  (apart.min(length_ms.saturating_sub(apart)) > near_ms).then_some(host_ms)
}

/// Whether Spotify's player can play it (a song file is played by the app itself).
pub(crate) fn is_spotify(uri: &str) -> bool {
  uri.starts_with("spotify:track:") || uri.starts_with("spotify:episode:")
}

/// The part of `list` a pick of its song `at` carries, and the song's place in it: the songs
/// around it in order, or with the room's shuffle on the song and a random draw of the others
/// (a long playlist would else only ever shuffle its 100 songs around the pick). `below(n)`
/// draws a number under `n`.
pub(crate) fn pick_window(
  list: &[String],
  at: usize,
  shuffled: bool,
  mut below: impl FnMut(usize) -> usize,
) -> (Vec<String>, usize) {
  if list.is_empty() {
    return (Vec::new(), 0);
  }
  let at = at.min(list.len() - 1);
  if list.len() <= LIST_MAX {
    return (list.to_vec(), at);
  }
  if shuffled {
    let mut others: Vec<usize> = (0..list.len()).filter(|i| *i != at).collect();
    let mut window = vec![list[at].clone()];
    for drawn in 0..LIST_MAX - 1 {
      let other = drawn + below(others.len() - drawn);
      others.swap(drawn, other);
      window.push(list[others[drawn]].clone());
    }
    return (window, 0);
  }
  let start = at.saturating_sub(LIST_BEFORE);
  let end = (start + LIST_MAX).min(list.len());
  (list[start..end].to_vec(), at - start)
}

/// What a guest's player was given and will play next, so that its next song can be kept equal
/// to the host's without a restart of the playing one. Why: the host's list is 20 songs long and
/// moves, and loading it again would interrupt the song. Instead the one song that differs goes
/// into Spotify's queue, which plays before the loaded list goes on.
#[derive(Debug, Default)]
pub(crate) struct Loaded {
  list: Vec<String>,
  at: usize,
  pushed: Option<String>,
  /// The host's song seen last.
  on: Option<String>,
}

impl Loaded {
  pub(crate) fn start(list: Vec<String>) -> Self {
    Self {
      on: list.first().cloned(),
      list,
      at: 0,
      pushed: None,
    }
  }

  /// What the player goes to by itself when its song ends.
  pub(crate) fn next(&self) -> Option<&str> {
    self
      .pushed
      .as_ref()
      .or_else(|| self.list.get(self.at + 1))
      .map(String::as_str)
  }

  /// The song handed to Spotify's queue that has not played yet.
  pub(crate) fn pushed(&self) -> Option<&str> {
    self.pushed.as_deref()
  }

  /// The player is on the host's song `uri`.
  pub(crate) fn playing(&mut self, uri: &str) {
    if self.on.as_deref() == Some(uri) {
      return;
    }
    self.on = Some(uri.to_string());
    if self.pushed.as_deref() == Some(uri) {
      self.pushed = None;
    } else if let Some(ahead) = self.list.iter().skip(self.at + 1).position(|u| u == uri) {
      self.at += 1 + ahead;
    }
  }

  /// What Spotify's queue has to hold so that `next` plays next: `None` when nothing has to
  /// change, an empty list to take the last one out. Nothing can be done about a list that goes
  /// on where the host's ends, or with a song Spotify's player cannot play: the host's next
  /// state corrects that.
  pub(crate) fn correct(&mut self, next: Option<&str>) -> Option<Vec<String>> {
    let next = next.filter(|uri| is_spotify(uri));
    if self.next() == next {
      return None;
    }
    let loaded = self.list.get(self.at + 1).map(String::as_str);
    let push = next.filter(|_| next != loaded).map(str::to_owned);
    if push.is_none() && self.pushed.is_none() {
      return None;
    }
    self.pushed = push.clone();
    Some(push.into_iter().collect())
  }
}

/// The most songs the host's queue takes from guests (its own songs count too).
pub(crate) const GUEST_QUEUE_MAX: usize = 200;
/// Requests a member may send in [`RATE_WINDOW`]; seeks are counted apart.
const RATE_MAX: usize = 10;
const SEEK_RATE_MAX: usize = 30;
/// How many members' worth of requests all guests together may send. Why: the limit per member
/// goes by name, and a guest can take a new name at the relay whenever it likes.
const ROOM_RATE: usize = 3;
const RATE_WINDOW: std::time::Duration = std::time::Duration::from_secs(5);
/// A skip for a song that changed this recently is late (another member's skip moved it).
const SKIP_LATE: std::time::Duration = std::time::Duration::from_secs(5);

/// How many requests each member sent lately.
#[derive(Debug, Default)]
pub(crate) struct Limiter {
  sent: std::collections::HashMap<(String, bool), std::collections::VecDeque<std::time::Instant>>,
  /// Everyone's together: requests, and seeks.
  room: [std::collections::VecDeque<std::time::Instant>; 2],
}

impl Limiter {
  pub(crate) fn admit(&mut self, member: &str, seek: bool, now: std::time::Instant) -> bool {
    let old = |at: &std::time::Instant| now.saturating_duration_since(*at) >= RATE_WINDOW;
    let max = if seek { SEEK_RATE_MAX } else { RATE_MAX };
    let room = &mut self.room[usize::from(seek)];
    while room.front().is_some_and(old) {
      room.pop_front();
    }
    if room.len() >= max * ROOM_RATE {
      return false;
    }
    if self.sent.len() > 64 {
      self
        .sent
        .retain(|_, sent| sent.back().is_some_and(|at| !old(at)));
    }
    let sent = self.sent.entry((member.to_string(), seek)).or_default();
    while sent.front().is_some_and(old) {
      sent.pop_front();
    }
    if sent.len() >= max {
      return false;
    }
    sent.push_back(now);
    room.push_back(now);
    true
  }
}

/// The host's memory for skips: when its song last changed, and the last skip that counted (who,
/// for which song, when).
#[derive(Debug, Default)]
pub(crate) struct Skip {
  song: Option<(String, std::time::Instant)>,
  last: Option<(String, Option<String>, std::time::Instant)>,
}

impl Skip {
  pub(crate) fn song_is(&mut self, uri: Option<&str>, now: std::time::Instant) {
    if self.song.as_ref().map(|(song, _)| song.as_str()) != uri {
      self.song = uri.map(|uri| (uri.to_string(), now));
    }
  }

  /// Whether a skip of `member` for the song `seen` counts while `now_song` plays. Quick presses
  /// of one member all count; a second member's skip for a song someone skipped a moment ago
  /// does not, nor one for a song that just changed (an older guest says no song: it counts
  /// unless the same song was just skipped).
  pub(crate) fn counts(
    &mut self,
    member: &str,
    seen: Option<&str>,
    now_song: Option<&str>,
    now: std::time::Instant,
  ) -> bool {
    self.song_is(now_song, now);
    let recent = |at: std::time::Instant| now.saturating_duration_since(at) < SKIP_LATE;
    let meant = seen.or(now_song).map(str::to_owned);
    let counts = match &self.last {
      Some((last, _, at)) if last == member && recent(*at) => true,
      Some((_, song, at)) if recent(*at) && *song == meant => false,
      _ => match seen {
        None => true,
        Some(seen) if Some(seen) == now_song => true,
        Some(_) => !self.song.as_ref().is_some_and(|(_, at)| recent(*at)),
      },
    };
    if counts {
      self.last = Some((member.to_string(), meant, now));
    }
    counts
  }
}

/// The longest picture address taken in or sent.
pub(crate) const PIC_MAX: usize = 300;
/// The longest display name a member shares (the window's own limit for a typed one).
pub(crate) const NAME_MAX: usize = 32;

/// Whether `host` serves Spotify profile pictures: the image domains of Spotify itself
/// (`scdn.co`, `spotifycdn.com`: any subdomain, never the bare name or a longer one such as
/// `i.scdn.co.evil.example`) and the two hosts of a Facebook-linked profile picture. Why a fixed
/// list: the address comes from another member, and the window fetches it.
pub(crate) fn is_profile_host(host: &str) -> bool {
  let under = |domain: &str| {
    host
      .strip_suffix(domain)
      .is_some_and(|rest| rest.len() > 1 && rest.ends_with('.'))
  };
  under("scdn.co")
    || under("spotifycdn.com")
    || host == "platform-lookaside.fbsbx.com"
    || under("fbcdn.net")
}

/// A picture address another member sent, or `None` when it is not one this app may fetch:
/// `https`, no login, the default port, a [`is_profile_host`] host, at most [`PIC_MAX`]
/// characters and no control character or space (the URL parser would quietly strip them).
pub(crate) fn read_pic(text: &str) -> Option<String> {
  if text.len() > PIC_MAX || text.chars().any(|c| c.is_control() || c.is_whitespace()) {
    return None;
  }
  let url = url::Url::parse(text).ok()?;
  let ok = url.scheme() == "https"
    && url.port().is_none()
    && url.username().is_empty()
    && url.password().is_none()
    && url.host_str().is_some_and(is_profile_host);
  ok.then(|| text.to_string())
}

/// The name an account may share: its Spotify display name, unless Spotify has none and the
/// answer is only the account id (the id is a login name that other people must not get). Blank
/// and over-long names are cut as a typed one is.
pub(crate) fn shareable_name(display_name: Option<&str>, account_id: &str) -> Option<String> {
  let name: String = display_name?
    .chars()
    .filter(|c| !c.is_control())
    .take(NAME_MAX)
    .collect();
  let name = name.trim();
  (!name.is_empty() && name != account_id.trim()).then(|| name.to_string())
}

#[cfg(test)]
mod tests {
  use super::*;

  fn id(n: usize) -> String {
    format!("{n:0>22}")
  }

  fn uri(n: usize) -> String {
    format!("spotify:track:{}", id(n))
  }

  fn uris(range: std::ops::Range<usize>) -> Vec<String> {
    range.map(uri).collect()
  }

  #[test]
  fn only_songs_go_over_the_wire_and_never_a_path() {
    assert_eq!(wire_uri(&uri(7)), Some(id(7)));
    let episode = format!("spotify:episode:{}", id(7));
    assert_eq!(wire_uri(&episode), Some(episode.clone()));
    let local = "spotify:local:Band:Record:Song:200";
    assert_eq!(wire_uri(local).as_deref(), Some(local));
    for private in [
      "file:///music/a.mp3",
      "spotify:playlist:0000000000000000000007",
      "radio:http://x",
      "",
    ] {
      assert_eq!(wire_uri(private), None, "{private}");
    }
  }

  #[test]
  fn a_uri_from_others_is_one_song_or_nothing() {
    assert_eq!(read_uri(&id(7)), Some(uri(7)));
    assert_eq!(read_uri(&uri(7)), Some(uri(7)));
    let long = format!("spotify:local:{}:b:c:1", "x".repeat(LOCAL_URI_MAX));
    for hostile in [
      "",
      "-",
      "abc",
      "../../etc",
      "spotify:local:a\n:b:c:1",
      &long,
    ] {
      assert_eq!(read_uri(hostile), None, "{hostile}");
    }
    let many: Vec<String> = (0..500).map(id).collect();
    assert_eq!(read_list(&many, NEXT_MAX).len(), NEXT_MAX);
  }

  #[test]
  fn a_pick_carries_the_songs_around_it() {
    let all = uris(0..500);
    let (list, at) = pick_window(&all, 250, false, |_| 0);
    assert_eq!((list.len(), at), (LIST_MAX, LIST_BEFORE));
    assert_eq!(list[at], uri(250));
    assert_eq!(list[at + 1], uri(251));
    let (list, at) = pick_window(&all, 3, false, |_| 0);
    assert_eq!((list[at].clone(), at), (uri(3), 3));
    let (list, at) = pick_window(&all, 499, false, |_| 0);
    assert_eq!(list[at], uri(499));
    let (list, at) = pick_window(&uris(0..5), 9, false, |_| 0);
    assert_eq!((list.len(), at), (5, 4));
    assert_eq!(pick_window(&[], 0, true, |_| 0), (Vec::new(), 0));
  }

  #[test]
  fn a_shuffled_pick_draws_from_the_whole_list_without_a_double() {
    let all = uris(0..500);
    let (list, at) = pick_window(&all, 250, true, |n| n - 1);
    assert_eq!((list[at].clone(), at, list.len()), (uri(250), 0, LIST_MAX));
    assert!(
      list.contains(&uri(499)),
      "songs far from the pick are drawn too"
    );
    let unique: std::collections::HashSet<_> = list.iter().collect();
    assert_eq!(unique.len(), list.len());
  }

  #[test]
  fn two_members_skipping_the_same_song_skip_one_song() {
    let t0 = std::time::Instant::now();
    let at = |s: u64| t0 + std::time::Duration::from_millis(s);
    let mut skip = Skip::default();
    skip.song_is(Some("a"), t0);
    assert!(skip.counts("Ana", Some("a"), Some("a"), at(10_000)));
    // Ben saw song a too, but it is b now: late.
    assert!(!skip.counts("Ben", Some("a"), Some("b"), at(10_300)));
    // Ana presses again on b before her screen shows it: hers count.
    assert!(skip.counts("Ana", Some("a"), Some("b"), at(10_600)));
    // Long after a change, a skip for an old song is a real one (a slow screen).
    skip.song_is(Some("c"), at(11_000));
    assert!(skip.counts("Ben", Some("x"), Some("c"), at(20_000)));
    // Two at once, before the host's player moved: one song.
    assert!(skip.counts("Ana", Some("c"), Some("c"), at(30_000)));
    assert!(!skip.counts("Ben", Some("c"), Some("c"), at(30_010)));
    // An older guest says nothing: it counts.
    assert!(skip.counts("Old", None, Some("d"), at(40_000)));
  }

  #[test]
  fn a_member_that_floods_the_host_is_held_back_and_seeks_count_apart() {
    let t0 = std::time::Instant::now();
    let mut limiter = Limiter::default();
    for _ in 0..RATE_MAX {
      assert!(limiter.admit("Ana", false, t0));
    }
    assert!(!limiter.admit("Ana", false, t0));
    assert!(limiter.admit("Ben", false, t0));
    assert!(limiter.admit("Ana", true, t0));
    assert!(limiter.admit("Ana", false, t0 + RATE_WINDOW));
  }

  #[test]
  fn a_guest_that_changes_its_name_does_not_get_past_the_limit_of_the_room() {
    let t0 = std::time::Instant::now();
    let mut limiter = Limiter::default();
    let admitted = (0..500)
      .filter(|n| limiter.admit(&format!("Guest {n}"), false, t0))
      .count();
    assert_eq!(admitted, RATE_MAX * ROOM_RATE);
    // Seeks have a room of their own, and the time passes for everyone.
    assert!(limiter.admit("Ana", true, t0));
    assert!(limiter.admit("Ana", false, t0 + RATE_WINDOW));
  }

  #[test]
  fn a_song_file_with_non_latin_tags_fits_and_one_add_stays_under_the_relays_limit() {
    let entry = crate::core::local_entry::build_uri(
      &"\u{4e00}".repeat(20),
      &"\u{4e00}".repeat(20),
      &"\u{4e00}".repeat(20),
      200_000,
    );
    assert!(entry.len() > URI_MAX);
    assert_eq!(wire_uri(&entry).as_deref(), Some(entry.as_str()));
    let sent = queue_add((0..100).map(|_| entry.clone()));
    assert!((4..8).contains(&sent.len()), "{}", sent.len());
    assert_eq!(queue_add((0..200).map(id)).len(), LIST_MAX);
  }

  #[test]
  fn places_on_both_sides_of_the_loop_are_near() {
    assert_eq!(place_in_loop(1_000, 179_000, 180_000, 3_000), None);
    assert_eq!(place_in_loop(179_000, 1_000, 180_000, 3_000), None);
    // The host's place is estimated past the end: it is at the start again.
    assert_eq!(place_in_loop(181_000, 500, 180_000, 3_000), None);
    assert_eq!(place_in_loop(181_000, 90_000, 180_000, 3_000), Some(1_000));
    assert_eq!(place_in_loop(5, 5, 0, 3_000), None);
  }

  #[test]
  fn a_players_next_song_is_corrected_through_the_queue_and_never_by_a_restart() {
    let mut loaded = Loaded::start(uris(0..4));
    assert_eq!(loaded.correct(Some(&uri(1))), None);
    // The host queued 9: it goes in front of the loaded list, once.
    assert_eq!(loaded.correct(Some(&uri(9))), Some(vec![uri(9)]));
    assert_eq!(loaded.correct(Some(&uri(9))), None);
    // ... and is taken out when the host removes it again.
    assert_eq!(loaded.correct(Some(&uri(1))), Some(Vec::new()));
    assert_eq!(loaded.correct(Some(&uri(9))), Some(vec![uri(9)]));
    loaded.playing(&uri(9));
    assert_eq!(loaded.next(), Some(uri(1).as_str()));
    loaded.playing(&uri(1));
    loaded.playing(&uri(1));
    assert_eq!(loaded.next(), Some(uri(2).as_str()));
    // Past the end of the loaded songs every next one is handed over.
    loaded.playing(&uri(3));
    assert_eq!(loaded.next(), None);
    assert_eq!(loaded.correct(Some(&uri(4))), Some(vec![uri(4)]));
    loaded.playing(&uri(4));
    assert_eq!(loaded.correct(Some(&uri(5))), Some(vec![uri(5)]));
    // The host's list ends, or goes on with a file: nothing for Spotify's player.
    assert_eq!(
      loaded.correct(Some("spotify:local:a:b:c:1")),
      Some(Vec::new())
    );
    assert_eq!(loaded.correct(None), None);
  }

  #[test]
  fn a_picture_from_a_spotify_image_host_is_taken() {
    for ok in [
      "https://i.scdn.co/image/ab6775700000ee85aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      "https://mosaic.scdn.co/640/ab67616d0000b273",
      "https://image-cdn-ak.spotifycdn.com/image/ab67",
      "https://platform-lookaside.fbsbx.com/platform/profilepic/?asid=1&height=300&width=300&ext=1&hash=x",
      "https://scontent-fra5-1.xx.fbcdn.net/v/t1.0-1/p200x200/x.jpg?_nc_cat=1",
    ] {
      assert_eq!(read_pic(ok).as_deref(), Some(ok), "{ok}");
    }
  }

  #[test]
  fn a_hostile_picture_address_is_dropped() {
    let long = format!("https://i.scdn.co/image/{}", "a".repeat(PIC_MAX));
    for bad in [
      "http://i.scdn.co/image/abc",
      "https://evil.example/image/abc",
      "https://i.scdn.co.evil.example/image/abc",
      "https://evil.example/i.scdn.co",
      "https://scdn.co/image/abc",
      "https://xscdn.co/image/abc",
      "https://notfbcdn.net/x",
      "https://fbsbx.com/x",
      "https://other.fbsbx.com/x",
      "https://i.scdn.co@evil.example/image/abc",
      "https://user:pw@i.scdn.co/image/abc",
      "https://i.scdn.co:8443/image/abc",
      "https://127.0.0.1/image/abc",
      "https://i.scdn.co/image/a\nb",
      "https://i.scdn.co/image/a\tb",
      "https://i.scdn.co/image/a b",
      "https://i.scdn.co/image/a\u{7}b",
      "file:///etc/passwd",
      "javascript:alert(1)",
      "spotify:track:abc",
      "",
      "https://",
      long.as_str(),
    ] {
      assert_eq!(read_pic(bad), None, "{bad:?}");
    }
  }

  #[test]
  fn a_display_name_is_shared_but_the_account_id_never_is() {
    assert_eq!(
      shareable_name(Some("Nia Okafor"), "31abc"),
      Some("Nia Okafor".into())
    );
    assert_eq!(
      shareable_name(Some("  Nia \n"), "31abc"),
      Some("Nia".into())
    );
    // Spotify answers the account id as the name when the profile has none.
    assert_eq!(shareable_name(Some("31abc"), "31abc"), None);
    assert_eq!(shareable_name(Some(" 31abc "), "31abc"), None);
    assert_eq!(shareable_name(None, "31abc"), None);
    assert_eq!(shareable_name(Some("   "), "31abc"), None);
    assert_eq!(
      shareable_name(Some(&"x".repeat(80)), "id").map(|n| n.len()),
      Some(NAME_MAX)
    );
  }
}
