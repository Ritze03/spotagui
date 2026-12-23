# Cover cache — fetching, storing and decoding cover art

Everything that turns a cover URL into pixels or a palette (`src/egui_ui/cache/covers.rs`, `disk.rs`, `textures.rs`, wired in `cache/mod.rs:Services::open`). The window calls `Covers::get / palette / backdrop` every frame a cover is visible; each returns `None` while the work runs and the window is repainted when it finishes. A cover from the last session needs no engine.

## How it works

- **Three layers.** `Fetcher` (bytes: disk or one HTTPS GET) -> `DiskLru` (the files) -> `Covers` (worker pool, decoded textures, palettes). `Covers::off()` loads nothing (the first-frame probe, no cache folder).
- **Folder and file names.** The folder is `covers` under the cache folder resolved in `dirs.rs` (see [settings-and-remembered-state.md](settings-and-remembered-state.md)). A cover is stored as the bytes that came back under `{fnv1a(url):016x}.img` (`covers.rs:file_name`). *Why* FNV-1a (`cache/mod.rs:fnv1a`): `std::hash` is not stable across Rust versions and `sha2` is not in the `spotagui` feature set; a collision only shows the wrong cover.
- **Worker pool.** `Covers::start` spawns `WORKERS` = 4 threads named `spotagui-cover-N`; jobs wait in `State::waiting` and a channel only rings the bell. `get(url, Size)` returns the texture or queues one job per key; `palette(url)` and `backdrop(url)` are separate jobs (the backdrop job also stores the image's mean colour, `backdrop_mean(url)`, for the Lyrics surround: [theme-and-colour.md](theme-and-colour.md)) with their own keys (`palette_key`, `backdrop_key`), so one URL's texture, palette and backdrop never collide.
- **Order and dropping** (`textures.rs:Waiting::take`). A worker takes the job asked for in the latest frame, and of one frame's the first asked (a list asks from the top down). A job not asked for in the last `FRESH_FRAMES` = 4 frames is dropped and leaves `inflight`, so the cover can be asked for again. *Why:* a quick scroll through a long playlist asks for hundreds of covers nobody sees; in the order of asking, the rows on screen waited behind all of them, even the ones already on disk. Counted in frames, not time, because a still window draws none and must not lose what it waits for. So **whoever wants a cover calls `get` every frame**; one asked for once and shown later (the next track's, `now/next.rs`) uses `Covers::preload`, which is never dropped and goes first. Mosaic sources are fetched inside their mosaic's job, and theme palettes are asked for every frame.
- **Sizes** (`Size::edge`, pixels): `Thumb` 112 (bar and rows), `Card` 320 (cards), `Large` 512 (left column). `decode` shrinks to the bucket's edge and never enlarges. *Why:* the edge is the largest display size of the bucket at 2x, so one cover is never held at ten sizes.
- **Backdrop** (lyrics page): the cover at 64 x 64, saturation 0.4, brightness 0.6, blur 1.6, smoothed up to 192; made once per URL on a worker (`textures::blurred`).
- **Texture cap.** `TextureStore` keeps decoded textures under `texture_cache_mb` (default 96 MB, in memory) with least-recently-used eviction that never drops what the current frame asked for, so a frame may exceed the cap by what it shows.
- **De-duplication.** `Fetcher::bytes` takes the disk first; otherwise one thread inserts the URL into `inflight` and downloads while others wait on a condvar and then re-read the disk, so any number of askers make one request. `Covers` also keeps its own `inflight` set per key.
- **Back-off.** A URL whose fetch failed is not requested again for `RETRY_AFTER` = 60 s (both in `Fetcher` and in `Covers`). `Fetcher::reject(url)` (bytes that cannot be decoded) deletes the file and starts the same back-off. A failure redraws the window once (`failed` / `palette_failed` then say so, which ends the wait for a playing song's cover), and every frame that shows a failed cover asks to be woken when its back-off ends. *Why each frame:* egui keeps only the nearest wake-up, so one request at the failure would be lost to the next redraw and the cover would stay grey in a still window; a cover nobody shows wakes nothing.
- **Host policy** (`Policy::spotify`): HTTPS, default port, no user or password in the URL, and the host exactly one of `i.scdn.co`, `mosaic.scdn.co`, `image-cdn-ak.spotifycdn.com`, `image-cdn-fa.spotifycdn.com`, `seed-mix-image.spotifycdn.com`, `daily-mix.scdn.co`, `thisis-images.spotifycdn.com`; anything else is `FetchError::Refused` with no request sent. *Why:* the engine has no list of its own and fetches whatever URL the metadata carries, so this frontend checks before it sends anything (comment on `CDN_HOSTS`). The client sends no credentials, follows no redirects (*why:* a redirect could leave the allow-list), identifies as `spotagui`, times out after 15 s and refuses a body over `MAX_BYTES` = 10 MiB.
- **Local covers** (`localcover:` + a song's exact `file://` URI, `cache/local_art.rs`, prefix `LOCAL_COVER_PREFIX`) are the picture embedded in a local audio file. `Fetcher::bytes` branches on the prefix before the host policy and reads the tags on the cover worker through the engine's `infra::local::embedded_cover_bytes`, with the engine's own `file_uri_to_path` (percent-encoding, spaces, non-ASCII). Only this prefix reaches the disk and only through the tag reader; a plain `file:` URL stays `Refused`. Texture, palette, backdrop and `Covers::bytes` work as for any key. Without the `local-files` feature every such key is a quiet miss.
  - **Never stored on disk.** *Why:* reading a tag is cheap, a stored copy would stay stale when the user edits the file's picture, and thousands of local songs would push the Spotify covers out of the size-capped folder with copies of data already on disk.
  - **A song without a picture is normal.** It is a `Failed` with debug-level logging only. `local_art::Absent` remembers the key with the file's modification time, so the tags are not read again (a `stat` answers) until the file changes; the per-key `Covers` back-off also holds. A file that cannot be seen (moved, drive gone) is retried after `RETRY_AFTER`. A picture over `MAX_BYTES` counts as none.
  - Many songs of one album share a picture but each key is its own texture (decoded per song, evicted by the 96 MB cap); there is no de-duplication.
  - `fetchable` and `mosaic::has_picture` accept a local key as a card's own picture. A `mosaic:` made of local sources (a Local files folder's, see [local-files](../pages/local-files.md)) composes through the same path, is never stored in the disk cache and is made again each time.
- **Mosaic keys** (`mosaic:...`) are composed from four covers instead of downloaded; each source still passes the host policy. The rule and the background fill are in [playlist-mosaics.md](playlist-mosaics.md).

## The disk LRU (`DiskLru`)

- Cap `cover_cache_mb` (default 512 MB) from `settings.yml`, taken once at start from the loaded settings.
- One scan at startup (its own thread, `spotagui-cover-scan`) builds an in-memory index and trims; afterwards totals are kept by the writes and no fetch rescans. Leftover `.*.tmp` files older than 60 s are deleted by the scan.
- Writes are atomic (temp file then rename). Over the cap, the oldest files by modification time go until the total is under 90% of the cap. A read refreshes the stamp only when it is more than a day old (`TOUCH_AFTER`), so reading does not write on every frame. The folder is created with private permissions (`paths::ensure_private_dir`).
- Failure tolerance: an unreadable or missing file is just a miss; a failed store logs a warning and the cover is still shown from memory for that run.

## Where else it is used

`widgets/cover.rs` (`cover`, `paint`) draws the placeholder (the `raised` colour) while a texture is missing. The preferences "Covers" line measures this folder ([preferences.md](preferences.md)). The theme reads palettes ([theme-and-colour.md](theme-and-colour.md)).

## Tests that pin it

`cache/covers.rs`: one fetch then served from disk after a "restart", refused URLs (wrong scheme, port, userinfo, look-alike host, `file:`), oversize refused and nothing stored, concurrent askers make one fetch, back-off holds, a mosaic composed once and found again without its sources. `cache/local_art.rs` (feature `local-files`, a tiny WAV with an ID3v2 picture in a tempdir): a picture read for a path with a space and a non-ASCII letter, a file without one a quiet miss not re-read until its stamp changes, a missing file or non-file key unreadable and not remembered, an oversize picture a miss; in `covers.rs`: a local key is served from the tags and nothing stored, plain `file:` still refused, a mosaic of local sources does not panic. `cache/disk.rs`: the cap holds and oldest go first, scan rebuilds totals and trims, day-old touch, old temp swept. `cache/textures.rs`: store cap and LRU, a texture used this frame never evicted, no double counting, backdrop is small/dim/desaturated/opaque, its mean follows the cover's brightness, bucket shrink without enlarging. `cache/mod.rs`: the FNV-1a constants.

## Round 2 additions

- Hosts: `*.scdn.co` and `*.spotifycdn.com` subdomains pass the strict policy; look-alikes
  (`i.scdn.co.evil.example`, `evilscdn.co`) stay refused.
- Square crop: `textures.rs:centre_square` cuts a wide or tall picture to its middle square in
  `decode` for every size except `Size::Original` (never stretched).
- Big image: `Size::Original` (up to 2048 px, keeps its shape), `Covers::bytes(url)` (blocking, for a
  worker thread), `cache/download.rs`: `largest_url` (album cover `b273`/`1e02`/`4851` becomes
  `82c1`), `save_unique` (file name from the picture's name, `-1`, `-2` on a clash, exclusive
  create, never overwrites) and `dirs::downloads_dir` (`$XDG_DOWNLOAD_DIR`, else the user's
  download folder, else `~/Downloads`).
- `widgets/cover.rs:open_image(ctx, url, name)` opens the overlay from anywhere (the now-playing
  task can call it); `image_menu` is the cover's right-click "Open image"; the shell calls
  `image_viewer` last each frame. Escape or an outside click closes; a right click on the picture
  offers "Download image" and a status pill names the saved file.

`cache/textures.rs`: `the_covers_on_screen_come_before_the_ones_scrolled_past_which_are_dropped`, `a_waiting_cover_that_is_asked_for_every_frame_is_never_dropped`, `a_failed_cover_wakes_the_window_when_it_may_be_tried_again_and_not_before`.

## Known limits

- Only Spotify CDN hosts load; other URLs stay as the placeholder. The offline window still builds the normal `Covers` (see [offline-demo.md](offline-demo.md)).
- A download a worker has begun is not cancelled when its cover leaves the screen (it ends within the 15 s timeout).
- The palette map evicts an arbitrary entry at 64.

## Related

[playlist-mosaics.md](playlist-mosaics.md), [theme-and-colour.md](theme-and-colour.md), [page-cache.md](page-cache.md), [widgets.md](widgets.md), [../../architecture/overview.md](../../architecture/overview.md)
