//! The pure rules of what a listening party shares about its list: which part of a list goes over
//! the wire, what is taken from other people, and how a guest keeps its player's next song equal
//! to the host's. See `superdoc/features/pages/party-sync.md`.

/// How many upcoming songs the host sends.
pub(crate) const NEXT_MAX: usize = 20;
/// How many songs of a list a guest's pick carries.
pub(crate) const LIST_MAX: usize = 100;
/// How many of them come before the picked song (so Previous works at the host).
const LIST_BEFORE: usize = 10;
/// The longest uri taken in or sent: only a song file's tags can make one this long.
const URI_MAX: usize = 300;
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
  if text.len() > URI_MAX || text.chars().any(char::is_control) {
    return None;
  }
  if crate::core::local_entry::is_local_uri(text) {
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
    let long = format!("spotify:local:{}:b:c:1", "x".repeat(URI_MAX));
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
}
