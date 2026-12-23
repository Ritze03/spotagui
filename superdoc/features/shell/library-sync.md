# Library sync: how the lists recover and stay current

What asks for the user's account, playlists, albums, artists, podcasts and new liked songs, and when. Code: `src/runtime/library_sync.rs` (off the pump), `src/runtime/egui.rs` (`serve_until_quit`, `load`), `core/app/library_settle.rs` (what an older answer may not undo), `egui_ui/catalogue.rs:library_view`.

## After a start without network

- `CatchUp`: while the session is connected and the account, the playlists, the first page of albums, artists or shows, or the Made For You shelves never loaded (`incomplete`), it tries again after 30 s, then 60 s, 120 s, ...
- One silent `GET me` goes ahead (`reachable`), beside the pump. Only when it is answered are the missing parts asked for (`ask_missing`). *Why:* a failed load shows an error, and a connection that must time out would hold up play and pause on the serial pump; a window that waits for the network must do neither.
- While Spotify does not answer the pause stays at most 5 minutes, so the window is current soon after the network is back. When it answers but a part still fails, the pauses grow without a limit, because each of those tries shows its error.

## Changes made on another device

- **Playlists:** `Load::Library` (the Library was opened, at most once a minute) sends `GetPlaylists` with the first pages of the saved lists. Following a playlist sends it too.
- **No flicker:** page one of a refresh only fills an *empty* playlist list in the engine (`get_current_user_playlists`); over a whole one the old list stays until the refresh is through. *Why:* `all_playlists` also names and dresses the playing context and the open playlist, so a list cut to 50 took those away for a moment, now that a refresh runs at every visit. The Library's own hold is on [library-ordering](../pages/library-ordering.md).
- **An older answer does not undo an own edit:** a rename is laid over every fetched list from the moment it is sent, a deletion from the moment Spotify did it, until a refresh that *began* after the answer (`App::note_playlist_renamed`, `note_rename_answered`, `note_playlist_deleted`, `keep_own_edits`). Such an answered edit counts like an answered library move, so the Library holds its picture until that refresh is in. A new playlist needs nothing: it is only listed by the refresh its creation asks for, which supersedes an older one.
- **Liked songs:** when the engine learns that a song is liked that it did not know of (a heart, the menu, or the liked check of a playing or listed song that was liked on a phone) and the Liked Songs are loaded, `Reads::new_likes` reads the top of the list down to a song the pages hold and `App::merge_new_likes` puts that on top. *Why not reload:* the open page would start over at its first page. Songs taken out since leave the pages in the same step, because Spotify's count no longer has them. A song Spotify does not list yet is looked for once more after 2 s. A like nobody told the engine of still shows only when the page is opened.

## Albums, artists and podcasts are read whole

- While one of these sections is on screen and its list has more, the page sends `Action::LoadMore` (at once, then every 5 s while it is not whole). The runtime takes it before the engine does and starts one detached walk per list (`Reads::rest_of`) that reads every remaining page. After a failure the walk rests 30 s.
- *Why whole:* the filter and the Name sort work on the whole list and answered wrongly for what was not scrolled to, and the card menu offered "Save to your library" for an album from a later page. *Why only the section on screen:* a large library is dozens of requests.
- A refresh starts the engine's list over at 50. `catalogue.rs:with_rest` keeps the cards shown before behind the new ones until the list is whole, less what the user took out here (`App::library_dropped`). *Why:* the grid must not jump and the card menu must not change its mind at each refresh. A thing removed on another device leaves when the list is whole again, so for a list longer than one page the next time its section is open.
- A page that arrives after the list was started over is dropped (`next_page` compares the mark).

## A list that plays while its page loads

`Reads::grow_playing` hands the later rows to the running list and reads on where the page's loader stopped: [sort-play](../pages/sort-play.md), "A page that is still loading".

## Known limits

- Everything here was tested against a local stand-in for Spotify only.
- The lists follow another device when the Library is opened, not while it stays open.

## Tests

`library_sync.rs` (the pauses, what counts as missing, a walk through a restart, a new like), `library_settle.rs` (own renames and deletions, the merge), `infra/network/library.rs` (page one over an empty and a whole list, follow), `catalogue.rs` (a list that starts over), `runtime/egui.rs` (`Load::Library`, the marks), `playlist_edits.rs`, `pages/library.rs`.
