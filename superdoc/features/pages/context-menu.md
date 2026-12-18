# Context menu — the right-click menu of a track or episode row

Spotify's row menu in Spotify's order: Add to playlist, Like, Play next, Add to queue, the removals, then Go to artist, Go to album and Share. What the menu lists and what each entry sends are plain functions; `draw.rs` only paints them with egui's popup and submenu machinery.

## How it works

- Folder `src/egui_ui/menu/`: `mod.rs` (`Subject`, `Place`, `Entry`, `Act`, `Outcome`, `entries`, `run`, `share_link`), `draw.rs` (`show`, `is_open`, `Env`, `body`, `sub_body`, `playlists`, `copy_row`, and `row`, which the collection page's "…" popup reuses), `tests.rs`, `draw_tests.rs`.
- A call site builds a `Subject` (the row's URI, title, the `TrackInfo` when it is a track, and whether it is liked) and a `Place`, then calls `menu::show(&response, key, &env, build)`; `build` runs once per opening (first open frame) and `show` keeps its `(Subject, Place)` in egui temp data until the next opening (`reset`). *Why:* the menu acts on what was right-clicked, even if the song (or a list row) changes while it is open. It returns an `Outcome { commands, open, copy }`: commands go to the engine, `open` is a `Card` the caller turns into a page with `Pick::page`, `copy` text is handed to the clipboard inside `show`.
- Call sites: the [track table](track-table.md) (`table.rs` `menu_of`: `Place::Playlist { uri, editable, position }`, `Album(id)`, `Liked`, `Artist`, `Show`), the Queue and History lists of the now column (`src/egui_ui/now/lists.rs`: `Place::Queue { position, removable }`, `Place::History`), search result tracks in the [omnibox](omnibox.md) (`Place::Search`, key flag always false), and the playing track's cover and title in the left column, the bar and the small layout (`Place::Playing`, `now/playing.rs:song_menu`; no list entries).
- Entry list (`entries`), in this order and only when they apply:
  1. Add to playlist (submenu) and Like / Remove from Liked Songs: only for a Spotify track (`spotify:track:` URI).
  2. Play next (`Icon::Next`): a row that carries a whole `TrackInfo` with a URI, so no episode; not on `Place::Playing`. Directly above Add to queue. *Why there:* it is the sooner of the two, so it reads first. Spotify's desktop client has no Play next entry that could be checked, so the spot is our choice. *Why not on the playing track:* it is the track that plays now; "next" for it would only replay it, and the Queue and History rows cover that case.
  3. Add to queue: any row with a URI.
  4. Remove from this playlist: a track in a `Place::Playlist` that is `editable` with a known `position`.
  5. Remove from queue: `Place::Queue { removable: true }` (only what the app queued itself, i.e. the native queue; the Spotify queue is not removable).
  6. Go to artist: artists that carry an id; one is a plain line, several a submenu. Go to album: when the track has an album id, but not on that album's own page (`Place::Album(own)` hides it).
  7. Track info: opens the [Track info](track-info.md) dialog; only for a Spotify track. In group 1, after Go to album.
  7b. A local song (only with the Local files switches on; "Add to playlist" also needs "Allow adding local songs", `Subject::can_add_to_playlist`; `file:` uri, `Place::Local` on its own page, or a playing or queued file) gets Add to playlist, Play next and Add to queue. Add to playlist is gated by `Subject::playlist_uri` (`model::playlist_uri_of`: the `spotify:local:...` entry built from its tags; it is what every add sends, never the `file:` uri); "New playlist" is not in the picker while a local song is among the tracks (the engine would lose it). Like and Track info need a Spotify track, Go to has no ids, and "Show cover" is left out for a `localcover:` key. A **local row of a Spotify playlist** (`Subject::of_local_row`) plays and queues as its matched file (no Play next / Add to queue with no file), has Add to playlist with its own entry, and "Remove from this playlist" when the playlist is editable (`Act::RemoveFromPlaylist` -> `edit::removal_commands`: `Call::RemoveAt`). See [local-files](local-files.md).
  8. Share (submenu with "Copy song link" / "Copy episode link"): `share_link` builds `https://open.spotify.com/track|episode/<id>` and rejects local files and other sources.
  A divider separates group 0 (library changes) from group 1 (where to go). An empty list shows "Nothing to do with this one."
- What each choice sends (`run`):

| Choice | Result |
| --- | --- |
| Add to playlist -> a playlist | `Action::AddTrackToPlaylist { playlist, track }` |
| Add to playlist -> New playlist | `Action::CreatePlaylist { name: <track title>, track_uris: [track] }` |
| Like | `Action::ToggleSaveTrack(uri)` either way |
| Play next | `Call::QueueNext(vec![track])` (`App::queue_next_many`: the track goes in front of the [own queue](../../../src/infra/queue/AGENTS.md)) |
| Add to queue | `middle_click_command`: `Action::QueueTrack(track)` when the whole track is known, else `Action::AddToQueue(uri)` |
| Remove from this playlist | `Action::RemoveTrackFromPlaylist { playlist, track, position }` |
| Remove from queue | `Action::RemoveFromQueue { uri, position }` |
| Go to artist / album | no command: `Outcome.open` is a `Card` (kind Artist with sub "Artist", or Album with the track's cover) |
| A group (several selected rows) | the single-track command per row, in list order (Play next: one `Call::QueueNext` with the tracks in row order, episodes left out); removals last position first; see [selection](../shell/selection.md) |
| Copy link | clipboard only; the row reads "Copied" for 0.7 s (`FLASH`) and then the menu closes |

- Several selected rows: `Subject::group` (`Member { subject, position, removable }`, `Subject::of_group`) makes the menu a list menu headed "N tracks": Add to playlist, Like (Remove from Liked when all are liked), Play next (when any row is a track), Add to queue, Remove from this playlist, Remove from queue; nothing about one track (no Go to, Cover, Share). `entries` and `run` branch on `group` first. Details in [selection](../shell/selection.md).
- Ctrl+click on a playlist in "Add to playlist" (`keeps_open`): adds (or removes, on a checked one) and keeps the menu open; a check mark means the playlist holds the track(s), a dim one some of them (membership record, see [playlist-editing](playlist-editing.md)). A plain click on a full check mark adds another copy; only Ctrl+click takes the track out (`draw.rs:pick_for`). *Why:* a History or Queue row usually comes from the playing playlist, so that playlist is always fully checked, and the plain click used to remove the track: "I can't add to the playing playlist". Spotify allows duplicates. Every call site (History, Queue, Playing, Search, tables, "N tracks", the collection picker) shares `playlist_row`, so all had it; the submenu never hid the playing playlist (only a table's own page).
- Icons (`Entry::icon`): Add to playlist `Plus`, Like a heart, Play next `Next`, Add to queue `AddToQueue`, removals `Minus` / `Close`, Go to artist `Users`, Go to album `Folder` (the row's hover action uses it too), Share `Share` (generated, an arrow leaving a box: `icons.rs:share_paths`) so it differs from its child "Copy song link" (`Copy`).
- Narrow windows (`draw.rs` `narrow`, `NARROW_BELOW` = both popups' widths, their gap and margins, about 550 px): a submenu has no room beside its parent and used to open on top of it. Then the submenu replaces the list in the same popup: clicking (or Enter on) an entry with a submenu stores its index (`level_id`), `drilled_ui` draws a first row "‹ Back" and the submenu's content (`sub_body`); Escape (consumed in `drilled_ui` before the popup sees it) or Back returns to the list, a second Escape closes the menu. Wider windows keep the submenus beside the list.
- Keyboard: arrow keys walk the list through egui's own menu navigation. An arrow landing on "Add to playlist" opens its submenu without entering it, and the filter must not take the focus then (`by_arrow` in `entry_ui`: the row has focus and the pointer is not on it); Right or Enter enter the submenu (egui focuses its first widget, the filter), a pointer opening it focuses the filter at once. Left closes it.
- The playlist submenu (`playlists`): a "Find a playlist" field focused on open (when `grab`), "New playlist" first, then the playlists in `LibraryView.editable` (own and collaborative) minus the page's own, scrolling at 260 px; "You have no playlist to add to." / "No playlist matches." when empty (inset like the rows' labels).

## Using it

- Opening: a secondary click on the row. *Why:* the press is read from pointer input (`input.pointer.button_clicked(Secondary)` together with `response.contains_pointer()`), not from the row's response, because a label inside the row (a truncated title) swallowed the hover while the pointer was still on the row (comment in `draw.rs` `show`).
- From the keyboard (collection table only): the Menu key or Shift+F10 opens the menu of the selected (clicked) row, placed beside the row (`left + 56`, vertical centre) instead of at the pointer; read in `collection::show` and gated on no text field being focused.
- The popup opens at the pointer, flips and clamps inside the window, closes on a click outside or Escape (`PopupCloseBehavior::CloseOnClickOutside`), and only one is open at a time. A left click on the row while open closes it. While open the row stays in its hover state (`is_open`). Style is the mock's `.morem` (popup colour, hairline, 10 px radius, 36 px rows, 244 px wide, submenus 264 px).
- The omnibox keeps its dropdown while any menu popup is open, because clicking inside the menu takes the box's focus.

Add to playlist: the filter also matches folder names (`menu/draw.rs:filter_matches`).

## Left out on purpose

Not listed, because nothing in the engine backs them: Hide in this album, Exclude from your taste profile, Start a Jam, Sleep timer, View credits. Go to song radio is also absent: the engine can seed radio from a track, but only the terminal UI has a page that shows the result (module doc of `menu/mod.rs`). An episode subject has no `TrackInfo`, so it has no artist, album or show id to go to and its menu is only Add to queue and its own link (no Play next: the own queue holds tracks); episodes also get no Like or playlist entries.

## States and invariants

- `tests.rs` pins: `a_row_of_an_editable_playlist_offers_the_removal_after_the_queue_in_spotifys_order`, `a_row_of_a_playlist_that_cannot_be_edited_has_no_removal`, `an_albums_row_has_no_go_to_album_on_that_albums_own_page_only`, `a_row_without_an_album_target_or_artist_ids_hides_those_lines`, `the_liked_line_follows_the_tracks_liked_state`, `a_queue_row_offers_its_removal_only_when_the_app_queued_it`, `a_history_row_has_no_removal_at_all`, `play_next_sits_right_above_add_to_queue_at_every_place_but_the_playing_track`, `an_episode_has_no_play_next`, `play_next_sends_the_whole_track_in_one_call`, `a_group_plays_next_in_one_call_with_its_tracks_in_row_order_and_skips_episodes`, `an_episode_offers_the_queue_and_its_own_link_and_nothing_for_playlists_or_likes`, `one_artist_is_a_plain_line_and_several_are_a_submenu`, `share_links_are_built_from_the_uri_and_skipped_for_local_and_other_sources`, plus one test per `run` result (add, new playlist, like, queue, remove, queue removal, go to, copy link sends nothing).
- `draw_tests.rs` (headless context, injected key events): `a_window_narrower_than_both_popups_side_by_side_is_narrow`, `arrow_keys_walk_past_add_to_playlist_without_the_filter_taking_the_focus`, `right_opens_the_playlist_submenu_and_the_filter_takes_the_typing`, `a_narrow_window_shows_the_submenu_in_place_with_back_and_escape_goes_back_first`, `a_wide_window_keeps_the_submenu_beside_the_list`. `widgets/icons.rs` `tests`: `the_share_icons_box_and_arrow_are_centred_together_on_the_viewbox`.
- `table.rs` `tests` `a_row_menu_knows_its_place_and_its_removal_position`.

## Known limits

- Cards on Home and Library tiles have a menu only when they are a library playlist (Rename, Edit description, Delete or Remove from library, Open image; [playlist-management.md](playlist-management.md)); Home's made-for-you cards, albums, artists and shows have none.

## Related links

- [Track table](track-table.md), [Collection page](collection.md), [Omnibox](omnibox.md)
- [Now column](../shell/now-column.md) (Queue and History lists)
- [Architecture overview](../../architecture/overview.md); the shared `Action` vocabulary is described in the root `AGENTS.md`
