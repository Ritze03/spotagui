# Page cache — snapshots shown at once

`src/egui_ui/cache/pages.rs` keeps the last published view of each page as one JSON file, so the next start (or a revisit) can show it immediately, marked stale, until the engine publishes a fresh one.

## How it works

- **API.** `Pages::load::<View>(&PageKey)` reads, `Pages::store(&key, &view)` is called where the view is published, `flush()` writes everything pending (bounded 3 s wait), `Pages::disabled()` loads nothing and drops stores (no cache folder). Drop writes what is pending and stops the writer.
- **Folders.** `pages` under the cache folder resolved in `dirs.rs` (singleton pages), and `pages/collections` for the many, big collection pages (`PageKey::Playlist/Album/Artist/Podcast/Liked`). Each folder is a `DiskLru` ([cover-cache.md](cover-cache.md)) with the cap `page_cache_mb` (default 64 MB), so the cap applies per folder. *Why* two folders: opening a hundred playlists evicts the oldest of them, never Home, the Library or the playback.
- **Keys and files** (`PageKey::file_name`): fixed names `playback.json`, `queue.json`, `history.json`, `home.json`, `library.json`, `search.json`, `mosaics.json`, `liked.json`; for the others the kind plus `{fnv1a(id):016x}.json`, so any id is a safe file name. `Search` has a key but nothing stores it (`allow(dead_code)`; a search is only kept while on screen). The mosaic map: [playlist-mosaics.md](playlist-mosaics.md).
- **Format and version.** `{ "v": PAGE_VERSION, "data": <view> }`, `PAGE_VERSION` = 1. *Why* bump it: "when a saved view changes shape in a way old files cannot be read as". A file with another version, or whose data does not parse as the requested type, is deleted and counts as none (`log::info`), so a damaged file costs one miss.
- **Writer.** `store` serialises on the caller's thread and sends bytes to a writer thread started with the first store (it first scans both folders). The writer debounces per file (`DEBOUNCE` = 1 s), skips a write when the content hash equals the last write, and writes everything on flush or drop. Writes are the atomic temp-and-rename of `DiskLru::put`.

## What is saved and when

`publish.rs:Publisher`: playback (with the playhead, `SavedPlayback`) on change, every 15 s while it plays (`keep_playhead`, `PLAYHEAD_SAVE`: a crash loses at most that; nothing while paused) and at `finish`, but never an item-less engine view (the remembered track must survive an idle engine); queue, history, home, library on change; a collection page when it opens (its first rows) and again once complete (`!has_more`), not after every page of a long playlist (it would be encoded dozens of times). The probe window writes nothing.

**The Local files list has no snapshot** (`collections::page_key(Kind::Local, _)` is `None`: a snapshot would show the old folder's songs after a change), see [local-files](../pages/local-files.md). A saved *playlist* page keeps a local row's entry (`CollectionView.locals`) and never its matched file; an older page without the field loads with no local rows.

## What is read and when

- **At startup**, before the engine exists (`mod.rs` -> `publish::restore`): playback (shown paused at the saved position), queue, history, home and library fill the snapshot with `stale` flags set, which dim the views until the engine answers. A fresh engine view replaces a stale one, except an item-less playback view: that keeps the remembered track, paused and stale, and the first view with an item replaces it ([now-column.md](now-column.md), "The remembered last played state at start").
- **On opening a collection page**: `Command::Restore(PageKey)` makes the window read the file on a thread of its own and push it into `snapshot.cached` as `Cached { view, stale }` (at most `CACHED_PAGES` = 6 kept). The engine's own content wins if it arrived first (offline, where no engine will confirm it, the page also merges its liked ids and counts as fresh). The remembered last page uses the same path after a restart ([settings-and-remembered-state.md](settings-and-remembered-state.md)).

## Tests that pin it

`cache/pages.rs`: a snapshot survives a restart, a wrong version or broken content is ignored and removed, the debounced writer writes the latest value and flushes on shutdown, an unchanged page is not rewritten, collection pages are bounded and never push the singleton pages out, a disabled cache loads and stores nothing. `publish.rs`: queue and history survive a restart, a restored playback is paused at the saved position and stale, a fresh view with an item replaces it and clears the stale mark while an idle engine keeps the remembered track and does not overwrite the saved one (`an_idle_engine_keeps_the_remembered_track_paused_and_does_not_overwrite_the_saved_one`, `real_playback_replaces_the_remembered_track_and_clears_the_stale_marks`), home and library survive stale and are replaced quietly, an opened playlist is saved and comes back stale. `mod.rs` window tests: the remembered page and its held commands.

## Known limits

- The size cap applies per folder: `page_cache_mb` caps `pages` and `pages/collections` each, so the two together can hold twice the setting.
- `PageKey::Search` has a file name (`search.json`) but nothing stores it (`allow(dead_code)`).
- Offline, `--offline DIR` replaces the page cache with the given folder at 64 MB and a 1 s debounce ([offline-demo.md](offline-demo.md)).

## Related

[cover-cache.md](cover-cache.md), [playlist-mosaics.md](playlist-mosaics.md), [settings-and-remembered-state.md](settings-and-remembered-state.md), [../pages/README.md](../pages/README.md)
