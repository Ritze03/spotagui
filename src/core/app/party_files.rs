//! Song files in a party. Why, in the user's words: "if one client wants to play a local file, it
//! should then check the same way we check playlists with local files if the other user has the
//! same local file as well." A song file goes out only as its tags (`spotify:local:...`, the form
//! a Spotify playlist holds it in); every member matches the tags to its own music folder with the
//! matcher the playlists' local rows use, and plays its own copy. A path never leaves.

use super::*;
use std::collections::HashMap;

/// How long the host's note about a song it skipped rides on its states.
const NOTE_KEPT: Duration = Duration::from_secs(10);

/// Finds this member's file for an entry.
pub(crate) type FileOf = std::sync::Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// What the window's music folder answers, set by the runtime (`runtime/egui.rs`).
#[derive(Default)]
pub(crate) struct PartyFiles {
  /// The file of an entry, by the playlists' matcher ("Use local files" and "Play local songs"
  /// applied): `None` when this member has no such song.
  file_of: Option<FileOf>,
  /// The entry of each file of the music folder.
  entries: std::sync::Arc<HashMap<String, String>>,
}

impl App {
  /// The runtime's matcher and the entries of the music folder's songs changed.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub fn set_party_files(&mut self, file_of: FileOf, songs: &[TrackInfo]) {
    let entries = songs
      .iter()
      .filter_map(|song| Some((song.uri.clone()?, entry_of_track(song)?)))
      .collect();
    self.party_files = PartyFiles {
      file_of: Some(file_of),
      entries: std::sync::Arc::new(entries),
    };
  }

  /// This member's file for the entry `entry`, if it has the song.
  pub(crate) fn party_file_of(&self, entry: &str) -> Option<String> {
    self.party_files.file_of.as_ref()?(entry)
  }

  /// The entry other members know a `file:` uri by; other uris are returned as they are.
  pub(crate) fn party_entry_of(&self, uri: &str) -> Option<String> {
    if !uri.starts_with("file:") {
      return Some(uri.to_string());
    }
    self.party_files.entries.get(uri).cloned()
  }

  /// The entry of the song file that plays here, from the folder's list or its own tags.
  pub(super) fn party_playing_entry(&self, file: &str) -> Option<String> {
    if let Some(entry) = self.party_files.entries.get(file) {
      return Some(entry.clone());
    }
    let snapshot = crate::infra::media_metadata::current_playback_snapshot(self)?;
    let metadata = &snapshot.metadata;
    (!metadata.title.is_empty()).then(|| {
      crate::core::local_entry::build_uri(
        &crate::core::local_entry::join_artists(&metadata.artists),
        &metadata.album,
        &metadata.title,
        u64::from(metadata.duration_ms),
      )
    })
  }

  /// The entry of a queued track (a file by its tags).
  pub(super) fn party_entry_of_track(&self, track: &TrackInfo) -> Option<String> {
    let uri = track.uri.as_deref()?;
    self.party_entry_of(uri).or_else(|| entry_of_track(track))
  }

  /// Whether the host answers guests' commands: not while another player of ours that guests
  /// cannot follow owns the sound (the own queue's slot, a stream), but while a song file plays.
  pub(crate) fn party_host_takes_commands(&self) -> bool {
    !self.party_host_cannot_share()
      && (!self.party_yields_to_local_playback()
        || self
          .party_now()
          .uri
          .is_some_and(|uri| uri.starts_with("file:")))
  }

  /// Tests: the bench plays a song file (`None`: it stopped). The bench models no decoded player.
  #[cfg(test)]
  pub(crate) fn party_play_file_for_test(&mut self, now: Option<super::party::PartyNow>) {
    self.party_seek.file_for_test = now;
  }

  /// A guest lacks the host's song file `entry`: its player is silent for the song and it says
  /// once which song it is. Why not a Spotify song of the same name: it may be another recording.
  pub(crate) fn party_lacks(&mut self, entry: &str) {
    self.party_seek.list.heard = Some(entry.to_string());
    self.party_seek.last_host = None;
    if self.party_seek.lacked.as_deref() == Some(entry) {
      return;
    }
    self.party_seek.lacked = Some(entry.to_string());
    log::info!("[party] guest has no file for the host's song {entry}");
    if crate::core::plugin_api::playback_state(self).is_some_and(|p| p.is_playing) {
      self.dispatch(IoEvent::PausePlayback);
    }
    let (title, artist) = names_of(entry);
    self.set_status_message(
      format!("You don't have '{title}' by {artist}. You're back with the next song."),
      8,
    );
  }

  /// The host plays a song again that this guest has.
  pub(crate) fn party_has_song(&mut self) {
    self.party_seek.lacked = None;
  }

  /// The host skips a guest's song file it does not have, and says so to everyone.
  pub(super) fn party_host_lacks(&mut self, entry: &str) {
    let (title, artist) = names_of(entry);
    let note = format!("The host doesn't have '{title}' by {artist}, so it was skipped");
    log::info!("[party] host has no file for a guest's song {entry}");
    self.party_host_says(note);
  }

  /// Something about a guest's request that everyone should read.
  pub(super) fn party_host_says(&mut self, note: String) {
    self.party_seek.list.note = Some((clean_text(&note), Instant::now()));
    self.set_status_message(note, 6);
  }

  /// The host's note while it is fresh.
  pub(super) fn party_note(&self) -> Option<String> {
    let (note, at) = self.party_seek.list.note.as_ref()?;
    (at.elapsed() < NOTE_KEPT).then(|| note.clone())
  }

  /// A guest heard the host's note: it says it once.
  pub(crate) fn party_hear_note(&mut self, note: Option<&str>) {
    let note = note.map(clean_text).filter(|note| !note.is_empty());
    if note.is_some() && note != self.party_seek.heard_note {
      self.set_status_message(note.clone().unwrap_or_default(), 6);
    }
    self.party_seek.heard_note = note;
  }
}

/// A song file's entry from its tags.
fn entry_of_track(track: &TrackInfo) -> Option<String> {
  let uri = track.uri.as_deref()?;
  if !uri.starts_with("file:") {
    return None;
  }
  Some(crate::core::local_entry::build_uri(
    &crate::core::local_entry::join_artists(&track.artists),
    &track.album,
    &track.name,
    track.duration_ms,
  ))
}

/// The title and artist an entry names, cleaned for a message.
fn names_of(entry: &str) -> (String, String) {
  let tags = crate::core::local_entry::parse_uri(entry);
  let title = tags
    .as_ref()
    .map_or_else(String::new, |t| clean_text(&t.title));
  let artist = tags
    .as_ref()
    .map_or_else(String::new, |t| clean_text(&t.artist));
  (title, artist)
}
