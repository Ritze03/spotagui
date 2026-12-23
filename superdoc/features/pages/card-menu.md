# Card menu

The right-click menu of every cover card (Home, Library, search, the left column's Playlists rows). Code: `src/egui_ui/pages/card_menu.rs`.

- **Lines by kind** (`card_menu::entries`, pure): Play, Shuffle play (not for a podcast), Save to your library / Remove from library (album, show), Follow / Unfollow (artist), Copy link, and for a playlist the library holds "Move to folder". A playlist the library holds lists no remove line of its own: its Rename / Edit description / Delete (or Remove from library) rows come from `playlist_manage::items` below. A folder card has no menu. "Open image" ends the menu when the card has a picture.
- **What a line sends** (`card_menu::commands`): `PlayContext`; Shuffle play is `SetShuffle(true)` then `PlayContext`; save / follow use the existing `SaveAlbum`, `FollowArtist`, `SaveShow`, `FollowPlaylist` and their undo actions. Copy link uses `core::share_link`.
- **Move to folder** expands the folder list inside the same menu (the top level, then every folder depth-first, indented) and sends `Call::MoveLibraryItem` (`App::move_library_item`, UNVERIFIED on the wire). `edit::move_node` applies the move to the window's own library view at once; the engine's refetch settles it.
- **Why commands are parked:** a card cannot return commands, so the menu pushes them to `widgets::pending` (egui memory) and the shell takes them once a frame (`State::track_info`). *Why inline folders, not a popup submenu:* the menu is one egui popup of custom rows; a nested popup would need its own close handling against the outside-click rule.
- The playlist page's "..." menu also lists "Follow" for a playlist the library does not hold.
- Not built: "Go to song radio / artist radio": the engine's answer lands in the terminal's recommendations table and the window has no page for it. Albums and playlists have no "Add to queue" or "Play next" on a card (not cheap: a card has no tracks loaded; the collection page's More popup has both): the queue actions take tracks, and a card has none loaded.

Tests: `card_menu.rs` (lines per kind and state, labels, shuffle-play commands, folder list and move command), `edit.rs` (`move_node`).

## Switch context

"Switch context to playlist" / "...to album" sits after Shuffle play on a playlist or album card while a Spotify context plays and the card is not that context (`Facts::switchable`, from `playlist_manage::playing_context`). It sends `Call::SwitchContext` (`App::request_context_switch`): the playing track and the own queue finish first, then the card's context starts from its first track: at the end of the playing song (`queue_boundary`; after a song file `mixed_continue_after_local`), or at Next. That includes the last song of a list and lists spotagui orders itself, where no song of the player's own would follow (`src/core/app/context_switch.rs`). A second request replaces the first; playing anything else by hand cancels it. The Queue tab shows it as "Then: NAME" with a Cancel (`now/lists.rs:switch_heading`; `QueueView::switch`).

*Why:* "When im in a playlist, i should be able to right click another playlist and then 'Switch context to playlist', which switches to the other playlist, while letting the current song and queue finish before." (user, 2026-12-05). The start is a plain context start at the first boundary where the old continuation would play, so the old continuation's first moment is cut (the trade-off of the own queue's corrective start); Spotify's player cannot swap only the continuation.
