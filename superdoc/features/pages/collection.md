# Collection page — one page for playlist, album, artist, liked songs and show

A cover hero, an action row, then the [track table](track-table.md). One code path draws every kind (`Kind::{Playlist, Album, Artist, Liked, Podcast}`); the kind only changes labels, buttons and which engine call fills it. The artist's own parts (Popular, discography shelves, Follow) are on [artist.md](artist.md).

## How it works

- File: `src/egui_ui/pages/collection.rs` (`show`, `content_of`, `key_of`, `hero`, `meta_line`, `play_all`, `save_command`, `next_page`, `actions`, `popups`, `picker`, `link_of`; the artist's shelves are `pages/artist.rs`). Pages and history: `src/egui_ui/nav.rs` (`Page`, `Target`, `Page::open_action`).
- Identity: `key_of(page)` gives `(Kind, key)`: a playlist's URI, the base62 id of an album, artist or show, and `"liked"`. A `Target` (id, title, sub, image) carried by the page lets the hero show the card's name and cover before any data arrives; two targets are the same page when their ids are.
- Data: `CollectionView` (`model.rs`), one per kind, built from the engine's `App` by `src/egui_ui/collections.rs` (`playlist_view`, `album_view`, `artist_view`, `show_view`, `liked_view`) and published in `Snapshot.collections` (one slot per kind: the engine holds one playlist, one album, one artist, one show at a time). `liked_view` leaves out a song without the liked mark, because the engine reads its saved pages again only when the page is opened: an unliked song leaves the list at once whichever way it was unliked. A builder that cannot vouch for a page returns `None` and `publish.rs` keeps the view published before. Saved as page snapshots under `PageKey` (`collections::page_key`); the window keeps up to `CACHED_PAGES = 6` restored ones in `Snapshot.cached`.
- `content_of(page, snapshot)` picks what to draw: `Content::Live` (the engine's slot, only if its `key` equals the page's), `Content::Cached` (a snapshot from disk the engine has not confirmed), `Content::Empty`. An engine view with no rows yet does not hide a cached one that has rows. *Why:* so a header is never drawn over another page's rows (module doc and `collections.rs` header); a snapshot opened offline (`stale == false`) counts as Live.
- Opening: `State::arrive` (`pages/mod.rs`) sends `Command::Restore(PageKey)` unless the engine already holds the page, then `Command::act(Action::Open(..))` from `Page::open_action` (`OpenTarget::Playlist { from_search: !own }`, `Album`, `Artist { id, name }`, `Show`, or `Action::OpenLibrary(LikedSongs)`). A playlist not among the user's own opens "the way a search result does" (`from_search: true`).
- Page state (`collection::State`) resets whenever the page key changes (`State::sync`): sort, filter, selected row, popups, `asked_at`, `popular_more`, `shelves_open`. A `Shown` cache rebuilds the row order only when the view pointer, sort or filter changed.
- Hero (`hero_ui`, `hero_text`): below `STACK_BELOW = 440` px of area width (a window of about 480) the picture sits above a full-width title block for every kind (`hero_stacked`), so a long title wraps over the whole width instead of three lines beside the picture. Otherwise: 200 px cover (150 below `NARROW = 720` px of area width), kind label, serif title (61.6 px, 44.8 narrow), meta line, on a wash of the highlight colour. Title and line come from the engine's facts once there are some, else from the `Target`. `meta_line`: playlists "N tracks · duration · by owner", albums "N tracks · duration · artists · year", artists "N releases · N similar artists · N top tracks" ([artist.md](artist.md)), liked "N songs · duration", shows "publisher · N episodes". The duration only appears once every row is loaded (`!has_more`).
- Artist: `State.popular_more` and `State.shelves_open` drive the Popular list (5 or 10 rows) and the shelves that `pages/artist.rs` draws under the table; the round picture is `Hero.round`. See [artist.md](artist.md).

The Local files page (`Page::LocalFiles`, `Kind::Local`, key `local`) is the same code path with its content from the runtime's list, no engine call to open it and no saved snapshot; see [local-files](local-files.md).

## Using it

Action row (`actions`, wrapped, filter pushed to the right edge when 262 px (`FILTER_WIDTH`) remain):

| Control | Sends |
| --- | --- |
| Play | `play_all(view, false)`: `Action::PlayContext { uri: view.context_uri(), offset: None }`; Liked has no context so it plays its URIs (`table::play`) |
| Shuffle (not for shows) | `Action::SetShuffle(true)`, then the same play; a list with no context from a random row |
| Pin (own playlists only) | `Action::SetPlaylistPinned { uri, pinned: !pinned }`; tooltip "Pin to Home and Library" / "Unpin" |
| Heart (album, show) | `save_command`: `SaveAlbum`/`UnsaveAlbum`, `SaveShow`/`UnsaveShow` |
| Follow / Following pill (artist) | `save_command`: `FollowArtist(id)` / `UnfollowArtist(id)` ([artist.md](artist.md)) |
| More (…) | opens the popup below |
| Filter pill ("Filter in playlist/album", "Filter episodes", "Filter songs") | local only, see [track table](track-table.md); Ctrl+F focuses it (`FILTER_ID`). Not on an artist page (`has_filter`): a short Popular list has nothing to filter, and Ctrl+F does nothing there (`State::focus_filter`) |

The "More" popup (244 px, `menu::MENU_WIDTH`, hangs from the button's left) is drawn with the context menu's own `row()` (`menu::menu_row`): the same icons, hover fill and 36 px rows. Its first line, while something else plays, is [Switch context](card-menu.md#switch-context) (playlist, album, Liked Songs, Local files). "Play next" (`play_next_all`: the same rows in one `Call::QueueNext`, page order, not for a podcast), "Add all to queue" (`queue_all`: the loaded rows, at most `QUEUE_ALL = 100`, each through `table::queue`; both say "Added the first N" when the list is longer) and "Copy link" (`link_of`: the open.spotify.com address; Liked is `/collection/tracks`). It is shown for every kind, not only playlists.

The playlist picker (`Popup::Add`) opens from a row's folder button: filter field "Find a playlist", the playlists the user may edit (`LibraryView.editable`) minus the page's own; choosing one sends `Action::AddTrackToPlaylist { playlist, track }` via `table::add_to_playlist`. It hangs from the button's right end, above it when under 340 px remain below.

- Popup closing: Escape or a press outside closes it; `swallow` makes a press on the button that closed it not reopen it. `State::has_popup` feeds `escape_taken`, so Escape does not also go back.
- Keyboard: Enter plays the clicked row unless a text field has focus; Menu key / Shift+F10 opens the clicked row's context menu ([context menu](context-menu.md)); middle click queues.
- Infinite scroll: playlists (`ListTarget::PlaylistTracks`), Liked (`SavedTracks`) and shows (`ShowEpisodes`) send `Action::LoadMore` once per row count when the table has built within 10 rows of its end and the view is Live and `has_more` (`next_page`). Albums and artists never page.

## States

- No content yet: the hero from the `Target`, then a spinner with "Loading from Spotify…". The strip's dot is busy while the content is not Live (`is_busy` in `pages/mod.rs`).
- Cached: rows from disk, hearts from the snapshot's own `liked` ids (`liked_in_page`); the engine's marks take over once Live.
- Empty list: "Nothing here yet." or `No track matches “x”.` for a filter.
- Offline development window: the snapshot is all there will be and is not stale.

## Invariants pinned by tests (`collection.rs` `tests`)

`a_page_shows_the_engines_content_for_its_key_and_otherwise_its_snapshot_then_nothing`, `an_engine_answer_with_no_rows_yet_does_not_hide_a_snapshot_that_has_them`, `each_page_kind_looks_in_its_own_slot_and_the_liked_songs_have_a_fixed_key`, `opening_a_page_reads_its_snapshot_under_the_key_the_engines_view_is_saved_under`, `the_hero_uses_the_engines_title_when_it_has_one_and_the_cards_until_then`, `the_meta_line_counts_tracks_and_adds_the_time_only_once_every_row_is_loaded`, `play_starts_the_context_and_shuffle_switches_shuffle_on_first`, `the_keep_button_saves_or_removes_an_album_follows_an_artist_and_saves_a_show`, `an_artist_page_plays_its_artist_context_and_follow_toggles_with_the_saved_flag`, `an_artist_snapshot_keeps_its_release_types_and_an_old_one_without_them_still_loads`, `the_demo_artist_has_every_section_and_the_bare_one_has_none`, `more_of_a_long_list_is_asked_once_per_length_when_the_last_rows_are_built`, `the_link_of_a_page_is_the_spotify_web_address`, `a_page_state_starts_over_on_another_page`, `an_artist_page_has_no_filter_and_every_other_page_has_one`, `the_hero_stacks_its_picture_above_the_title_below_a_480_wide_window`. Builders: `collections.rs` `tests` (`the_window_shows_a_view_only_on_the_page_it_belongs_to`, playlist-view and non-playlist-table cases). Page history and restore: `pages/mod.rs` and `nav.rs` `tests`.

## Description and cover image (`collection.rs`: `hero_text`, `describe`)

- A playlist's description shows under the title, muted, up to 3 lines (`DESCRIPTION_LINES`), full
  text on hover. HTML is stripped and entities decoded (`collections.rs:plain_text`); the engine
  delivers it for owned/followed playlists and `made_for_you_description` for Made-For-You.
- A right click on the hero cover offers "Open image" (`widgets::image_menu`).
- Rename, edit description and delete are in the "More" menu of a playlist page
  ([playlist-management.md](playlist-management.md)); "Change cover" is not built (a cover upload
  needs a Spotify image-upload endpoint on the librespot session that the fork does not expose).
- Delete, Ctrl+C, Ctrl+X and Ctrl+V act on the selected rows ([track-clipboard.md](track-clipboard.md)).

## Known limits

- The engine holds one album/artist/show/playlist at a time, so a page that is not the engine's current one only has its saved snapshot (stale) until reopened.
- A playlist without its own picture gets a mosaic (`collections::dress_playlist`); the rule is in [playlist mosaics](../shell/playlist-mosaics.md).
- Podcast pages have no Shuffle and no add-to-playlist button; an episode row has no like heart.

## Related links

- [Artist page](artist.md), [Track table](track-table.md), [Context menu](context-menu.md), [Library](library.md), [Home](home.md)
- [Architecture overview](../../architecture/overview.md), [Page cache](../shell/page-cache.md)
- Engine side of the actions: `src/core/action/AGENTS.md` (see the root `AGENTS.md`, "The shared Action vocabulary")

## Drop target

An own (editable) playlist page takes tracks dropped anywhere on its table: the table's rectangle lights up while a drag is over it and a release appends the tracks (`dnd::zone`, `dnd::add_commands`, same command as the song menu's "Add to playlist"). The table rows are drag sources of the selected rows (or the dragged one alone). See [widgets](../shell/widgets.md).
