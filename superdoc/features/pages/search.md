# Search page — the full results of a query, in tabs

`Page::Search(query)`: what the [omnibox](omnibox.md) cannot show. A serif title ("Results for “query”"), a segmented tab row (All, Songs, Artists, Albums, Playlists, Podcasts) and the tab's content. Opened from the omnibox (the last dropdown row "Show all results for “query”", or Ctrl+Enter); it is a history step like any page.

## How it works

- Files: window side `src/egui_ui/pages/search.rs` (`State`, `Tab`, `show`, `requests`, `top_result`, `cards`, `songs_view`); engine side `src/core/app/search_page.rs` (`SearchPageState`, `App::request_search_page`, `set_search_page`, `fail_search_page`) and `src/infra/network/search_page.rs` (`IoEvent::GetSearchPage`, `fetch_search_page`).
- Data: `Snapshot.search_page` (`SearchPageView`, built by `Publisher::publish_search_page` when `App::search_page_revision` moves): one `HitList` per kind (items, total, loading, failed, more) for the query in `SearchPageView.query`. Lists that answer another query count as empty (`standing`), so one query's hits never sit under another's title.
- Asking: the page returns `Command::SearchPage { query, kind, offset }` (`requests`); `Window::dispatch` sends `Inbound::SearchPage` and the engine loop calls `App::request_search_page`. `State.asked` holds the (kind, offset) pairs already sent for the query, so one frame's ask is not repeated while the answer is on its way. A new query resets the page state (`State::sync`) and, on the engine, every list and the generation.
- Why not the omnibox's `SearchView` for the All tab: the box keeps sending `Action::Search` for what is typed in it, which replaces `SearchView`. A page that read it would change under the user while they type in the box. The page owns its own lists and the box cannot touch them. Cost: the All tab asks all five kinds (30 hits each) instead of reusing the box's 10.
- The wire call (UNVERIFIED, no login in development): per kind one `GET search?q=<query>&type=<kind>&limit=30&offset=<n>` through `spotify_api_request_json_for`, answered by `infra/spotify/router.rs` from Pathfinder's per-type persisted query (`searchTracks`, `searchArtists`, `searchAlbums`, `searchPlaylists`, `searchPodcasts`), falling back to `searchDesktop` (`infra/spotify/search.rs`). The router accepts a `limit` up to 50 and an `offset`; it was only seen answering the omnibox's limit of 10, so a 30 limit and a non-zero offset are not confirmed. A failed page marks the list `failed`, and the page offers "Try again".
- Generation guard: every request carries the engine's generation; `set_search_page` and `fail_search_page` drop an answer of an older generation, and a page that does not start at the list's length (a repeat) is dropped too (`search_page.rs` tests).
- Liked hearts: the Songs rows' liked marks come from `IoEvent::CurrentUserSavedTracksContains`, dispatched for each page of tracks as the omnibox's search does.

## Tabs

| Tab | Shows | Source |
| --- | --- | --- |
| All | Top result (a wide card), the first 5 songs as a table with a "Show all songs" link, then one row of cards each for Artists, Albums, Playlists, Podcasts with "Show all" (switches tab) | the five lists, first page each |
| Songs | The [track table](track-table.md) of every loaded song, sortable by title, album and time; more pages load as the last rows come into view | `Tracks` list, `songs_view` |
| Artists, Albums, Playlists, Podcasts | A card grid (`card::tile`, as the Library) and a "Show more" link while Spotify has more | the kind's list, `cards` |

- Top result (`top_result`): the artist, playlist, album or show (in that order) whose name equals the query (any case); else the first artist; none otherwise. A song is never the top result: the song list follows right under it. *Why:* Spotify's own ranking across kinds is not in the answer, so this is a heuristic, and an exact name is the strongest signal that exists.
- Songs rows use a `CollectionView` of `kind: Liked` with `from_search: true`. *Why:* the table needs a view; `Liked` makes it play the rows as listed (`PlayUris`) and show the album column, and `from_search` switches the row menu to `Place::Search` (the search-result menu) instead of "Liked Songs". The "add to playlist" button reuses the collection page's picker (`collection::State::open_picker`, `show_picker`).
- Cards behave as elsewhere: click opens the page (`Pick::page`), play button plays the context, right-click is the [card menu](card-menu.md). An artist, album or show page opened from here carries its title and cover from the card.
- Episodes: the engine's search has no episode type (`infra/spotify/search.rs` `type_query`), so there is no Episodes tab.
- Empty states: "Searching Spotify…" while a list is loading or the view still answers an older query; "Nothing found for “query”." when the answer is in and empty; "Spotify did not answer." with "Try again" when a page failed. On All it stands in place of "Nothing found", or below the kinds that did answer, and asks only the kinds that failed again (`unanswered`).

## History and the page cache

- `Page::Search(query)` is a history step; the same query twice is one page (`History::push` compares pages). The tab row's state (`State.tab`) lives in the page state, so Back from an artist page returns to the tab it was left on; a different query starts at All.
- Not in the page cache (`cache::Pages`): the cache keeps collection pages by `PageKey`, and a search is a live answer with nothing to show stale (a saved result list would be a list of a query asked days ago). It is not the page the next start opens either: `Page::remembered()` maps it to Home (asking Spotify at launch for a forgotten query would be a surprise).
- `arrive` sends nothing for it: the page asks for its lists while it is drawn (`requests`). The strip's sync pill is busy while a list loads (`is_busy`).

## Offline demo

`demo::search_page_all` (24 invented hits per kind, named after the query) and `offline::echo_search_page` (a page of 12 per ask) fill the page with no engine, so Show more and the tabs can be exercised in `--offline`. The query `no answer` fails once per kind.

## Invariants pinned by tests

`search.rs` `tests`: `each_tab_lists_its_kinds_and_the_mix_lists_all_five`, `a_tab_asks_the_first_page_of_its_kinds_once`, `more_is_asked_after_what_the_list_holds_only_when_wanted_and_not_loading`, `lists_that_answer_another_query_count_as_empty`, `the_top_result_is_the_collection_named_like_the_query_else_the_first_artist`, `every_kind_becomes_the_card_the_pages_open`, `the_songs_view_plays_as_listed_and_carries_the_search_menu`, `a_page_state_starts_over_for_another_query`. Engine: `core/app/search_page.rs` and `infra/network/search_page.rs` `tests`.

## Known limits

- The wire call at limit 30 and a non-zero offset is unverified (see above).
- A track link does not highlight the track on its album page (see [omnibox](omnibox.md)).
- The All tab asks five requests at once; a rate-limit window delays them like any other call.
- No sort or filter on the card tabs.

## Related links

- [Omnibox](omnibox.md), [Track table](track-table.md), [Card menu](card-menu.md), [Collection page](collection.md), [Strip](strip.md)
- Engine: `src/infra/network/AGENTS.md` (on-demand search pages)
