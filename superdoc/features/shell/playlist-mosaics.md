# Playlist mosaics — a picture for playlists that have none

A playlist without a picture of its own shows a 2 x 2 square of the covers of its first four distinct tracks, in playlist order, as Spotify makes it (module comment of `mosaic.rs`). Code: `src/egui_ui/cache/mosaic.rs` (key, pick, compose, remembered map), `cache/backfill.rs` (the background pacing), their callers `publish.rs`, `collections.rs`, `catalogue.rs`, and the lookup in `src/runtime/egui.rs:first_covers`.

## The rule (`mosaic::pick`)

- Take the track covers in order, skip empty URLs, keep the first four **distinct** ones: those make the square (top left, top right, bottom left, bottom right).
- Fewer than four distinct covers: the first one alone over the whole square (the same URL four times), but only once the list is `complete` (no more tracks will come). While tracks are still paging in, fewer than four make nothing yet. No cover at all: nothing.
- A playlist with a picture of its own never gets a mosaic, and a remembered one is dropped (`Mosaics::forget`) when it turns out to have its own.
- A background mosaic may be stale until the playlist is opened: opening it replaces the background one with the exact one (trigger 1 below).

## The cover key and composition

- The cover key is `mosaic:` + the four cover URLs joined by `|` (`mosaic::key`, parsed back by `mosaic::sources`; a key with an empty or missing part is not a mosaic key). *Why:* the key itself says what to compose, changes when a cover changes, and needs nothing registered anywhere.
- `Fetcher::bytes` resolves such a key like a download: it fetches the four sources through the normal cover path (disk first, host policy per source, one fetch per URL, back-off), reuses a tile for a repeated URL, then `mosaic::compose` makes a 640 x 640 JPEG (quality 88): four `TILE` = 320 centre-cropped squares, or one 640 square when the four sources are byte-equal. The result is stored on disk under the key's file name like any cover, so from then on it is an ordinary cover for textures, palette and backdrop ([cover-cache.md](cover-cache.md)). A source that is no image fails the composition and the key backs off for 60 s.

## The remembered map

`Mosaics` maps playlist URI -> its four covers, in the order they were set (oldest first), at most `KEEP` = 500 (the oldest set goes first). It is saved as the `mosaics` page (`PageKey::Mosaics`, `mosaics.json` in the pages folder, so it falls under the page cache's cap and rules, see [page-cache.md](page-cache.md)) and loaded in `Publisher::new`. A restart therefore shows the mosaics without reading any playlist. A missing or damaged file gives an empty map (`Pages::load` deletes an unreadable file). `Mosaics::dress(uri, own)` returns the playlist's own picture when it has one, else its mosaic key.

Where it is applied: library cards (`catalogue::dress`, nested folders included), search-result playlists, the playing context's cover in the playback view (`playback_view`, `context_image`), and the opened playlist page (`collections::dress_playlist`). A change sets `mosaics_moved`, which marks library, playback and search for rebuild and saves the map.

## Trigger 1: opening a playlist

`Publisher::collections` calls `collections::dress_playlist(view, mosaics)` for the playlist view being published. The rows that landed so far are enough once four distinct covers are in; fewer wait for the whole list (`!view.has_more`). This is also what replaces a background mosaic with the exact one.

## Trigger 2: the background fill

One small read per image-less playlist through the engine's request funnel, so the Library fills in without the user opening anything.

- `serve_until_quit` calls `publisher.backfill_next(&app, now)` after each tick's publish. It asks only with a Spotify connection and the playlist list loaded, and over playlists that are `spotify:playlist:` URIs, have `track_count > 0`, no `image_url`, and no remembered mosaic, in the library's order; after those, the Made For You playlists (the Home shelves, which are not in the library) that arrived without a picture.
- `Backfill::next` returns nothing while: the user is opening a playlist (`app.pending_playlist_open`), a lookup is in flight, the pause is not over, or the budget is spent. Constants: `EVERY` = 1 s between lookups, `PAUSE` = 2 min after a failure (doubled for each further one in a row, at most 30 min), `BUDGET` = 200 lookups per session, 10 tracks per read (`COVER_LOOKUP_TRACKS`). A playlist is tried at most once per session, even when nothing was stored (fewer than four covers and not complete).
- `first_covers(uri)` reads `playlists/{id}/items` (limit 10, offset 0) with `spotify_get_typed_for`, which goes through the rate-limit window, and maps the page with `playlist_items_page`. It touches no `App` state. Outcomes (`Lookup`, `Outcome`): the covers and `complete` = no next page -> `Read`; forbidden or not found -> `Skip` (leave that playlist, go on); any other error (rate limit, network, session) -> `Stop`, which pauses the run and unmarks that playlist, so it is tried again after the pause; a lookup that works brings back the usual pace. *Why a pause and not the end:* one hiccup in the first minutes left the covers, and the "Add to playlist" marks that share this pacing (`cache/membership.rs`), missing until a restart.
- `Publisher::backfill_done` keeps a mosaic the user's opening made meanwhile (newer), otherwise stores `pick(...)`, or, when that waits for more rows, `pick_partial(...)` (two or three distinct covers among the first ten tracks alternate over the square; one cover alone makes nothing), then the loop publishes. Opening the playlist replaces either with the exact one.
- The Made For You cards are dressed too: `catalogue::dress_home` applies the mosaics to the Home shelves, which `catalogue::dress` (library cards) never reached. Spotify's own mixes (daylist, Daily Mix, on-repeat lists) often arrive from the engine with no `image_url` (`infra/spotify/browse.rs:playlist` reads only `images.items[0].sources[0].url`; the library's `playlist_images` in `infra/spotify/playlists.rs` answers `[]` when the rootlist entry has no picture attributes), so these cards stayed empty. A mix the playlist read cannot open (403/404 is `Lookup::Skip`) still has no picture: only the engine could give it one.

## Tests that pin it

`cache/mosaic.rs`: the first four distinct covers make the square, fewer make the first alone once complete, composition puts each cover in its quadrant and one cover fills the square, a non-image source fails, remembered covers survive a restart and stay bounded, a damaged map file is ignored, an own picture never shows a mosaic, a playlist that got its own picture is forgotten. `cache/backfill.rs`: library order, nothing when all known, one at a time a second apart, once a session, a failure pauses longer each time and the playlist is tried again, an unreadable playlist is skipped, nothing while opening and the budget bound. `publish.rs`: only image-less, mosaic-less playlists are looked up one at a time; a background mosaic reaches the library and an opened playlist replaces it; a failed lookup pauses the run. `collections.rs`: a playlist without a picture shows its first four, with its own picture never. `catalogue.rs`: cards without a picture get their mosaic, others keep theirs, and the same for the Made For You cards (`made_for_you_cards_without_a_picture_get_their_mosaic_too`). `cache/mosaic.rs` `pick_partial`: two or three covers alternate, one waits. `publish.rs`: `the_made_for_you_playlists_without_a_picture_are_looked_up_after_the_library_and_dressed`. `cache/covers.rs`: composed once, stored, found again without sources.

## Allow-list and `has_picture`

`mosaic::has_picture(own)` is true only for a `mosaic:` key or a URL `covers::fetchable` accepts.
`Mosaics::dress`, `collections.rs:dress_playlist` and the Publisher's `imageless` check use it, so
a card whose own picture URL the cover allow-list refuses still gets its mosaic. See
`features/pages/home.md`.

## Known limits

- A mosaic can be stale until the playlist is opened.
- Budget and pacing are per session: a library with more than 200 image-less playlists fills in over several launches.

## Related

[cover-cache.md](cover-cache.md), [page-cache.md](page-cache.md), [../pages/library.md](../pages/library.md) and [../pages/collection.md](../pages/collection.md) (where the pictures show), [../../../src/infra/network/AGENTS.md](../../../src/infra/network/AGENTS.md) (the request funnel)
