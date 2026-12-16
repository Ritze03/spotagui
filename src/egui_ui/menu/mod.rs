//! The context menu of a track row, in Spotify's order: Add to playlist, Like, Play next, Add to
//! queue, the removals, then Go to artist, Go to album and Share. [`entries`] decides what the menu lists
//! for a row and where it is; [`run`] says what an entry sends. Both are plain functions, tested
//! without a window; `draw` paints the list with egui's own popup and submenu machinery.
//!
//! What has nothing behind it is not listed: Hide in this album, Exclude from your taste
//! profile, Start a Jam, Sleep timer, View credits, and Go to song radio (the engine can seed
//! radio from a track, but only the terminal frontend has a page that shows the result).

mod draw;

pub use draw::{
  is_open, keeps_open, note_added, playlist_row, popup_style, row as menu_row, show, Env,
  WIDTH as MENU_WIDTH,
};

use crate::core::action::Action;
use crate::core::plugin_api::{EpisodeInfo, TrackInfo};
use crate::egui_ui::link::{Call, Command};
use crate::egui_ui::model::{
  can_join_playlist, playlist_uri_of, Card, CardKind, LocalRow, TrackRow, LOCAL_COVER_PREFIX,
};
use crate::egui_ui::widgets::{middle_click_command, Icon};

/// What the menu is for: the row's item, and whether it is among the liked songs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Subject {
  /// What plays or queues: a Spotify uri, or the `file://` uri of a song file.
  pub uri: Option<String>,
  /// What a Spotify playlist takes for this song (`model::playlist_uri_of`, or the entry of a
  /// local row of a playlist): the one value the add, the removal and the copy send. `None` when
  /// no playlist can hold it. Never a `file://` uri.
  pub playlist_uri: Option<String>,
  pub title: String,
  /// The track itself; an episode has none.
  pub track: Option<TrackInfo>,
  pub liked: bool,
  /// Several selected rows, in list order: the menu is then for all of them (the fields above
  /// stay empty). See [`Subject::of_group`].
  pub group: Vec<Member>,
}

/// One row of a group the menu acts on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Member {
  pub subject: Subject,
  /// The row's position in its playlist, or in the queue.
  pub position: Option<usize>,
  /// A queue row the app queued itself (only those can be taken out).
  pub removable: bool,
}

impl Subject {
  /// The menu of several selected rows: [`entries`] lists what works on a list of tracks and
  /// [`run`] does it for each, in order.
  pub fn of_group(members: Vec<Member>) -> Subject {
    Subject {
      title: format!("{} tracks", members.len()),
      group: members,
      ..Subject::default()
    }
  }

  /// "5 tracks" for a group, nothing for one row.
  pub fn heading(&self) -> Option<String> {
    (self.group.len() > 1).then(|| self.title.clone())
  }

  /// A local row of a Spotify playlist: it plays and queues as its matched file (when there is
  /// one) and goes into playlists as its entry.
  pub fn of_local_row(track: &TrackInfo, local: &LocalRow) -> Subject {
    let mut shown = track.clone();
    if let Some(file) = &local.file {
      shown.uri = Some(file.clone());
      shown.image_url = local.cover.clone();
    }
    Subject {
      uri: local.file.clone(),
      playlist_uri: Some(local.uri.clone()),
      title: track.name.clone(),
      track: Some(shown),
      liked: false,
      group: Vec::new(),
    }
  }

  pub fn of_track(track: &TrackInfo, liked: bool) -> Subject {
    Subject {
      uri: track.uri.clone(),
      playlist_uri: playlist_uri_of(track),
      title: track.name.clone(),
      track: Some(track.clone()),
      liked,
      group: Vec::new(),
    }
  }

  /// A subject that is only a uri a playlist takes (a dragged row): the add is all it does.
  pub fn of_playlist_uri(uri: &str) -> Subject {
    Subject {
      playlist_uri: Some(uri.to_owned()),
      ..Subject::default()
    }
  }

  pub fn of_episode(episode: &EpisodeInfo) -> Subject {
    Subject {
      uri: episode.uri.clone(),
      playlist_uri: None,
      title: episode.name.clone(),
      track: None,
      liked: false,
      group: Vec::new(),
    }
  }

  /// A queue or history row: a track, or an episode when the row carries none.
  pub fn of_row(row: &TrackRow, liked: bool) -> Subject {
    Subject {
      uri: row.uri.clone(),
      playlist_uri: row.playlist_uri(),
      title: row.title.clone(),
      track: row.track.clone(),
      liked,
      group: Vec::new(),
    }
  }

  /// A Spotify track: it may be liked, show its details and be taken out of a Spotify playlist.
  fn is_spotify_track(&self) -> bool {
    self
      .uri
      .as_deref()
      .is_some_and(|uri| uri.starts_with("spotify:track:"))
  }

  /// The song may be added to a playlist: it has what a playlist takes (`model::playlist_uri_of`).
  fn can_join_playlist(&self) -> bool {
    self.playlist_uri.as_deref().is_some_and(can_join_playlist)
  }

  /// The song may be ADDED to a playlist: [`Subject::can_join_playlist`], and a local song only
  /// with "Allow adding local songs".
  fn can_add_to_playlist(&self) -> bool {
    self
      .playlist_uri
      .as_deref()
      .is_some_and(crate::egui_ui::model::can_add_to_playlist)
  }

  /// "New playlist with this song" can hold it: only a Spotify track. The engine builds the new
  /// playlist from bare track ids and would drop a local entry without a word, so a local song
  /// is not offered it.
  pub fn offers_new_playlist(&self) -> bool {
    self
      .playlist_uri
      .as_deref()
      .is_some_and(|uri| uri.starts_with("spotify:track:"))
  }

  /// The artists a page can be opened for: those that carry an id.
  fn artists(&self) -> Vec<Artist> {
    let Some(track) = &self.track else {
      return Vec::new();
    };
    track
      .artist_refs
      .iter()
      .filter_map(|artist| {
        Some(Artist {
          id: artist.id.clone().filter(|id| !id.is_empty())?,
          name: artist.name.clone(),
        })
      })
      .collect()
  }

  /// The album's id and name, when the track knows its album.
  fn album(&self) -> Option<(String, String)> {
    let track = self.track.as_ref()?;
    let id = track.album_id.clone().filter(|id| !id.is_empty())?;
    Some((id, track.album.clone()))
  }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Artist {
  pub id: String,
  pub name: String,
}

/// Where the row is listed.
#[derive(Debug, Clone, PartialEq)]
pub enum Place {
  /// A playlist's page: its URI, whether its tracks may be removed, and the row's position in it.
  Playlist {
    uri: String,
    editable: bool,
    position: Option<usize>,
  },
  /// An album's page, by its id.
  Album(String),
  Liked,
  /// The Local files page.
  Local,
  /// An artist's page (the top tracks).
  Artist,
  /// A show's page.
  Show,
  /// The queue: the row's position, and whether the app queued it (only those can be removed).
  Queue {
    position: usize,
    removable: bool,
  },
  History,
  /// A search result.
  Search,
  /// The playing track's own cover or title (no list around it).
  Playing,
}

/// One line of the menu.
#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
  /// A submenu of the playlists the track may go to.
  AddToPlaylist,
  Like {
    liked: bool,
  },
  /// The own queue's front: the track plays right after the current one.
  PlayNext,
  AddToQueue,
  RemoveFromPlaylist,
  RemoveFromQueue,
  /// One artist is a plain line, several a submenu.
  GoToArtist(Vec<Artist>),
  GoToAlbum {
    id: String,
    title: String,
  },
  /// Opens the Track info dialog.
  TrackInfo,
  /// The track's cover, shown big.
  ShowCover {
    url: String,
    title: String,
  },
  /// A submenu holding "Copy song link" (or episode); the link it copies.
  Share {
    url: String,
    what: &'static str,
  },
}

impl Entry {
  pub fn label(&self) -> &'static str {
    match self {
      Entry::AddToPlaylist => "Add to playlist",
      Entry::Like { liked: false } => "Add to Liked Songs",
      Entry::Like { liked: true } => "Remove from Liked Songs",
      Entry::PlayNext => "Play next",
      Entry::AddToQueue => "Add to queue",
      Entry::RemoveFromPlaylist => "Remove from this playlist",
      Entry::RemoveFromQueue => "Remove from queue",
      Entry::GoToArtist(_) => "Go to artist",
      Entry::GoToAlbum { .. } => "Go to album",
      Entry::TrackInfo => "Track info",
      Entry::ShowCover { .. } => "Show cover",
      Entry::Share { .. } => "Share",
    }
  }

  pub fn icon(&self) -> Icon {
    match self {
      Entry::AddToPlaylist => Icon::Plus,
      Entry::Like { liked: false } => Icon::Heart,
      Entry::Like { liked: true } => Icon::HeartFilled,
      Entry::PlayNext => Icon::Next,
      Entry::AddToQueue => Icon::AddToQueue,
      Entry::RemoveFromPlaylist => Icon::Minus,
      Entry::RemoveFromQueue => Icon::Close,
      Entry::GoToArtist(_) => Icon::Users,
      Entry::GoToAlbum { .. } => Icon::Folder,
      Entry::TrackInfo => Icon::Help,
      Entry::ShowCover { .. } => Icon::Expand,
      Entry::Share { .. } => Icon::Share,
    }
  }

  /// The groups the menu's dividers separate: what changes the library, then where to go.
  pub fn group(&self) -> u8 {
    match self {
      Entry::GoToArtist(_)
      | Entry::GoToAlbum { .. }
      | Entry::TrackInfo
      | Entry::ShowCover { .. }
      | Entry::Share { .. } => 1,
      _ => 0,
    }
  }

  /// A line that opens a submenu instead of acting.
  pub fn has_submenu(&self) -> bool {
    match self {
      Entry::AddToPlaylist | Entry::Share { .. } => true,
      Entry::GoToArtist(artists) => artists.len() > 1,
      _ => false,
    }
  }
}

/// The link Spotify gives for a track or an episode; none for a local file or another source.
pub fn share_link(uri: &str) -> Option<(String, &'static str)> {
  let mut parts = uri.split(':');
  let (kind, what) = match (parts.next()?, parts.next()?) {
    ("spotify", "track") => ("track", "song"),
    ("spotify", "episode") => ("episode", "episode"),
    _ => return None,
  };
  let id = parts.next()?;
  let valid =
    !id.is_empty() && parts.next().is_none() && id.chars().all(|c| c.is_ascii_alphanumeric());
  valid.then(|| (format!("https://open.spotify.com/{kind}/{id}"), what))
}

/// The lines the menu lists for `subject` at `place`, in Spotify's order.
pub fn entries(subject: &Subject, place: &Place) -> Vec<Entry> {
  if !subject.group.is_empty() {
    return group_entries(&subject.group, place);
  }
  let mut list = Vec::new();
  let track = subject.is_spotify_track();
  if subject.can_add_to_playlist() {
    list.push(Entry::AddToPlaylist);
  }
  if track {
    list.push(Entry::Like {
      liked: subject.liked,
    });
  }
  // Not on the playing track's own menu: it is the one playing, there is no "next" for it.
  if subject.track.is_some() && subject.uri.is_some() && *place != Place::Playing {
    list.push(Entry::PlayNext);
  }
  if subject.uri.is_some() {
    list.push(Entry::AddToQueue);
  }
  if subject.can_join_playlist()
    && matches!(
      place,
      Place::Playlist {
        editable: true,
        position: Some(_),
        ..
      }
    )
  {
    list.push(Entry::RemoveFromPlaylist);
  }
  if matches!(
    place,
    Place::Queue {
      removable: true,
      ..
    }
  ) && subject.uri.is_some()
  {
    list.push(Entry::RemoveFromQueue);
  }
  let artists = subject.artists();
  if !artists.is_empty() {
    list.push(Entry::GoToArtist(artists));
  }
  if let Some((id, title)) = subject.album() {
    // On the album's own page there is nowhere to go.
    if !matches!(place, Place::Album(own) if *own == id) {
      list.push(Entry::GoToAlbum { id, title });
    }
  }
  if track {
    list.push(Entry::TrackInfo);
  }
  if let Some(url) = subject
    .track
    .as_ref()
    .and_then(|track| track.image_url.clone())
    // A local song's picture is read from its file, if it has one: a miss would show nothing.
    .filter(|url| !url.is_empty() && !url.starts_with(LOCAL_COVER_PREFIX))
  {
    list.push(Entry::ShowCover {
      url,
      title: subject.title.clone(),
    });
  }
  if let Some((url, what)) = subject.uri.as_deref().and_then(share_link) {
    list.push(Entry::Share { url, what });
  }
  list
}

/// The lines for several rows: only what works on a list. Going to an artist or album, the
/// cover and the share link are about one track and are not listed.
fn group_entries(members: &[Member], place: &Place) -> Vec<Entry> {
  let spotify: Vec<&Member> = members
    .iter()
    .filter(|member| member.subject.is_spotify_track())
    .collect();
  let mut list = Vec::new();
  if members
    .iter()
    .any(|member| member.subject.can_add_to_playlist())
  {
    list.push(Entry::AddToPlaylist);
  }
  if !spotify.is_empty() {
    list.push(Entry::Like {
      liked: spotify.iter().all(|member| member.subject.liked),
    });
  }
  if members
    .iter()
    .any(|member| queue_next_track(&member.subject).is_some())
  {
    list.push(Entry::PlayNext);
  }
  if members.iter().any(|member| member.subject.uri.is_some()) {
    list.push(Entry::AddToQueue);
  }
  if matches!(place, Place::Playlist { editable: true, .. })
    && members
      .iter()
      .any(|member| member.position.is_some() && member.subject.can_join_playlist())
  {
    list.push(Entry::RemoveFromPlaylist);
  }
  if matches!(place, Place::Queue { .. })
    && members
      .iter()
      .any(|member| member.removable && member.subject.uri.is_some())
  {
    list.push(Entry::RemoveFromQueue);
  }
  list
}

/// What the user chose.
#[derive(Debug, Clone, PartialEq)]
pub enum Act {
  /// A playlist, by URI.
  AddTo(String),
  /// Adds only the given tracks (the ones a playlist that holds some of them lacks).
  AddNew {
    playlist: String,
    uris: Vec<String>,
  },
  /// Takes the track(s) out of a playlist that holds them (the check mark's click).
  RemoveFrom {
    playlist: String,
    name: String,
  },
  /// A new playlist named after the track, holding it.
  NewPlaylist,
  Like,
  /// Play next: the track(s) go in front of the own queue.
  PlayNext,
  Queue,
  RemoveFromPlaylist,
  RemoveFromQueue,
  /// The artist at this index of the entry's list.
  Artist(usize),
  Album,
  CopyLink,
  ShowCover,
  /// Open the Track info dialog.
  Info,
}

/// What a choice does: commands for the engine, a page to open, a text for the clipboard.
#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
  pub commands: Vec<Command>,
  /// The page to open, as the card that stands for it.
  pub open: Option<Card>,
  pub copy: Option<String>,
  /// A picture to show big: its URL and the name a download gets.
  pub show: Option<(String, String)>,
  /// The track whose info dialog to open.
  pub info: Option<crate::egui_ui::pages::track_info::Request>,
}

/// The command that queues the row: the native queue takes a whole track, a bare URI goes to
/// the Spotify queue.
fn queue_command(subject: &Subject) -> Option<Command> {
  middle_click_command(&TrackRow {
    uri: subject.uri.clone(),
    track: subject.track.clone(),
    ..TrackRow::default()
  })
}

/// The track Play next puts in front: a whole track with a URI (an episode has none).
fn queue_next_track(subject: &Subject) -> Option<TrackInfo> {
  subject.track.clone().filter(|track| track.uri.is_some())
}

/// What `act` sends for `subject` at `place`.
pub fn run(act: &Act, subject: &Subject, place: &Place) -> Outcome {
  if !subject.group.is_empty() {
    return run_group(act, &subject.group, place);
  }
  let mut out = Outcome::default();
  let uri = subject.uri.clone();
  match act {
    Act::AddTo(playlist) => {
      out.commands.extend(
        subject
          .playlist_uri
          .clone()
          .filter(|uri| crate::egui_ui::model::can_add_to_playlist(uri))
          .map(|track| {
            Command::act(Action::AddTrackToPlaylist {
              playlist: playlist.clone(),
              track,
            })
          }),
      );
    }
    Act::NewPlaylist => {
      out.commands.extend(
        subject
          .playlist_uri
          .clone()
          .filter(|_| subject.offers_new_playlist())
          .map(|track| {
            Command::act(Action::CreatePlaylist {
              name: crate::egui_ui::pages::name_dialog::clean(&subject.title)
                .unwrap_or_else(|| subject.title.clone()),
              track_uris: vec![track],
            })
          }),
      );
    }
    Act::AddNew { playlist, uris } => {
      out.commands.extend(
        uris
          .iter()
          .filter(|uri| crate::egui_ui::model::can_add_to_playlist(uri))
          .map(|track| {
            Command::act(Action::AddTrackToPlaylist {
              playlist: playlist.clone(),
              track: track.clone(),
            })
          }),
      );
    }
    Act::RemoveFrom { playlist, name } => {
      out.commands.extend(
        subject
          .playlist_uri
          .clone()
          .filter(|uri| can_join_playlist(uri))
          .map(|track| {
            Command::Call(Call::RemoveFromPlaylist {
              playlist: playlist.clone(),
              name: name.clone(),
              uris: vec![track],
            })
          }),
      );
    }
    Act::Like => {
      out
        .commands
        .extend(uri.map(|track| Command::act(Action::ToggleSaveTrack(track))));
    }
    Act::Queue => out.commands.extend(queue_command(subject)),
    Act::PlayNext => out
      .commands
      .extend(queue_next_track(subject).map(|track| Command::Call(Call::QueueNext(vec![track])))),
    Act::RemoveFromPlaylist => {
      if let (
        Some(track),
        Place::Playlist {
          uri: playlist,
          editable: true,
          position: Some(position),
        },
      ) = (subject.playlist_uri.clone(), place)
      {
        out.commands.extend(crate::egui_ui::edit::removal_commands(
          playlist,
          &[(track, *position)],
        ));
      }
    }
    Act::RemoveFromQueue => {
      if let (Some(uri), Place::Queue { position, .. }) = (uri, place) {
        out.commands.push(Command::act(Action::RemoveFromQueue {
          uri,
          position: *position,
        }));
      }
    }
    Act::Artist(at) => {
      out.open = subject.artists().get(*at).map(|artist| Card {
        kind: CardKind::Artist,
        uri: format!("spotify:artist:{}", artist.id),
        name: artist.name.clone(),
        sub: "Artist".to_owned(),
        image_url: None,
        pinned: false,
      });
    }
    Act::Album => {
      out.open = subject.album().map(|(id, title)| Card {
        kind: CardKind::Album,
        uri: format!("spotify:album:{id}"),
        name: title,
        sub: subject
          .track
          .as_ref()
          .map(|track| track.artists.join(", "))
          .unwrap_or_default(),
        image_url: subject
          .track
          .as_ref()
          .and_then(|track| track.image_url.clone()),
        pinned: false,
      });
    }
    Act::ShowCover => {
      out.show = subject
        .track
        .as_ref()
        .and_then(|track| track.image_url.clone())
        .map(|url| (url, subject.title.clone()));
    }
    Act::Info => {
      out.info = uri.map(|uri| crate::egui_ui::pages::track_info::Request {
        uri,
        title: subject.title.clone(),
        artists: subject
          .track
          .as_ref()
          .map(|track| track.artists.join(", "))
          .unwrap_or_default(),
        image_url: subject
          .track
          .as_ref()
          .and_then(|track| track.image_url.clone()),
      });
    }
    Act::CopyLink => {
      out.copy = subject
        .uri
        .as_deref()
        .and_then(share_link)
        .map(|(url, _)| url)
    }
  }
  out
}

/// What `act` sends for every member of a group: the very command of one row, per row, in list
/// order. Removals go last row first, so the positions of the rows still to go stay right.
fn run_group(act: &Act, members: &[Member], place: &Place) -> Outcome {
  let mut out = Outcome::default();
  let one = |member: &Member, place: &Place| run(act, &member.subject, place).commands;
  match act {
    Act::AddNew { .. } => out
      .commands
      .extend(run(act, &Subject::default(), place).commands),
    Act::RemoveFrom { playlist, name } => {
      let uris: Vec<String> = members
        .iter()
        .filter(|member| member.subject.can_join_playlist())
        .filter_map(|member| member.subject.playlist_uri.clone())
        .collect();
      if !uris.is_empty() {
        out.commands.push(Command::Call(Call::RemoveFromPlaylist {
          playlist: playlist.clone(),
          name: name.clone(),
          uris,
        }));
      }
    }
    // One call with the tracks in row order: `queue_next_many` inserts last to first, so the
    // selection plays in the order it is listed.
    Act::PlayNext => {
      let tracks: Vec<TrackInfo> = members
        .iter()
        .filter_map(|member| queue_next_track(&member.subject))
        .collect();
      if !tracks.is_empty() {
        out.commands.push(Command::Call(Call::QueueNext(tracks)));
      }
    }
    Act::AddTo(_) | Act::Queue => {
      for member in members {
        out.commands.extend(one(member, place));
      }
    }
    Act::Like => {
      // All liked: take them out. Else save the ones that are not yet (a toggle on a liked
      // song would remove it).
      let all_liked = members
        .iter()
        .filter(|member| member.subject.is_spotify_track())
        .all(|member| member.subject.liked);
      for member in members
        .iter()
        .filter(|member| member.subject.is_spotify_track())
      {
        if all_liked || !member.subject.liked {
          out.commands.extend(one(member, place));
        }
      }
    }
    Act::NewPlaylist => {
      // A local song would be lost by the new playlist (bare track ids): none is created then.
      if members
        .iter()
        .any(|member| member.subject.can_join_playlist() && !member.subject.offers_new_playlist())
      {
        return out;
      }
      let uris: Vec<String> = members
        .iter()
        .filter(|member| member.subject.offers_new_playlist())
        .filter_map(|member| member.subject.playlist_uri.clone())
        .collect();
      if let Some(first) = members.first() {
        out.commands.push(Command::act(Action::CreatePlaylist {
          name: crate::egui_ui::pages::name_dialog::clean(&first.subject.title)
            .unwrap_or_else(|| first.subject.title.clone()),
          track_uris: uris,
        }));
      }
    }
    Act::RemoveFromPlaylist => {
      let Place::Playlist { uri, editable, .. } = place else {
        return out;
      };
      if !editable {
        return out;
      }
      let items: Vec<(String, usize)> = members
        .iter()
        .filter_map(|member| Some((member.subject.playlist_uri.clone()?, member.position?)))
        .collect();
      out
        .commands
        .extend(crate::egui_ui::edit::removal_commands(uri, &items));
    }
    Act::RemoveFromQueue => {
      let mut rows: Vec<&Member> = members
        .iter()
        .filter(|member| member.removable && member.position.is_some())
        .collect();
      rows.sort_by_key(|member| std::cmp::Reverse(member.position));
      for member in rows {
        let at = Place::Queue {
          position: member.position.unwrap_or_default(),
          removable: true,
        };
        out.commands.extend(one(member, &at));
      }
    }
    // About one track: not offered for a group.
    Act::Artist(_) | Act::Album | Act::CopyLink | Act::ShowCover | Act::Info => {}
  }
  out
}

#[cfg(test)]
mod tests;
