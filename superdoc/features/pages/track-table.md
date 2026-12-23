# Track table — the virtualised row table of a collection page

The sticky-header table under the hero of a [collection page](collection.md): 54 px rows with a number or the playing bars, cover, title and artists, album, time and hover actions. Only rows in view are built, so a playlist of thousands scrolls like a short one. Sorting, filtering and every command a row sends are plain functions, tested without a window.

## How it works

- File: `src/egui_ui/pages/table.rs` (`show`, `row`, `actions`, `head_row`, `order`, `play`, `queue`, `like`, `add_to_playlist`, `remove`, `menu_of`, `Cols`, `number_width`, `row_number`, `duration_text`). The caller is `collection::show`, which passes a `Props` (view, the shown row indices, sort, liked set, playing item, library, menu key).
- Data: the `CollectionView` of the page and `view.line(index)` (`model.rs` `Line`): title, sub (artists, or release date for an episode), album (or description for an episode), duration, cover URL (a row without its own falls back to the page's picture only on an album page, where every track shares the cover, and on a show page for its episodes; elsewhere it stays empty and the row draws the placeholder, so an image-less playlist's mosaic or an artist's photo is never a track's thumbnail), URI, id. Rows are indices into the view; `shown` is the filtered and sorted order (`order`).
- Rows: `ROW = 54`, header `HEAD = 34` (sticky: it follows the clip top and stops at the table's end). Rows first-1..last+1 around the clip are drawn, the rest is spacers; `Out.built_to` tells the page how far it built (it drives paging).
- Columns (`Cols::cells`): number, title (2fr), album (1.2fr), time, actions, gap 10, side padding 10. The album column exists only when the table is at least `WIDE = 640` px wide and the page is not an album or an artist (their rows share one album). For a show the album cell is the episode description and the header says "Description".
- Number column: `number_width(rows)` is `digits * 8 + 12` with at least two digits, from the whole list's count (`max(view.total, loaded rows)`), so loading more rows never moves the column and the play triangle always fits. Digits are painted one by one in 8 px cells (`paint_number`) so the column does not shift with the font's digit widths. An album row shows its own track number when it has one (`row_number`), every other row its place in the shown order.
- Hover slot: under the pointer the number becomes a play triangle (a pause or play glyph on the playing row); the slot is its own click target. The playing row (URI equals `Props.playing`) shows three moving bars in the highlight colour instead of its number, asking for a repaint every 100 ms (`BARS_FRAME`, ten frames a second) only while it plays and only while the bars are on screen (`bars_wake`: a playing row scrolled out of view asks for none); paused, it shows its number in the highlight colour (`number_cell`, so an idle window repaints nothing).
- Header (`head_row`): the sorted column's arrow (`sort_arrow`) sits after its label; `#` is right aligned over the digits, so its arrow (descending only: the default order shows none, as Spotify's list) goes before it. An artist's Popular has no header row at all (`has_header`: height 0, nothing sortable); the page's filter is hidden too ([collection.md](collection.md)).
- Artist pages draw only the first 5 rows (10 after "See more") of the table, under a "Popular" heading; `shown` is still the whole filtered and sorted list, and a click plays from it ([artist.md](artist.md)).
- Row selection: a shared multi-selection ([selection](../shell/selection.md)): click, Ctrl+click, Shift+click, Ctrl+A, Escape; selected rows are drawn in the `raised_hover` fill. `collection::State.selected` is only the cursor (the row last clicked: Enter plays it, the menu key opens its menu). `Props.select_all` carries Ctrl+A from the page.

## Using it

| Gesture | Result |
| --- | --- |
| Click the number slot on another row | `Out.play = Some(at)`, same as a double click |
| Click the number slot on the playing row | `Command::act(Action::TogglePlayback)` (not a restart) |
| Click an artist or album name | `Out.open`: that page's `Card`; only the name's own text is the link (underlined on hover), the rest of the cell is the row's. The album name is plain text without an `album_id`, for a local or non-Spotify track and for a show's description (`album_card`) |
| Click, Ctrl+click, Shift+click a row | selects (only it / toggles it / the range from the anchor); drag moves the selection |
| Double click a row | `Out.play`; the page then calls `table::play` |
| Enter (no text field focused) | plays the selected row |
| Middle click, or the queue button | `table::queue`: `Action::QueueTrack(track)` for a track, `Action::AddToQueue(uri)` for an episode |
| Heart (own button, 28 px) | `Call::SetLiked` with the opposite of what the row shows (*why:* a toggle did the opposite when the row was out of date); always visible when liked, fading in on hover otherwise; only Spotify tracks (`spotify:track:`) |
| Folder button | opens the playlist picker (collection page, `Popup::Add`) -> `Action::AddTrackToPlaylist` |
| Minus button | `Action::RemoveTrackFromPlaylist { playlist, track, position }`, only when `view.editable` and the row has a position |
| Secondary click, Menu key, Shift+F10 | the [context menu](context-menu.md) |
| Secondary click anywhere on the header bar (labels, gaps, the `#` column) | resets the sort to the list's own order (`Out.reset_sort`, the page sets `Sort::default()`) |
| Click a header cell | sorts by that column: a new column ascending, the same column flips direction (`Sort::clicked`); `Sort::default()` (number, ascending) is the engine's order |

- `play(view, shown, at, reordered, sort)`: an untouched playlist or album plays the track inside its context (`Action::PlayTrackInContext { context, track }`, so the rest follows, even with shuffle on). Every other list of Spotify tracks (a **sorted or filtered playlist or album**, the Liked Songs, an artist's top tracks, the search page's songs) sends `Call::PlaySorted(SortedStart { context, tracks, offset, sort })`: `tracks` is `table::play_order(view, shown)`, the shown rows with a uri exactly as drawn, `context` the playlist or album (none for the others), `sort` = `table.rs:sort_criteria` as a hint only. The engine's sorted session keeps that order for every next song: see [sort-play.md](sort-play.md). A show and the [Local files](local-files.md) list play the shown URIs (`Action::PlayUris { uris, offset }`); the offset counts only rows that have a URI. A **playlist that holds a local row** (`CollectionView.locals`, [local-files](local-files.md)) is handled first (`table.rs:mixed_start`): a click on any playable row sends `Call::PlayMixed` (the order as shown, the clicked entry; the engine plays the whole list in order, inserting the files); a page that holds only part of the playlist does this for a local row only and plays a Spotify row as described here; an unmatched local row sends a notice with the reason and plays nothing. It is drawn grey while it has neither a Spotify uri nor a matched file (`Line::is_playable`), shows the file's cover when matched, and the playing mark follows its file. *Why one list:* `order` makes the rows the table draws and every start hands over that same list, so the shown order and the played order cannot drift (before, the window sorted and the player sorted again by its own rules; [sort-play.md](sort-play.md) says per sort key what went wrong). Engine side of a context start: `App::start_playback_uris_in_context` dispatches `StartPlayback(None, Some(uris), offset)` and remembers the context for exactly that list (`App::ordered_start_context`); `Network::start_playback` adds it to the remote-device body as `context_uri` beside `uris` (`with_context_uri`), and `infra/spotify/player.rs:play_command` turns that into a connect-state context `{uri, url: "context://<uri>", pages: [shown order]}` with `skip_to` `track_uri` + `track_index`, plus `{"sorting.criteria": "<sort>", "filtering.predicate": ""}` in its metadata when there is a sort. *Why a context at all:* Soloist silently drops a context-less track list (a click did nothing). Soloist does not keep our pages (issue #10: it resolves the playlist by uri), which is why the session, not the player, decides each next song.
- The page's **Play and Shuffle** buttons (`collection::play_shown`) play the shown order too: in the list's own order they play the context as before (`play_all`), sorted or filtered they send what a click on the first playable row would (Shuffle: shuffle on, then a random shown row); a playlist with local songs sends `table::mixed_first_shown` with the shown order. Card play buttons on Home and Library still play the context in its own order.
- Filter: every whitespace-separated word must occur in title, artists or album, case-insensitive; it composes with sort. Title and album sort case-insensitively; time sorts by duration.
- Rows without a URI draw the title in the faint text colour and send nothing.

- The header takes its clicks over its whole rect: `head_row` registers a bar-wide `Sense::click()` after the rows (later widgets win the hit test), the label cells above it. *Why:* a sticky header sits over rows; before, a press in a gap between labels reached the row below (selected it, opened its menu). Two details: the row's secondary-click select reads `hovered()`, not `contains_pointer()` (which also holds a covered row), and a row skips `menu::show` for a press inside the header rect unless its menu is already open. Test: `a_click_on_the_header_over_scrolled_rows_reaches_no_row`; reset: `a_right_click_anywhere_on_the_header_bar_resets_the_sort_and_one_on_a_row_does_not`.

## Layout rules and the 360 px case

- Under 640 px the album column goes and the actions shrink to the heart only (`Cols::new`: `actions = ICON`, time 48 instead of 52); queue, folder and minus buttons are then not reachable by pointer except through the context menu and middle click. Wide tables reserve four 28 px action slots (`actions = 4` in `show`, a fixed column so Time sits at the same x on every page; the comment calls it the mock's 104 px, the code's slots add up to 112).
- At 360 px window width the table is about 320 px: every column, Time included, must end inside the row, the number column must end before the title starts, and the title must keep more than 100 px, for 9, 240 and 1000 rows alike (test below). The small layout's 360 px floor is `layout.rs` `MIN_WINDOW` (320 x 400 window).

## Invariants pinned by tests (`table.rs` `tests`)

`sorting_by_a_column_orders_the_rows_and_a_second_click_reverses_them`, `for_every_sort_and_direction_the_played_order_is_the_shown_order_from_every_row`, `the_play_button_of_a_sorted_table_plays_the_shown_order_from_its_first_row`, `filtering_keeps_the_rows_holding_every_word_in_the_title_artists_or_album`, `double_clicking_a_row_of_an_untouched_playlist_plays_it_inside_its_context`, `a_sorted_or_filtered_list_plays_the_uris_in_the_order_shown_from_the_row`, `a_middle_click_or_the_queue_button_queues_the_track_and_an_episode_by_its_uri`, `the_heart_saves_the_track_and_adding_names_the_playlist_and_the_track`, `removing_sends_the_tracks_position_in_the_playlist_and_only_from_an_editable_one`, `the_album_column_goes_when_the_table_is_narrow_and_the_title_takes_its_room`, `the_number_column_is_sized_from_the_row_count_and_never_shifts_within_a_list`, `an_album_row_shows_its_track_number_and_other_rows_their_place_in_the_list`, `at_360_wide_every_column_including_time_ends_inside_the_row`, `a_click_on_the_hover_play_slot_plays_that_row_as_a_double_click_would`, `the_slot_of_the_playing_row_toggles_playback_instead_of_restarting_it`, `a_row_menu_knows_its_place_and_its_removal_position`, `the_hash_header_shows_no_arrow_in_the_default_order_and_the_others_show_the_sorted_one`, `a_paused_playing_row_shows_its_number_lit_and_only_a_playing_one_shows_the_bars`, `an_artists_popular_list_has_no_header_row_so_its_first_row_starts_at_the_top`, `a_rows_artist_opens_the_page_of_the_id_in_the_tracks_credits`, `clicking_an_album_name_opens_the_albums_page_without_starting_playback`, `clicking_beside_an_album_name_selects_the_row_and_opens_nothing`, `an_album_name_without_a_spotify_album_id_opens_nothing`; `model.rs` `tests`: `a_row_without_a_cover_of_its_own_falls_back_to_the_page_picture_only_on_album_and_show_pages`. The pointer tests drive a headless egui context through `Rig` in the same file.

## List keys

`Props.keys` carries the page's Delete / Ctrl+C / Ctrl+X / Ctrl+V result out of the table (`table::keyed`, `delete_rows`); the page sends the commands. Rules and tests: [track-clipboard.md](track-clipboard.md).

## Header colour

The header row blends into the page: `table.rs:head_fill` mixes `window_top` to `window_bottom`
by the row's height in the page, so there is no darker bar on any table. The hairline and muted
text stay. Test: `the_header_takes_the_pages_surface_colour_not_a_darker_bar`. A row's cover
thumbnail keeps the song menu and has "Show cover" in it (`menu/mod.rs:Entry::ShowCover`).

## Remembered sort

Each collection page opens in the sort it was last left in (a header column and direction), across page changes and launches: a playlist sorted by Added, descending opens newest first next time, and another playlist keeps its own order. Albums, shows and the Liked Songs are remembered the same way.

- Only the window's view is ordered. The playlist on Spotify is never reordered (no engine call), so other clients and the playlist's own order are untouched. *Why:* the user wants the window to remember how each playlist is shown, as Spotify's own per-playlist sort does, without changing the playlist.
- Store: `settings.yml` `collection_sorts`, a map from `collection::sort_key` (`playlist:<uri>`, `album:<id>`, `podcast:<id>`, `liked`) to a `table::Sort` (`{column: added, ascending: false}`). A page in its own order has no entry; a damaged entry is dropped alone (`settings::lenient_sorts`). See [settings-and-remembered-state.md](../shell/settings-and-remembered-state.md).
- Flow: the window feeds the map to the page state each frame (`pages::State::set_remembered_sorts`, from `Window::new` and `Window::ui`); `collection::State::sync` opens a page with its entry; at the end of `collection::show`, `State::remember_sort` sends `Command::RememberSort(key, sort)` once the sort differs from the stored one, and `Window::dispatch` inserts it (or removes the entry for the own order). *Why per page, not one global setting:* a global sort would apply to every playlist opened afterwards.
- The filter is not remembered. Card Play buttons on Home and Library play the context in its own order.
- Tests (`collection.rs`): `a_sorted_playlist_opens_again_in_its_remembered_sort_and_the_own_order_forgets_it`, `the_remembered_sorts_fed_from_the_settings_decide_how_a_page_opens`; `settings.rs`: `a_remembered_sort_survives_a_round_trip_and_a_damaged_entry_is_dropped_alone`.

## Known limits

- Sorting is local to the loaded rows; with `has_more` the unloaded tail is not included until paged in. This holds for a remembered sort too: a long playlist reopened newest first sorts only the pages loaded so far.
- Drag reordering of an own playlist's rows (insertion line, move on drop): see [playlist-editing](playlist-editing.md).
- A middle click on a row queues it (`table::queue`); on a row that is one of several selected, it queues every selected row in list order (`table::queue_rows`, `select::middle_targets`). The History list does the same.

## Related links

- [Collection page](collection.md), [Artist page](artist.md), [Context menu](context-menu.md)
- [Architecture overview](../../architecture/overview.md) for `Command` and the snapshot views

## Added column

Playlist tables carry an "Added" column (when the engine knows the dates and the table is 840 wide or more): relative for the last month, then a short date; sortable like the others. Details and why: [track-info.md](track-info.md).
