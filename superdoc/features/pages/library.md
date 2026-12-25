# Library — five sections of cards, folders, filter and sort

The saved music of the user as a grid of cover cards: Playlists (with Spotify's folders), Albums, Artists, Podcasts, and a Liked songs card.

## How it works

- File: `src/egui_ui/pages/library.rs` (`show`, `visible`, `level`, `bar`, `new_playlist`, `filter_field`, `sort_select`, `liked`, `rest_of`, `empty_text`). Cards come from `src/egui_ui/pages/card.rs` (see [Home](home.md)).
- Data: `Snapshot.library`, a `LibraryView` (`src/egui_ui/model.rs`): `playlists: Vec<Node>` (a tree: folders hold `children`), `albums`, `artists`, `podcasts` with `*_more` flags, `liked_total`, `editable` (URIs the user may add tracks to). Built by `catalogue::library_view` (`src/egui_ui/catalogue.rs`): the rootlist's folders when the engine has them, else a flat list in the engine sidebar's order; pinned playlists first either way. `catalogue::dress` then gives image-less playlist cards their remembered mosaic (see [playlist mosaics](../shell/playlist-mosaics.md)). Saved as page snapshot `PageKey::Library`.
- State (`library::State`, kept across frames): the section, filter text, sort, open-folder path (`folders`, URIs outermost first), `asked` (the section whose rest was last asked for, and when), and the new-playlist name field.
- Sections: `Section::{Playlists, Albums, Artists, Podcasts, Liked}`. Switching clears the filter, the folder path and the naming field.
- Folders: a folder card opens inside the page (path push); a "‹ Playlists · name" row pops one level. A path that no longer exists after a refresh falls back to the root (`level`). While a filter is typed, every playlist of every folder is searched and the folders themselves are skipped.
- Filter: lower-cased substring of the name or the quiet line (`sub`). Sort: `Sort::Library` (engine order, pinned first) or `Sort::Name` (case-insensitive; pinned stay first; stable). Neither applies to the Liked section.
- Layout: a `horizontal_wrapped` bar with the section switch (`prefs::segmented`), "New playlist" (Playlists only) and, at the right edge when at least `FILTER_SORT = 360` px remain on the row, the filter and sort; otherwise they get a row of their own below (a wrapping row: the sort select starts a third line when it does not fit beside the filter). The section switch is `prefs::segmented_within`: it shrinks its padding (14 down to 3 per side, `segment_pad`) to the row's width, so at 360 px the chips fit instead of running off the window. *Why:* a row wider than the ui widens it, and the grid read `available_width` after the bar, so the card columns were sized for the widened width; `show` now reads the page width before anything is drawn (`grid_width(page_width, scroll_bar)`) and the bar is given its own width. The grid is `Tile::Grid`, virtualised with `ScrollArea::show_rows` at a fixed row height, so thousands of cards only build what is visible.
- Paging: a visible Albums, Artists or Podcasts section whose `*_more` flag is set sends `Action::LoadMore(ListTarget::SavedAlbums | SavedArtists | SavedShows)`, with or without a hit of the filter, and the runtime reads the list to its end in the background (`rest_of`; how and why: [library-sync](../shell/library-sync.md)).
- Local files: an ordinary playlist tile in the grid (Playlists section, top level), only with "Use local files" on (off by default; see [local-files](local-files.md#the-switches-off-by-default)), with the scan's state as its line; a click opens the [Local files](local-files.md) page (with "Show as: Folders" the music folder's top level, whose subfolders are folder tiles of their own, see [local-files](local-files.md#the-folders-view)). It is put in after `visible`/`arrange` (`library.rs:place_local`: alphabetical by Name, else first after the folders and pins), takes part in the filter by its name, and is left out of drag and drop. Details and why in local-files.md.
- Liked: one wide card (`LIKED_URI = "spotify:collection:tracks"`, a stand-in that `Pick::page` maps to `Page::LikedSongs`) with a filled heart and `liked_line(total)`; its width is `min(available, 420)`.

## Using it

- The Liked card's hover play button sends what the Liked page's own Play button sends (`pages/mod.rs:play_pick` -> `collection::play_all`: the liked URIs as `Action::PlayUris`). The liked songs are only known once that page has loaded (the Liked view is the engine's, or a snapshot), so until then the press opens the Liked page, which loads them.
- Drop target: a playlist tile in the user's editable list takes dragged tracks (highlight while over, `dnd::add_commands` on release); a folder tile opens after a drag rests on it for 0.7 s. See [widgets](../shell/widgets.md).
- Click a card: `Pick::Open` -> collection page. The hover play button on playlist, album, artist and podcast tiles sends `Pick::Play` -> `Action::PlayContext`. Spotify folder tiles have no play button; a subfolder tile of the Local files "Folders" view has one (see [local-files](local-files.md#the-folders-view)).
- "New playlist" opens the name dialog (`pages/name_dialog.rs:NameDialog`, a modal card like the key sheet; field focused at once, at most `MAX_NAME` = 100 characters, the length Spotify takes). Enter or "Create" sends `Command::act(Action::CreatePlaylist { name, track_uris: [] })` through `pages::create_playlist` (`name_dialog::clean`: trimmed, cut at 100, a blank name sends nothing); Escape, a click outside or "Cancel" closes it. The page then remembers the name and the playlists it knew (`Created`) and opens the first playlist of that name that was not there before once the engine lists it (`created_card`), for at most 30 s. *Why:* the engine's create call answers with no URI the window could read, so the new playlist is recognised by its name after the next list load. The engine puts it at the root, private, with the description "Created with spotatui"; there is no folder target in the call.
- A right click on a playlist tile (not a folder) opens the management menu: Rename, Edit description, Delete playlist (own) or Remove from library (followed), plus Open image; see [playlist-management.md](playlist-management.md).
- Ctrl+F focuses the filter (`State::focus_filter` in `pages/mod.rs` picks `library-filter` on this page).
- Opening Library sends `Command::Load(Load::Library)` at most once a minute; the engine then dispatches the playlists, saved albums, followed artists and saved shows (`load` in `src/runtime/egui.rs`). See [library-sync](../shell/library-sync.md).

## States

- Empty text (`empty_text`): "Still loading your albums." while the list is not whole (a miss proves nothing yet), then `Nothing named “x” in playlists.` for a filter miss, "Nothing in this folder." inside a folder, else "No <section> yet.".
- Cached: `view.stale.library` makes the strip's dot breathe; cards are drawn as usual.

## Invariants pinned by tests (`library.rs` `tests`)

`the_root_shows_playlists_and_folders_in_library_order`, `an_open_folder_shows_its_own_level`, `filtering_looks_through_every_folder_and_skips_the_folders_themselves`, `sorting_by_name_ignores_case_and_keeps_pinned_first`, `the_rest_of_a_section_is_asked_for_when_it_shows_and_again_until_it_is_whole`, `a_filter_miss_in_a_list_that_is_not_whole_does_not_say_it_is_not_there`, `the_empty_text_says_what_the_filter_missed_or_that_the_section_is_empty`, `the_section_chips_and_the_card_grid_fit_a_360_and_a_420_wide_window` (draws the page headless at both widths and checks nothing reaches past the window). `pages/mod.rs` `tests`: `the_liked_card_plays_the_liked_songs_the_way_the_liked_pages_play_button_does`. The builders are tested in `catalogue.rs` `tests`.

## Sort, folders first, pinned (`library.rs`: `Order`, `arrange`)

- Order of one level: folders first (when "Folders first" is on, alphabetical), then pinned
  playlists, then the rest. The chosen sort (Library order, Name, Recently played) applies inside
  the last two groups. With the switch off, folders sort among the rest. Only the Playlists
  section has Recently played; other sections fall back to Library order. Custom order (also
  Playlists only) keeps the rootlist's own order and is drawn from `LibraryView::custom`; with
  "Folders first" on its folders lead, each group in its rootlist order. The Playlists section's
  sort is saved (`library_sort`). See [library-ordering.md](library-ordering.md).
- "Recently played" reads `LibraryView.played` (playlist URI to last-played second), filled from
  `cache/recents.rs:Recents` (`recents.json`, newest 400): `Publisher::touch_playlist` stamps a
  playlist when the playing context changes to it (`playing_started`). Opening its page stamps
  nothing: a playlist that was only viewed is not "recently played" (round 4, N14); stamps saved
  for opened pages by older versions stay. Why: the engine has no per-playlist play time.
- The sidebar's Playlists tab follows this sort and "Folders first" while "Same order as the Library page" is on (the default), and stops following when it is off: Preferences > Library > Sidebar then gives it its own sort (Last listened, Name, Custom order), pins and folders-first (`pages::Sidebar::resolve`; see [now-column.md](../shell/now-column.md)). Nothing set for the sidebar changes this page's sort or "Folders first"; changing them here moves the sidebar only while it follows. `arrange` itself orders this page, the followed sidebar and the sidebar's own Custom order.
- "Folders first" lives in `settings.yml` (`folders_first`, default on). The sort menu entry and the
  Preferences row both send `Command::FoldersFirst`; `Window::ui` copies the setting into
  `library::State` each frame, so the settings are the single source.
- Clicking the Library tab inside a folder or playlist page opens the Library root as a history step
  (`nav.rs:Tab::click`); on the root it scrolls to the top (`pages/mod.rs:take_scroll_top`).
- Tests: `arrange`/`visible` orders per sort, folders on/off, pinned first, `Tab::click`.

Top-row card hover lift has room above it (`LIFT_ROOM`) so it is not clipped.

## Known limits

- A filter only searches what is loaded; a list that is not whole yet says so when nothing matches.

## Related links

- [Home](home.md), [Collection](collection.md), [Strip](strip.md)
- [Architecture overview](../../architecture/overview.md), [Page cache](../shell/page-cache.md)
