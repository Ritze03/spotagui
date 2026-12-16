use super::*;
use crate::core::plugin_api::ArtistRef;
use crate::egui_ui::demo;

fn track(artists: &[(&str, &str)], album_id: Option<&str>) -> TrackInfo {
  let mut track = demo::track("Song", "Someone", 7);
  track.uri = Some("spotify:track:abc123".into());
  track.album = "The Album".into();
  track.album_id = album_id.map(str::to_owned);
  track.artists = artists.iter().map(|(_, name)| (*name).to_owned()).collect();
  track.artist_refs = artists
    .iter()
    .map(|(id, name)| ArtistRef {
      id: (!id.is_empty()).then(|| (*id).to_owned()),
      name: (*name).to_owned(),
    })
    .collect();
  track
}

fn subject(artists: &[(&str, &str)], album_id: Option<&str>, liked: bool) -> Subject {
  Subject::of_track(&track(artists, album_id), liked)
}

fn playlist(editable: bool, position: Option<usize>) -> Place {
  Place::Playlist {
    uri: "spotify:playlist:p".into(),
    editable,
    position,
  }
}

fn labels(list: &[Entry]) -> Vec<&'static str> {
  list.iter().map(Entry::label).collect()
}

fn episode() -> Subject {
  Subject::of_episode(&EpisodeInfo {
    id: Some("e".into()),
    uri: Some("spotify:episode:ep9".into()),
    name: "An episode".into(),
    duration_ms: 1,
    show_name: "A show".into(),
    description: String::new(),
    release_date: String::new(),
    is_playable: true,
    resume_point: None,
    image_url: None,
  })
}

fn only(commands: Vec<Command>) -> Action {
  match commands.as_slice() {
    [Command::Act(action)] => (**action).clone(),
    other => panic!("expected one action, got {other:?}"),
  }
}

#[test]
fn a_row_of_an_editable_playlist_offers_the_removal_after_the_queue_in_spotifys_order() {
  let list = entries(
    &subject(&[("a1", "Oku")], Some("alb"), false),
    &playlist(true, Some(4)),
  );
  assert_eq!(
    labels(&list),
    [
      "Add to playlist",
      "Add to Liked Songs",
      "Play next",
      "Add to queue",
      "Remove from this playlist",
      "Go to artist",
      "Go to album",
      "Track info",
      "Share"
    ]
  );
  // Two groups: what changes the library, then where to go.
  assert_eq!(
    list.iter().map(Entry::group).collect::<Vec<_>>(),
    [0, 0, 0, 0, 0, 1, 1, 1, 1]
  );
}

#[test]
fn a_row_of_a_playlist_that_cannot_be_edited_has_no_removal() {
  let subject = subject(&[("a1", "Oku")], None, false);
  for place in [playlist(false, Some(4)), playlist(true, None), Place::Liked] {
    assert!(
      !labels(&entries(&subject, &place)).contains(&"Remove from this playlist"),
      "{place:?}"
    );
  }
}

#[test]
fn an_albums_row_has_no_go_to_album_on_that_albums_own_page_only() {
  let subject = subject(&[("a1", "Oku")], Some("alb"), false);
  let own = labels(&entries(&subject, &Place::Album("alb".into())));
  assert!(!own.contains(&"Go to album"));
  assert!(own.contains(&"Go to artist"));
  let elsewhere = labels(&entries(&subject, &Place::Album("other".into())));
  assert!(elsewhere.contains(&"Go to album"));
}

#[test]
fn a_row_without_an_album_target_or_artist_ids_hides_those_lines() {
  let list = entries(&subject(&[("", "Oku")], None, false), &Place::Liked);
  assert_eq!(
    labels(&list),
    [
      "Add to playlist",
      "Add to Liked Songs",
      "Play next",
      "Add to queue",
      "Track info",
      "Share"
    ]
  );
}

#[test]
fn the_liked_line_follows_the_tracks_liked_state() {
  let list = |liked| entries(&subject(&[], None, liked), &Place::Liked);
  assert_eq!(list(false)[1], Entry::Like { liked: false });
  assert_eq!(list(true)[1], Entry::Like { liked: true });
  assert_eq!(list(true)[1].label(), "Remove from Liked Songs");
}

#[test]
fn a_queue_row_offers_its_removal_only_when_the_app_queued_it() {
  let subject = subject(&[], None, false);
  let at = |removable| Place::Queue {
    position: 2,
    removable,
  };
  assert!(labels(&entries(&subject, &at(true))).contains(&"Remove from queue"));
  assert!(!labels(&entries(&subject, &at(false))).contains(&"Remove from queue"));
}

#[test]
fn a_history_row_has_no_removal_at_all() {
  let list = labels(&entries(
    &subject(&[("a1", "Oku")], Some("alb"), true),
    &Place::History,
  ));
  assert_eq!(
    list,
    [
      "Add to playlist",
      "Remove from Liked Songs",
      "Play next",
      "Add to queue",
      "Go to artist",
      "Go to album",
      "Track info",
      "Share"
    ]
  );
}

#[test]
fn an_episode_offers_the_queue_and_its_own_link_and_nothing_for_playlists_or_likes() {
  let list = entries(&episode(), &Place::Show);
  assert_eq!(labels(&list), ["Add to queue", "Share"]);
  assert_eq!(
    list[1],
    Entry::Share {
      url: "https://open.spotify.com/episode/ep9".into(),
      what: "episode"
    }
  );
}

#[test]
fn one_artist_is_a_plain_line_and_several_are_a_submenu() {
  let one = entries(&subject(&[("a1", "Oku")], None, false), &Place::Liked);
  let several = entries(
    &subject(&[("a1", "Aurelia Voss"), ("a2", "Kenji Mori")], None, false),
    &Place::Liked,
  );
  let go = |list: &[Entry]| {
    list
      .iter()
      .find(|e| matches!(e, Entry::GoToArtist(_)))
      .cloned()
  };
  assert!(!go(&one).unwrap().has_submenu());
  let several = go(&several).unwrap();
  assert!(several.has_submenu());
  let Entry::GoToArtist(artists) = several else {
    unreachable!()
  };
  assert_eq!(artists.len(), 2);
}

#[test]
fn share_links_are_built_from_the_uri_and_skipped_for_local_and_other_sources() {
  assert_eq!(
    share_link("spotify:track:abc123"),
    Some(("https://open.spotify.com/track/abc123".into(), "song"))
  );
  assert_eq!(
    share_link("spotify:episode:ep9"),
    Some(("https://open.spotify.com/episode/ep9".into(), "episode"))
  );
  for other in [
    "spotify:local:Artist:Album:Title:120",
    "youtube:video:xyz",
    "subsonic:track:1",
    "spotify:track:",
    "spotify:track:a:b",
    "spotify:album:abc",
    "",
  ] {
    assert_eq!(share_link(other), None, "{other}");
  }
}

#[test]
fn adding_to_a_playlist_names_the_playlist_and_the_track() {
  let s = subject(&[], None, false);
  let out = run(
    &Act::AddTo("spotify:playlist:other".into()),
    &s,
    &Place::Liked,
  );
  assert_eq!(
    only(out.commands),
    Action::AddTrackToPlaylist {
      playlist: "spotify:playlist:other".into(),
      track: "spotify:track:abc123".into()
    }
  );
}

#[test]
fn a_new_playlist_is_named_after_the_track_and_holds_it() {
  let out = run(&Act::NewPlaylist, &subject(&[], None, false), &Place::Liked);
  assert_eq!(
    only(out.commands),
    Action::CreatePlaylist {
      name: "Song".into(),
      track_uris: vec!["spotify:track:abc123".into()]
    }
  );
}

#[test]
fn liking_toggles_the_save_for_the_tracks_uri_either_way() {
  for liked in [false, true] {
    let out = run(&Act::Like, &subject(&[], None, liked), &Place::Liked);
    assert_eq!(
      only(out.commands),
      Action::ToggleSaveTrack("spotify:track:abc123".into())
    );
  }
}

#[test]
fn queueing_sends_the_whole_track_and_an_episode_by_its_uri() {
  let s = subject(&[], None, false);
  let out = run(&Act::Queue, &s, &Place::Liked);
  assert_eq!(
    only(out.commands),
    Action::QueueTrack(s.track.clone().unwrap())
  );
  let out = run(&Act::Queue, &episode(), &Place::Show);
  assert_eq!(
    only(out.commands),
    Action::AddToQueue("spotify:episode:ep9".into())
  );
}

#[test]
fn removing_sends_the_playlist_the_track_and_its_position() {
  let s = subject(&[], None, false);
  let out = run(&Act::RemoveFromPlaylist, &s, &playlist(true, Some(4)));
  assert_eq!(
    only(out.commands),
    Action::RemoveTrackFromPlaylist {
      playlist: "spotify:playlist:p".into(),
      track: "spotify:track:abc123".into(),
      position: 4
    }
  );
  // An uneditable playlist never sends it, whatever asks.
  assert!(run(&Act::RemoveFromPlaylist, &s, &playlist(false, Some(4)))
    .commands
    .is_empty());
}

#[test]
fn removing_from_the_queue_names_the_uri_and_the_rows_position() {
  let s = subject(&[], None, false);
  let place = Place::Queue {
    position: 3,
    removable: true,
  };
  assert_eq!(
    only(run(&Act::RemoveFromQueue, &s, &place).commands),
    Action::RemoveFromQueue {
      uri: "spotify:track:abc123".into(),
      position: 3
    }
  );
}

#[test]
fn going_to_an_artist_or_the_album_opens_the_page_of_that_one() {
  let s = subject(
    &[("a1", "Aurelia Voss"), ("a2", "Kenji Mori")],
    Some("alb"),
    false,
  );
  let second = run(&Act::Artist(1), &s, &Place::Liked).open.unwrap();
  assert_eq!(
    (second.kind, second.uri.as_str(), second.name.as_str()),
    (CardKind::Artist, "spotify:artist:a2", "Kenji Mori")
  );
  assert_eq!(second.id(), "a2");
  let album = run(&Act::Album, &s, &Place::Liked).open.unwrap();
  assert_eq!(
    (album.kind, album.id(), album.name.as_str()),
    (CardKind::Album, "alb", "The Album")
  );
  assert!(run(&Act::Artist(5), &s, &Place::Liked).open.is_none());
}

#[test]
fn copying_the_link_hands_over_the_exact_address_and_sends_nothing() {
  let out = run(&Act::CopyLink, &subject(&[], None, false), &Place::Liked);
  assert_eq!(
    out.copy.as_deref(),
    Some("https://open.spotify.com/track/abc123")
  );
  assert!(out.commands.is_empty() && out.open.is_none());
  let out = run(&Act::CopyLink, &episode(), &Place::Show);
  assert_eq!(
    out.copy.as_deref(),
    Some("https://open.spotify.com/episode/ep9")
  );
}

fn member(n: u32, liked: bool, position: Option<usize>) -> Member {
  let mut info = demo::track(&format!("Song {n}"), "Someone", n);
  info.uri = Some(format!("spotify:track:t{n}"));
  Member {
    subject: Subject::of_track(&info, liked),
    position,
    removable: position.is_some(),
  }
}

fn group(liked: &[bool], positions: &[usize]) -> Subject {
  Subject::of_group(
    liked
      .iter()
      .zip(positions)
      .enumerate()
      .map(|(n, (liked, at))| member(n as u32, *liked, Some(*at)))
      .collect(),
  )
}

#[test]
fn a_group_is_named_by_its_size_and_lists_only_what_works_on_many_tracks() {
  let subject = group(&[false, false, false], &[1, 4, 7]);
  assert_eq!(subject.heading().as_deref(), Some("3 tracks"));
  assert_eq!(
    labels(&entries(&subject, &playlist(true, Some(1)))),
    [
      "Add to playlist",
      "Add to Liked Songs",
      "Play next",
      "Add to queue",
      "Remove from this playlist"
    ]
  );
  // Another person's playlist, an album: nothing to remove from.
  assert_eq!(
    labels(&entries(&subject, &playlist(false, Some(1)))),
    [
      "Add to playlist",
      "Add to Liked Songs",
      "Play next",
      "Add to queue",
    ]
  );
  assert_eq!(group(&[false], &[0]).heading(), None);
}

#[test]
fn a_group_of_liked_songs_offers_the_removal_from_liked() {
  let list = entries(&group(&[true, true], &[0, 1]), &Place::Liked);
  assert_eq!(list[1], Entry::Like { liked: true });
  // One that is not liked makes it a save.
  let list = entries(&group(&[true, false], &[0, 1]), &Place::Liked);
  assert_eq!(list[1], Entry::Like { liked: false });
}

#[test]
fn adding_a_group_to_a_playlist_sends_the_single_command_per_track_in_list_order() {
  let subject = group(&[false, false, false], &[2, 5, 9]);
  let out = run(
    &Act::AddTo("spotify:playlist:x".into()),
    &subject,
    &playlist(true, Some(2)),
  );
  let tracks: Vec<String> = out
    .commands
    .into_iter()
    .map(|command| match only(vec![command]) {
      Action::AddTrackToPlaylist { playlist, track } => {
        assert_eq!(playlist, "spotify:playlist:x");
        track
      }
      other => panic!("unexpected {other:?}"),
    })
    .collect();
  assert_eq!(
    tracks,
    ["spotify:track:t0", "spotify:track:t1", "spotify:track:t2"]
  );
}

#[test]
fn liking_a_mixed_group_saves_only_the_songs_not_yet_liked_and_unliking_takes_all() {
  let toggled = |subject: &Subject| -> Vec<String> {
    run(&Act::Like, subject, &Place::Liked)
      .commands
      .into_iter()
      .map(|command| match only(vec![command]) {
        Action::ToggleSaveTrack(uri) => uri,
        other => panic!("unexpected {other:?}"),
      })
      .collect()
  };
  assert_eq!(
    toggled(&group(&[true, false, false], &[0, 1, 2])),
    ["spotify:track:t1", "spotify:track:t2"]
  );
  assert_eq!(
    toggled(&group(&[true, true], &[0, 1])),
    ["spotify:track:t0", "spotify:track:t1"]
  );
}

#[test]
fn removing_a_group_from_a_playlist_goes_from_the_last_position_up() {
  let subject = group(&[false, false, false], &[3, 11, 6]);
  let out = run(&Act::RemoveFromPlaylist, &subject, &playlist(true, Some(3)));
  let positions: Vec<usize> = out
    .commands
    .into_iter()
    .map(|command| match only(vec![command]) {
      Action::RemoveTrackFromPlaylist { position, .. } => position,
      other => panic!("unexpected {other:?}"),
    })
    .collect();
  assert_eq!(positions, [11, 6, 3], "earlier positions stay valid");
}

#[test]
fn queueing_a_group_keeps_list_order_and_a_new_playlist_takes_every_track() {
  let subject = group(&[false, false], &[0, 1]);
  assert_eq!(run(&Act::Queue, &subject, &Place::Liked).commands.len(), 2);
  let out = run(&Act::NewPlaylist, &subject, &Place::Liked);
  match only(out.commands) {
    Action::CreatePlaylist { track_uris, .. } => {
      assert_eq!(track_uris, ["spotify:track:t0", "spotify:track:t1"])
    }
    other => panic!("unexpected {other:?}"),
  }
}

#[test]
fn removing_group_rows_from_the_queue_skips_the_engines_own_and_goes_last_first() {
  let mut members = vec![member(0, false, Some(1)), member(1, false, Some(2))];
  members.push(Member {
    removable: false,
    ..member(2, false, Some(3))
  });
  let subject = Subject::of_group(members);
  let place = Place::Queue {
    position: 1,
    removable: true,
  };
  let positions: Vec<usize> = run(&Act::RemoveFromQueue, &subject, &place)
    .commands
    .into_iter()
    .map(|command| match only(vec![command]) {
      Action::RemoveFromQueue { position, .. } => position,
      other => panic!("unexpected {other:?}"),
    })
    .collect();
  assert_eq!(positions, [2, 1]);
}

#[test]
fn a_plain_click_on_a_checked_playlist_adds_again_and_only_ctrl_click_takes_the_track_out() {
  use crate::egui_ui::cache::Mark;
  let all = vec!["t:a".to_owned(), "t:b".to_owned()];
  let pick = |mark, ctrl| draw::pick_for(mark, ("p", "Mix"), &all, vec!["t:b".into()], ctrl);
  assert_eq!(
    pick(Mark::All, false),
    Act::AddNew {
      playlist: "p".into(),
      uris: all.clone()
    }
  );
  assert!(matches!(pick(Mark::All, true), Act::RemoveFrom { .. }));
  let pick = |mark| pick(mark, false);
  assert_eq!(
    pick(Mark::Some),
    Act::AddNew {
      playlist: "p".into(),
      uris: vec!["t:b".into()]
    }
  );
  assert_eq!(pick(Mark::None), Act::AddTo("p".into()));
  assert_eq!(pick(Mark::Unknown), Act::AddTo("p".into()));
  let remove = Act::RemoveFrom {
    playlist: "p".into(),
    name: "Mix".into(),
  };
  assert!(draw::keeps_open(&remove, true) && !draw::keeps_open(&remove, false));
}

#[test]
fn track_info_is_listed_for_a_spotify_track_only_and_asks_for_that_track() {
  let list = entries(
    &subject(&[("a1", "Oku")], Some("alb"), false),
    &Place::Liked,
  );
  assert!(list.contains(&Entry::TrackInfo));
  assert_eq!(Entry::TrackInfo.label(), "Track info");
  assert!(!entries(&episode(), &Place::Show).contains(&Entry::TrackInfo));
  let group = Subject::of_group(vec![Member {
    subject: subject(&[], None, false),
    position: None,
    removable: false,
  }]);
  assert!(!entries(&group, &Place::Liked).contains(&Entry::TrackInfo));
  let out = run(
    &Act::Info,
    &subject(&[("a1", "Oku")], None, false),
    &Place::Liked,
  );
  let request = out.info.expect("a request");
  assert_eq!(request.uri, "spotify:track:abc123");
  assert_eq!(request.title, "Song");
  assert!(out.commands.is_empty(), "the dialog asks the engine itself");
}

fn track_at(n: u32) -> TrackInfo {
  let mut t = track(&[], None);
  t.uri = Some(format!("spotify:track:t{n}"));
  t
}

#[test]
fn play_next_sits_right_above_add_to_queue_at_every_place_but_the_playing_track() {
  let s = subject(&[], None, false);
  let places = [
    playlist(true, Some(1)),
    Place::Album("alb".into()),
    Place::Liked,
    Place::Artist,
    Place::Show,
    Place::Queue {
      position: 0,
      removable: true,
    },
    Place::History,
    Place::Search,
  ];
  for place in places {
    let list = labels(&entries(&s, &place));
    let at = list
      .iter()
      .position(|l| *l == "Play next")
      .unwrap_or_else(|| panic!("{place:?}"));
    assert_eq!(list[at + 1], "Add to queue", "{place:?}");
  }
  assert!(!labels(&entries(&s, &Place::Playing)).contains(&"Play next"));
}

#[test]
fn an_episode_has_no_play_next() {
  assert!(!labels(&entries(&episode(), &Place::Show)).contains(&"Play next"));
}

#[test]
fn play_next_sends_the_whole_track_in_one_call() {
  let s = subject(&[], None, false);
  let out = run(&Act::PlayNext, &s, &Place::Liked);
  assert_eq!(
    out.commands,
    [Command::Call(Call::QueueNext(vec![s
      .track
      .clone()
      .unwrap()]))]
  );
  assert!(run(&Act::PlayNext, &episode(), &Place::Show)
    .commands
    .is_empty());
}

#[test]
fn a_group_plays_next_in_one_call_with_its_tracks_in_row_order_and_skips_episodes() {
  let member = |subject: Subject| Member {
    subject,
    ..Member::default()
  };
  let (a, b) = (track_at(1), track_at(2));
  let members = vec![
    member(Subject::of_track(&a, false)),
    member(episode()),
    member(Subject::of_track(&b, false)),
  ];
  let g = Subject::of_group(members);
  assert!(labels(&entries(&g, &Place::Liked)).contains(&"Play next"));
  assert_eq!(
    run(&Act::PlayNext, &g, &Place::Liked).commands,
    [Command::Call(Call::QueueNext(vec![a, b]))]
  );
  let only_episodes = Subject::of_group(vec![member(episode()), member(episode())]);
  assert!(!labels(&entries(&only_episodes, &Place::Show)).contains(&"Play next"));
}

fn local_song(name: &str) -> TrackInfo {
  let mut song = demo::track(name, "Someone", 3);
  song.uri = Some(format!("file:///music/{name}.mp3"));
  song.id = None;
  song.album_id = None;
  song.artist_refs = vec![ArtistRef {
    id: None,
    name: "Someone".into(),
  }];
  song.is_local = true;
  song.image_url = crate::egui_ui::model::local_cover_key(song.uri.as_deref().unwrap());
  song
}

#[test]
fn a_local_song_offers_the_playlist_play_next_and_the_queue_and_nothing_that_cannot_work() {
  let subject = Subject::of_track(&local_song("a"), false);
  for place in [
    Place::Local,
    Place::Queue {
      position: 0,
      removable: true,
    },
    Place::History,
    Place::Playing,
  ] {
    let list = labels(&entries(&subject, &place));
    for forbidden in [
      "Add to Liked Songs",
      "Remove from Liked Songs",
      "Go to artist",
      "Go to album",
      "Track info",
      "Show cover",
      "Share",
    ] {
      assert!(
        !list.contains(&forbidden),
        "{place:?} offers {forbidden}: {list:?}"
      );
    }
    assert!(list.contains(&"Add to queue"), "{place:?}: {list:?}");
    assert!(list.contains(&"Add to playlist"), "{place:?}: {list:?}");
  }
  let list = labels(&entries(&subject, &Place::Local));
  assert_eq!(list, vec!["Add to playlist", "Play next", "Add to queue"]);
}

#[test]
fn a_group_of_local_songs_offers_the_playlist_and_the_queue_but_no_like() {
  let members: Vec<Member> = ["a", "b"]
    .iter()
    .map(|name| Member {
      subject: Subject::of_track(&local_song(name), false),
      position: None,
      removable: false,
    })
    .collect();
  let list = labels(&entries(&Subject::of_group(members.clone()), &Place::Local));
  assert_eq!(list, vec!["Add to playlist", "Play next", "Add to queue"]);
  // Mixed with a Spotify track, the playlist and like entries are about that one only.
  let mut mixed = members;
  mixed.push(Member {
    subject: subject(&[("a1", "A")], Some("alb"), false),
    position: None,
    removable: false,
  });
  let list = labels(&entries(&Subject::of_group(mixed), &Place::Local));
  assert!(list.contains(&"Add to playlist") && list.contains(&"Add to Liked Songs"));
}

#[test]
fn a_local_song_is_added_as_its_spotify_local_entry_and_never_as_a_file() {
  let song = local_song("a");
  let entry = crate::core::local_entry::build_uri(
    &crate::core::local_entry::join_artists(&song.artists),
    &song.album,
    &song.name,
    song.duration_ms,
  );
  let subject = Subject::of_track(&song, false);
  assert_eq!(subject.playlist_uri.as_deref(), Some(entry.as_str()));
  let add = |track: &str| {
    Command::act(Action::AddTrackToPlaylist {
      playlist: "spotify:playlist:p".into(),
      track: track.into(),
    })
  };
  assert_eq!(
    run(
      &Act::AddTo("spotify:playlist:p".into()),
      &subject,
      &Place::Local
    )
    .commands,
    vec![add(&entry)]
  );
  // The picker's own uris (`AddNew`) go through the same guard: a file is refused, an entry is not.
  let new = |uris: Vec<String>| Act::AddNew {
    playlist: "spotify:playlist:p".into(),
    uris,
  };
  assert_eq!(
    run(
      &new(vec![subject.uri.clone().unwrap()]),
      &subject,
      &Place::Local
    )
    .commands,
    vec![]
  );
  assert_eq!(
    run(&new(vec![entry.clone()]), &subject, &Place::Local).commands,
    vec![add(&entry)]
  );
}

#[test]
fn a_new_playlist_is_never_made_from_a_local_song_it_would_lose() {
  let subject = Subject::of_track(&local_song("a"), false);
  assert!(!subject.offers_new_playlist());
  assert_eq!(
    run(&Act::NewPlaylist, &subject, &Place::Local).commands,
    vec![]
  );
  let mut mixed = vec![Member {
    subject: subject.clone(),
    position: None,
    removable: false,
  }];
  mixed.push(Member {
    subject: self::subject(&[("a1", "A")], Some("alb"), false),
    position: None,
    removable: false,
  });
  let group = Subject::of_group(mixed);
  assert_eq!(
    run(&Act::NewPlaylist, &group, &Place::Local).commands,
    vec![]
  );
  assert!(Subject::of_track(&track(&[], None), false).offers_new_playlist());
}

#[test]
fn a_local_song_queues_as_a_whole_track_and_plays_next() {
  let song = local_song("a");
  let subject = Subject::of_track(&song, false);
  assert_eq!(
    run(&Act::Queue, &subject, &Place::Local).commands,
    vec![Command::act(Action::QueueTrack(song.clone()))]
  );
  assert_eq!(
    run(&Act::PlayNext, &subject, &Place::Local).commands,
    vec![Command::Call(Call::QueueNext(vec![song]))]
  );
}

#[test]
fn the_guard_for_playlists_takes_spotify_tracks_and_local_entries_and_never_a_file() {
  use crate::egui_ui::model::{can_join_playlist, playlist_uri_of};
  assert!(can_join_playlist("spotify:track:abc"));
  assert!(can_join_playlist("spotify:local:Artist:Album:Title:180"));
  assert!(!can_join_playlist("file:///music/a.mp3"));
  assert!(!can_join_playlist("spotify:episode:abc"));
  // What a song is as a playlist entry: a track as it is, a file as its entry from the tags, a
  // local row of a playlist (no uri) and an episode as nothing.
  assert_eq!(
    playlist_uri_of(&track(&[], None)).as_deref(),
    Some("spotify:track:abc123")
  );
  let mut file = local_song("a");
  file.artists = vec!["The Band".into(), "Guest".into()];
  file.album = "Live Album".into();
  file.name = "Song One".into();
  file.duration_ms = 187_900;
  assert_eq!(
    playlist_uri_of(&file).as_deref(),
    Some("spotify:local:The+Band%2C+Guest:Live+Album:Song+One:187")
  );
  file.uri = None;
  assert_eq!(playlist_uri_of(&file), None);
}

#[test]
fn a_file_with_an_unreadable_duration_is_offered_with_zero_seconds() {
  use crate::egui_ui::model::playlist_uri_of;
  let mut file = local_song("a");
  file.name = "Plain".into();
  file.artists.clear();
  file.album.clear();
  file.duration_ms = 0;
  assert_eq!(
    playlist_uri_of(&file).as_deref(),
    Some("spotify:local:::Plain:0")
  );
}

fn local_row(name: &str, file: Option<&str>) -> (TrackInfo, LocalRow) {
  let mut row = demo::track(name, "Band", 1);
  row.uri = None;
  row.id = None;
  row.is_local = true;
  row.artist_refs.clear();
  let entry = format!("spotify:local:Band:Album:{name}:200");
  let local = match file {
    Some(file) => LocalRow::matched(entry, file.to_owned()),
    None => LocalRow::unmatched(entry, crate::egui_ui::model::LocalWhy::NotFound),
  };
  (row, local)
}

#[test]
fn a_local_row_of_a_playlist_offers_the_playlist_the_queue_and_the_removal_and_no_like() {
  let (row, local) = local_row("Beta", Some("file:///music/beta.mp3"));
  let subject = Subject::of_local_row(&row, &local);
  assert_eq!(subject.uri.as_deref(), Some("file:///music/beta.mp3"));
  assert_eq!(subject.playlist_uri.as_deref(), Some(local.uri.as_str()));
  let list = labels(&entries(&subject, &playlist(true, Some(4))));
  assert_eq!(
    list,
    vec![
      "Add to playlist",
      "Play next",
      "Add to queue",
      "Remove from this playlist"
    ]
  );
  // With no file there is nothing to play or queue, but it can still be moved to a playlist.
  let (row, local) = local_row("Delta", None);
  let loose = Subject::of_local_row(&row, &local);
  assert_eq!(loose.uri, None);
  let list = labels(&entries(&loose, &playlist(true, Some(4))));
  assert_eq!(list, vec!["Add to playlist", "Remove from this playlist"]);
  assert_eq!(
    labels(&entries(&loose, &playlist(false, Some(4)))),
    vec!["Add to playlist"]
  );
}

#[test]
fn removing_a_local_row_sends_one_request_by_entry_and_position() {
  let (row, local) = local_row("Delta", None);
  let subject = Subject::of_local_row(&row, &local);
  let sent = run(&Act::RemoveFromPlaylist, &subject, &playlist(true, Some(7))).commands;
  assert_eq!(
    sent,
    vec![Command::Call(Call::RemoveAt {
      playlist: "spotify:playlist:p".into(),
      items: vec![(local.uri.clone(), 7)],
    })]
  );
  assert!(run(
    &Act::RemoveFromPlaylist,
    &subject,
    &playlist(false, Some(7))
  )
  .commands
  .is_empty());
}

#[test]
fn removing_a_group_with_a_local_row_is_one_request_with_every_position_and_without_it_goes_last_first(
) {
  let (row, local) = local_row("Delta", None);
  let member = |subject: Subject, position: usize| Member {
    subject,
    position: Some(position),
    removable: false,
  };
  let mixed = Subject::of_group(vec![
    member(subject(&[], None, false), 3),
    member(Subject::of_local_row(&row, &local), 5),
  ]);
  let sent = run(&Act::RemoveFromPlaylist, &mixed, &playlist(true, None)).commands;
  assert_eq!(
    sent,
    vec![Command::Call(Call::RemoveAt {
      playlist: "spotify:playlist:p".into(),
      items: vec![("spotify:track:abc123".into(), 3), (local.uri.clone(), 5)],
    })]
  );
  let plain = Subject::of_group(vec![
    member(subject(&[], None, false), 3),
    member(subject(&[], None, false), 5),
  ]);
  let positions: Vec<usize> = run(&Act::RemoveFromPlaylist, &plain, &playlist(true, None))
    .commands
    .iter()
    .filter_map(|command| match command {
      Command::Act(action) => match &**action {
        Action::RemoveTrackFromPlaylist { position, .. } => Some(*position),
        _ => None,
      },
      _ => None,
    })
    .collect();
  assert_eq!(positions, vec![5, 3]);
}

#[test]
fn the_pickers_check_mark_click_takes_a_local_entry_out_by_that_entry() {
  let (row, local) = local_row("Beta", Some("file:///music/beta.mp3"));
  let subject = Subject::of_local_row(&row, &local);
  let act = Act::RemoveFrom {
    playlist: "spotify:playlist:q".into(),
    name: "Q".into(),
  };
  assert_eq!(
    run(&act, &subject, &Place::Local).commands,
    vec![Command::Call(Call::RemoveFromPlaylist {
      playlist: "spotify:playlist:q".into(),
      name: "Q".into(),
      uris: vec![local.uri],
    })]
  );
}

#[test]
fn without_allow_adding_a_local_song_offers_no_add_to_playlist_but_can_still_be_removed() {
  use crate::egui_ui::model::{playlist_uri_of, set_adding_local};
  let (row, local) = local_row("Beta", Some("file:///music/beta.mp3"));
  let subject = Subject::of_local_row(&row, &local);
  let file = local_song("a");
  set_adding_local(false);
  let in_playlist = labels(&entries(&subject, &playlist(true, Some(4))));
  let file_entry = playlist_uri_of(&file);
  set_adding_local(true);
  assert_eq!(
    in_playlist,
    vec!["Play next", "Add to queue", "Remove from this playlist"]
  );
  assert_eq!(file_entry, None, "a song file has no playlist entry");
}
