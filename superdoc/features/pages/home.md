# Home — greeting, "Jump back in", made-for-you shelves, recent albums

The first page of a fresh window: a serif greeting and up to three shelves of cover cards. A shelf the engine cannot fill is not drawn. The card widgets (`card.rs`) are shared with the Library and with the shelves of the [artist page](artist.md).

## How it works

- Files: `src/egui_ui/pages/home.rs` (`show`, `greeting`, `tiles`, `wide_cards`, `push_pick`) and `src/egui_ui/pages/card.rs` (`tile`, `wide`, `Grid`, `Tile`, `Out`). The page dispatcher, the history and the fade are in `src/egui_ui/pages/mod.rs` (`State::arrive`, `show`).
- Data: `Snapshot.home`, a `HomeView` in `src/egui_ui/model.rs` (`jump_back`, `made_for_you: Vec<Shelf>`, `recent`). Built by `catalogue::home_view` in `src/egui_ui/catalogue.rs`, called from `Publisher::catalogue` in `src/egui_ui/publish.rs` whenever the library, discover or history display revisions moved. A changed view is also saved as page snapshot `PageKey::Home`, so the next start shows it stale until the engine answers.
- Contents, with the caps `catalogue.rs` applies: "Jump back in" is the first 6 playlist cards (folders flattened, pinned first) plus the first 4 saved albums; each Made For You shelf keeps 6 playlists and empty shelves are dropped; "Recently played" is up to 12 albums derived from the listen log, each album once. A source the engine has not loaded keeps the previous section (`home_view` takes the `before` view). The page itself draws at most `SHELVES = 3` shelves.
- Shelf titles: with more than one shelf each shows its own title; a single shelf is titled "Made for you".
- Layout: `greeting(hour)` (5-11 morning, 12-17 afternoon, otherwise evening) reads the local clock every frame. "Jump back in" and "Recently played" are `Grid`s of tiles: `Tile::Grid` (min 150 wide, gaps 16/22) and `Tile::Small` (min 112, gaps 14/16); columns = `floor((avail + gap) / (min + gap))`, at least 1, stretched to fill the width. Wide cards (96 high, 72 px cover) go two per row from an area width of `WIDE_TWO_COLUMNS = 600`, else one. *Why:* the numbers are the mock's CSS (`minmax(150px,1fr)`, `.mcard`), as the file's comments say; `design/mockup.html` is the reference.
- Wide cards take their fill gradient from the cover palette (`Covers::palette`, `card_left`/`card_right`) and fall back to the raised colour while the cover is not decoded.

## Using it

- **One card in two shelves.** A tile's and a wide card's widget ids hang on the surrounding `Ui`; a page with several shelves draws them through `Grid::shelf_row(shelf, ..)` (the wide cards push the same kind of scope), which gives each place an id scope of its own. *Why:* a saved album played lately is in "Jump back in" and "Recently played" at once, and egui sends the pointer only to the last widget drawn with an id: the upper tile was dead. The Library uses the plain `Grid::row`: a card is there once, and an id without the place survives a list that changes during a drag.
- Click a card to open its page (`Pick::page` in `pages/mod.rs`: playlist, album, artist, podcast; a folder opens only inside the Library). The round play button that fades in on hover (tile: bottom right of the cover, 40 px; artist tiles have a circular cover and an inset button) plays the card's context. A play click wins over the open click of the same card (test `a_play_click_wins_over_the_open_click_of_the_same_card`).
- Commands: open pushes a `Page`, which sends `Command::Restore(PageKey)` (read the saved page snapshot) then `Command::act(Action::Open(..))`; play sends `Command::act(Action::PlayContext { uri: card.uri, offset: None })`. Home itself asks the engine with `Command::Load(Load::Home)` (Made For You plus recent tracks) when opened, at most once per 60 s (`REFRESH_EVERY`); the playlists and albums come from the Library load.
- A pinned card shows a pin badge on its cover.

## States

- Empty (`HomeView::is_empty`): the greeting plus one quiet line: "Connect to Spotify and your playlists and recent listening show up here." while the engine runs without a Spotify session, else "Your playlists and recent listening show up here once Spotify has answered."
- Cached: a snapshot read from disk at start is shown with `view.stale.home = true`; the strip's dot reads "Refreshing…" or "Offline" (see [strip](strip.md)). Nothing on Home itself is dimmed.
- Offline development window (`--offline`): the views come from page files, see [offline-demo](../shell/offline-demo.md).

## Invariants pinned by tests

- `home.rs` `tests`: `the_greeting_follows_the_hour`; a play click beats an open click.
- `home.rs` `tests`: `a_card_in_two_shelves_opens_from_either_tile`.
- `card.rs` `tests`: grid column math at 315/316 px, 900 px fills the width, never zero columns, small tiles are 112 wide with 14 gaps.
- `catalogue.rs` `tests`: Made For You shelves are capped and empty ones dropped; a missing source keeps the previous section.
- `pages/mod.rs` `tests`: Home and Library refresh at most once a minute when opened; back from a collection to Home asks `Load::Home`.
- `publish.rs` `tests`: `home_and_library_survive_a_restart_stale_and_the_engines_answer_replaces_them_quietly`.

## Made-For-You cards that stayed empty

Cause: the engine's card picture URL for Made-For-You mixes is on a host the cover allow-list
refused (`cache/covers.rs:Policy::check`), and a non-empty URL shadowed the mosaic. Fix: the
allow-list takes `*.scdn.co` and `*.spotifycdn.com` subdomains (strict https), and
`mosaic::has_picture` decides "has a picture" by *fetchable*, so an unfetchable URL falls back to
the mosaic. A card that is not a playlist-like kind without a picture shows a neutral placeholder
icon (`card.rs:cover_art`, `Icon::Lyrics`). Test:
`publish.rs: opening_a_made_for_you_playlist_gives_its_home_card_the_mosaic`. Not verified on the
real engine: the actual host of the user's mix pictures.

## Known limits

- Tiles are not virtualised on Home (a handful of rows); the Library virtualises its rows.
- There is no per-shelf "show all"; a shelf holds at most 6 cards.

## Related links

- [Library](library.md), [Collection](collection.md), [Strip](strip.md)
- [Architecture overview](../../architecture/overview.md) for how `publish.rs` builds the views and what the `link.rs` `Command`s are
- [Cover cache](../shell/cover-cache.md) and [Page cache](../shell/page-cache.md)
- [Terminology](../../meta/TERMINOLOGY.md)
