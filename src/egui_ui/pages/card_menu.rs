//! The right-click menu of a cover card or a Library row, for every kind of card: play it, shuffle
//! it, keep it in the library (or let it go), copy its link and, for a playlist, move it to a
//! folder. A playlist's own dialogs (rename, describe, delete) come after, from
//! [`super::playlist_manage`].
//!
//! The pure part ([`entries`], [`commands`], [`folders`]) decides what is listed and what a line
//! sends; [`context_menu`] draws it. Commands cannot be returned from a card, so they are parked
//! with `widgets::pending` and the shell sends them.

use super::playlist_manage;
use crate::core::action::Action;
use crate::core::app::{SwitchStart, LIKED_TARGET, LOCAL_TARGET, SORTED_PREVIEW_MAX};
use crate::core::plugin_api::TrackInfo;
use crate::egui_ui::link::{Call, Command};
use crate::egui_ui::menu;
use crate::egui_ui::model::{Card, CardKind, CollectionView, LibraryView, Node, Snapshot};
use crate::egui_ui::style::Palette;
use crate::egui_ui::widgets::{note_menu_click, open_image, pending, Icon};
use eframe::egui::{PointerButton, Popup, PopupCloseBehavior, Response, SetOpenCommand, Ui};

/// What the card is, as far as the menu's lines depend on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Facts {
  pub kind: CardKind,
  /// The library holds it (a saved album, a followed artist or playlist, a saved show).
  pub in_library: bool,
  /// Something plays and it is not the card: the card may become the context once the playing
  /// track and the queue are done.
  pub switchable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
  Play,
  ShufflePlay,
  /// Play it after the playing track and the queue (`App::request_context_switch`).
  SwitchContext,
  /// Save (an album, a show) or follow (an artist, a playlist) it.
  Keep,
  /// Remove it from the library / unfollow it.
  Drop,
  CopyLink,
  /// The folder list for a playlist (expands inside the menu).
  MoveToFolder,
}

impl Entry {
  pub fn icon(self) -> Icon {
    match self {
      Entry::Play => Icon::Play,
      Entry::ShufflePlay => Icon::Shuffle,
      Entry::SwitchContext => Icon::Next,
      Entry::Keep => Icon::Heart,
      Entry::Drop => Icon::Minus,
      Entry::CopyLink => Icon::Copy,
      Entry::MoveToFolder => Icon::Folder,
    }
  }

  pub fn label(self, kind: CardKind) -> &'static str {
    match (self, kind) {
      (Entry::Play, _) => "Play",
      (Entry::ShufflePlay, _) => "Shuffle play",
      (Entry::SwitchContext, CardKind::Album) => "Switch context to album",
      (Entry::SwitchContext, _) => "Switch context to playlist",
      (Entry::Keep, CardKind::Artist | CardKind::Playlist) => "Follow",
      (Entry::Keep, _) => "Save to your library",
      (Entry::Drop, CardKind::Artist) => "Unfollow",
      (Entry::Drop, _) => "Remove from library",
      (Entry::CopyLink, _) => "Copy link",
      (Entry::MoveToFolder, _) => "Move to folder",
    }
  }
}

/// The lines of the menu, in order. A folder has none here; a playlist the library holds never
/// lists [`Entry::Drop`] (its own "Remove from library" / "Delete" belong to the dialogs), and
/// only such a playlist has folders to move to.
pub fn entries(f: Facts) -> Vec<Entry> {
  let mut out = Vec::new();
  match f.kind {
    CardKind::Folder => return out,
    CardKind::Podcast => out.push(Entry::Play),
    _ => out.extend([Entry::Play, Entry::ShufflePlay]),
  }
  if f.switchable && matches!(f.kind, CardKind::Playlist | CardKind::Album) {
    out.push(Entry::SwitchContext);
  }
  match (f.kind, f.in_library) {
    (CardKind::Playlist, true) => {}
    (_, true) => out.push(Entry::Drop),
    (_, false) => out.push(Entry::Keep),
  }
  out.push(Entry::CopyLink);
  if f.kind == CardKind::Playlist && f.in_library {
    out.push(Entry::MoveToFolder);
  }
  out
}

/// What a line sends for `card`.
pub fn commands(entry: Entry, card: &Card) -> Vec<Command> {
  let id = card.id().to_owned();
  let uri = card.uri.clone();
  let act = |a: Action| vec![Command::act(a)];
  match (entry, card.kind) {
    (Entry::Play, _) => act(Action::PlayContext { uri, offset: None }),
    (Entry::ShufflePlay, _) => vec![
      Command::act(Action::SetShuffle(true)),
      Command::act(Action::PlayContext { uri, offset: None }),
    ],
    (Entry::SwitchContext, _) => vec![switch_command(
      uri,
      card.name.clone(),
      SwitchStart::Context,
      Vec::new(),
    )],
    (Entry::Keep, CardKind::Album) => act(Action::SaveAlbum(id)),
    (Entry::Keep, CardKind::Artist) => act(Action::FollowArtist(id)),
    (Entry::Keep, CardKind::Podcast) => act(Action::SaveShow(id)),
    (Entry::Keep, CardKind::Playlist) => act(Action::FollowPlaylist(id)),
    (Entry::Drop, CardKind::Album) => act(Action::UnsaveAlbum(id)),
    (Entry::Drop, CardKind::Artist) => act(Action::UnfollowArtist(id)),
    (Entry::Drop, CardKind::Podcast) => act(Action::UnsaveShow(id)),
    (Entry::Drop, CardKind::Playlist) => act(Action::UnfollowPlaylist(id)),
    _ => Vec::new(),
  }
}

/// What plays now, as "Switch context" tells it apart from its target: the context's uri (Liked
/// Songs and the Local files list by their own names), empty for a song with none, `None` when
/// nothing plays.
pub fn playing_identity(view: &Snapshot) -> Option<String> {
  if view.stale.playback {
    return None;
  }
  let item = view.playback.item.as_ref()?;
  let file = item
    .uri
    .as_deref()
    .is_some_and(|uri| uri.starts_with("file:"));
  Some(match view.playback.context_uri.as_deref() {
    Some(context) if context.ends_with(":collection") => LIKED_TARGET.to_owned(),
    Some(context) => context.to_owned(),
    None if file => LOCAL_TARGET.to_owned(),
    None => String::new(),
  })
}

/// "Switch context" is offered for the list `uri`: something plays, and it is not that list.
/// The one condition of the card menu and the pages' "..." menus.
pub fn switch_offered(playing: Option<&str>, uri: &str) -> bool {
  playing.is_some_and(|playing| playing != uri)
}

/// The one wording of the line, by its target.
pub fn switch_label(uri: &str, kind: CardKind) -> &'static str {
  match uri {
    LIKED_TARGET => "Switch context to Liked Songs",
    LOCAL_TARGET => "Switch context to Local files",
    _ => Entry::SwitchContext.label(kind),
  }
}

/// The one command of the line. `preview` is cut to what the Queue tab lists.
pub fn switch_command(
  uri: String,
  name: String,
  start: SwitchStart,
  mut preview: Vec<TrackInfo>,
) -> Command {
  preview.truncate(SORTED_PREVIEW_MAX);
  Command::Call(Call::SwitchContext {
    uri,
    name,
    start,
    preview,
  })
}

/// The songs of the rows `rows` of `view` that play, in that order: what the Queue tab lists for
/// a pending switch.
pub fn switch_preview(view: &CollectionView, rows: impl Iterator<Item = usize>) -> Vec<TrackInfo> {
  rows
    .filter(|&row| view.line(row).is_some_and(|line| line.is_playable()))
    .filter_map(|row| view.tracks.get(row).cloned())
    .take(SORTED_PREVIEW_MAX)
    .collect()
}

/// The folders a playlist can be moved into: (uri, name, depth), depth-first.
pub fn folders(library: &LibraryView) -> Vec<(String, String, usize)> {
  fn walk(nodes: &[Node], depth: usize, out: &mut Vec<(String, String, usize)>) {
    for node in nodes.iter().filter(|n| n.card.kind == CardKind::Folder) {
      out.push((node.card.uri.clone(), node.card.name.clone(), depth));
      walk(&node.children, depth + 1, out);
    }
  }
  let mut out = Vec::new();
  walk(&library.playlists, 0, &mut out);
  out
}

/// The command that moves playlist `uri` into folder `into` (`None`: the top level).
pub fn move_to(uri: &str, into: Option<&str>) -> Command {
  Command::Call(Call::MoveLibraryItem {
    item: uri.to_owned(),
    before: None,
    into: into.map(str::to_owned),
  })
}

fn in_library(library: &LibraryView, card: &Card) -> bool {
  match card.kind {
    CardKind::Playlist => library.playlist_cards().iter().any(|c| c.uri == card.uri),
    CardKind::Album => library.albums.iter().any(|c| c.uri == card.uri),
    CardKind::Artist => library.artists.iter().any(|c| c.uri == card.uri),
    CardKind::Podcast => library.podcasts.iter().any(|c| c.uri == card.uri),
    CardKind::Folder => false,
  }
}

/// The card's right-click menu. Nothing for a folder or a card without a Spotify uri.
pub fn context_menu(response: &Response, palette: &Palette, card: &Card) {
  let ctx = &response.ctx;
  if card.kind == CardKind::Folder || !card.uri.starts_with("spotify:") {
    return;
  }
  let id = Popup::default_response_id(response);
  let open = Popup::is_id_open(ctx, id);
  let secondary = response.contains_pointer()
    && ctx.input(|input| input.pointer.button_clicked(PointerButton::Secondary));
  let command = if secondary {
    Some(SetOpenCommand::Bool(true))
  } else if response.clicked() {
    Some(SetOpenCommand::Bool(false))
  } else {
    None
  };
  if !open && command.is_none() {
    return;
  }
  let library = playlist_manage::library(ctx).unwrap_or_default();
  let facts = Facts {
    kind: card.kind,
    in_library: in_library(&library, card),
    switchable: switch_offered(playlist_manage::playing(ctx).as_deref(), &card.uri),
  };
  let managed = playlist_manage::playlist_of(ctx, card);
  let palette = *palette;
  Popup::menu(response)
    .open_memory(command)
    .at_pointer_fixed()
    .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
    .style(menu::popup_style(palette))
    .gap(2.0)
    .show(|ui| {
      ui.set_width(menu::MENU_WIDTH);
      let row = |ui: &mut Ui, key: &str, icon: Icon, label: &str| {
        menu::menu_row(
          ui,
          &palette,
          ui.scope_id().with(key),
          Some((icon, palette.text_2)),
          label,
          false,
        )
        .clicked()
      };
      let expanded_id = ui.scope_id().with("folders-open");
      for entry in entries(facts) {
        let label = entry.label(card.kind);
        if !row(ui, label, entry.icon(), label) {
          continue;
        }
        note_menu_click(ui.ctx());
        match entry {
          Entry::CopyLink => {
            if let Some(link) = crate::core::share_link::share_link(&card.uri) {
              ui.ctx().copy_text(link);
            }
            ui.close();
          }
          Entry::MoveToFolder => {
            let was = ui
              .data(|d| d.get_temp::<bool>(expanded_id))
              .unwrap_or(false);
            ui.data_mut(|d| d.insert_temp(expanded_id, !was));
          }
          Entry::SwitchContext => {
            let preview = playlist_manage::held_list(ui.ctx(), &card.uri)
              .map(|view| switch_preview(&view, 0..view.len()))
              .unwrap_or_default();
            let (uri, name) = (card.uri.clone(), card.name.clone());
            let command = switch_command(uri, name, SwitchStart::Context, preview);
            pending::push(ui.ctx(), vec![command]);
            ui.close();
          }
          _ => {
            pending::push(ui.ctx(), commands(entry, card));
            ui.close();
          }
        }
      }
      if ui
        .data(|d| d.get_temp::<bool>(expanded_id))
        .unwrap_or(false)
      {
        let mut targets = vec![(None, "Library (top level)".to_owned(), 0)];
        targets.extend(
          folders(&library)
            .into_iter()
            .map(|(uri, name, depth)| (Some(uri), name, depth)),
        );
        for (target, name, depth) in targets {
          let label = format!("{}{}", "   ".repeat(depth + 1), name);
          if row(ui, &format!("to-{name}-{depth}"), Icon::Folder, &label) {
            pending::push(ui.ctx(), vec![move_to(&card.uri, target.as_deref())]);
            note_menu_click(ui.ctx());
            ui.close();
          }
        }
      }
      if let Some(playlist) = managed {
        for item in playlist_manage::items(playlist.owned) {
          if row(ui, item.label(), item.icon(), item.label()) {
            playlist_manage::ask(ui.ctx(), item.ask_for(playlist.clone()));
            note_menu_click(ui.ctx());
            ui.close();
          }
        }
      }
      if let Some(url) = card.image_url.as_deref().filter(|u| !u.is_empty()) {
        if row(ui, "open-image", Icon::Expand, "Open image") {
          open_image(ui.ctx(), url, &card.name);
          note_menu_click(ui.ctx());
          ui.close();
        }
      }
    });
}

#[cfg(test)]
mod tests {
  use super::*;

  fn f(kind: CardKind, in_library: bool) -> Facts {
    Facts {
      kind,
      in_library,
      switchable: false,
    }
  }

  fn card(kind: CardKind, uri: &str) -> Card {
    Card {
      kind,
      uri: uri.into(),
      name: "N".into(),
      sub: String::new(),
      image_url: None,
      pinned: false,
    }
  }

  #[test]
  fn each_kind_lists_what_it_can_do_in_its_state() {
    use Entry::*;
    assert_eq!(
      entries(f(CardKind::Album, false)),
      [Play, ShufflePlay, Keep, CopyLink]
    );
    assert_eq!(
      entries(f(CardKind::Album, true)),
      [Play, ShufflePlay, Drop, CopyLink]
    );
    assert_eq!(
      entries(f(CardKind::Artist, true)),
      [Play, ShufflePlay, Drop, CopyLink]
    );
    assert_eq!(entries(f(CardKind::Podcast, false)), [Play, Keep, CopyLink]);
    assert_eq!(
      entries(f(CardKind::Playlist, true)),
      [Play, ShufflePlay, CopyLink, MoveToFolder]
    );
    assert_eq!(
      entries(f(CardKind::Playlist, false)),
      [Play, ShufflePlay, Keep, CopyLink]
    );
    assert!(entries(f(CardKind::Folder, true)).is_empty());
  }

  #[test]
  fn switch_context_is_listed_after_shuffle_for_a_playlist_or_album_while_something_else_plays() {
    use Entry::*;
    let on = |kind, in_library| Facts {
      switchable: true,
      ..f(kind, in_library)
    };
    assert_eq!(
      entries(on(CardKind::Playlist, true)),
      [Play, ShufflePlay, SwitchContext, CopyLink, MoveToFolder]
    );
    assert_eq!(
      entries(on(CardKind::Album, false)),
      [Play, ShufflePlay, SwitchContext, Keep, CopyLink]
    );
    assert!(!entries(on(CardKind::Artist, false)).contains(&SwitchContext));
    assert!(!entries(on(CardKind::Podcast, false)).contains(&SwitchContext));
    assert!(!entries(f(CardKind::Playlist, true)).contains(&SwitchContext));
  }

  #[test]
  fn switch_context_sends_the_uri_and_the_name() {
    let c = card(CardKind::Playlist, "spotify:playlist:p");
    assert_eq!(
      commands(Entry::SwitchContext, &c),
      vec![Command::Call(Call::SwitchContext {
        uri: "spotify:playlist:p".into(),
        name: "N".into(),
        start: SwitchStart::Context,
        preview: Vec::new(),
      })]
    );
    assert_eq!(
      Entry::SwitchContext.label(CardKind::Playlist),
      "Switch context to playlist"
    );
    assert_eq!(
      Entry::SwitchContext.label(CardKind::Album),
      "Switch context to album"
    );
  }

  #[test]
  fn the_labels_follow_the_kind() {
    assert_eq!(Entry::Keep.label(CardKind::Artist), "Follow");
    assert_eq!(Entry::Drop.label(CardKind::Artist), "Unfollow");
    assert_eq!(Entry::Keep.label(CardKind::Album), "Save to your library");
    assert_eq!(Entry::Drop.label(CardKind::Album), "Remove from library");
  }

  #[test]
  fn shuffle_play_switches_shuffle_on_before_playing_the_context() {
    let c = card(CardKind::Album, "spotify:album:abc");
    assert_eq!(
      commands(Entry::ShufflePlay, &c),
      vec![
        Command::act(Action::SetShuffle(true)),
        Command::act(Action::PlayContext {
          uri: "spotify:album:abc".into(),
          offset: None
        })
      ]
    );
    assert_eq!(
      commands(Entry::Drop, &c),
      vec![Command::act(Action::UnsaveAlbum("abc".into()))]
    );
    let a = card(CardKind::Artist, "spotify:artist:zzz");
    assert_eq!(
      commands(Entry::Keep, &a),
      vec![Command::act(Action::FollowArtist("zzz".into()))]
    );
  }

  #[test]
  fn the_folder_list_is_depth_first_with_depths_and_a_move_names_its_target() {
    let node = |kind, uri: &str, children| Node {
      card: card(kind, uri),
      children,
    };
    let library = LibraryView {
      playlists: vec![
        node(
          CardKind::Folder,
          "spotify:folder:1",
          vec![node(CardKind::Folder, "spotify:folder:2", vec![])],
        ),
        node(CardKind::Playlist, "spotify:playlist:p", vec![]),
      ],
      ..LibraryView::default()
    };
    assert_eq!(
      folders(&library)
        .iter()
        .map(|(u, _, d)| (u.as_str(), *d))
        .collect::<Vec<_>>(),
      [("spotify:folder:1", 0), ("spotify:folder:2", 1)]
    );
    assert_eq!(
      move_to("spotify:playlist:p", Some("spotify:folder:2")),
      Command::Call(Call::MoveLibraryItem {
        item: "spotify:playlist:p".into(),
        before: None,
        into: Some("spotify:folder:2".into())
      })
    );
  }

  #[test]
  fn switch_context_is_offered_whatever_plays_but_not_for_the_list_itself() {
    use crate::egui_ui::model::{NowPlaying, PlaybackView};
    let playing = |context: Option<&str>, uri: &str| Snapshot {
      playback: std::sync::Arc::new(PlaybackView {
        item: Some(NowPlaying {
          uri: Some(uri.into()),
          ..NowPlaying::default()
        }),
        context_uri: context.map(str::to_owned),
        ..PlaybackView::default()
      }),
      ..Snapshot::default()
    };
    let identity = |context, uri| playing_identity(&playing(context, uri));
    assert_eq!(identity(None, "spotify:track:t").as_deref(), Some(""));
    assert_eq!(
      identity(None, "file:///a.mp3").as_deref(),
      Some(LOCAL_TARGET)
    );
    assert_eq!(
      identity(Some("spotify:user:me:collection"), "spotify:track:t").as_deref(),
      Some(LIKED_TARGET)
    );
    assert_eq!(playing_identity(&Snapshot::default()), None);
    let p = "spotify:playlist:p";
    assert!(switch_offered(Some(""), p));
    assert!(switch_offered(Some(LOCAL_TARGET), p));
    assert!(!switch_offered(Some(p), p));
    assert!(!switch_offered(None, p));
    assert_eq!(
      switch_label(LIKED_TARGET, CardKind::Playlist),
      "Switch context to Liked Songs"
    );
  }
}
