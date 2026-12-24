# Architecture Overview

The first doc to read for spotagui. It says what spotagui is, how the process is shaped, where
the seam between engine and window runs, and which file under `src/egui_ui/` holds what. Feature
behaviour lives on the pages linked from the tables; engine topics live in the `AGENTS.md`
files, not here.

## Big picture

spotagui is a native desktop window (eframe/egui, Linux) on top of the spotatui engine. It is
a third frontend next to the terminal one (`src/tui/`) and the browser one (`src/gui/`, `gui/`,
`desktop/`). The fork adds exactly: the `src/egui_ui/` module, the `src/runtime/egui.rs` entry
point, the `src/bin/spotagui.rs` shim, the cargo feature `spotagui` (`Cargo.toml`) and the
bundled fonts in `assets/fonts/`; the few upstream files it touches are listed in
[engine-seam-rules.md](engine-seam-rules.md). Everything else is upstream and documented by the
root `AGENTS.md` and the per-folder `AGENTS.md` files; read those before touching the engine side. The rules every
spotagui change must keep are in [engine-seam-rules.md](engine-seam-rules.md); commands and
the safe way to run the app are in [building-and-testing.md](building-and-testing.md).

*Why a feature:* `spotagui = ["gui", ..., "dep:eframe"]` implies `gui` so every existing
`feature = "gui"` gate in the engine (display revisions, view getters, `runtime/startup.rs`,
`runtime/instance.rs`) applies without a `cfg` edit (comment above the feature in `Cargo.toml`).

## Process model

Two threads and one hand-off, all started from `src/runtime/egui.rs:run_spotagui`.

1. **Argument parsing first** (`parse_args`). Help, version and any unknown argument are answered
   before the log file, the instance lock, the config, the login or any window exist; only a bare
   start (optionally `--debug`) reaches the real player. The flags are in
   [building-and-testing.md](building-and-testing.md).
2. **The UI thread** is the main thread: `egui_ui::run_window` opens the eframe window. It paints
   before anything else happens, so the first frame does not wait for boot.
3. **The engine thread** (`spawn_engine`, thread name `spotagui-engine`, 16 MiB stack) owns its own
   tokio runtime and runs `engine`: the single-instance lock (`runtime/instance.rs`; a second
   instance publishes `Phase::Refused` and the window says so), `bootstrap::boot` with the
   window answering the first-launch questions (`egui_ui/onboarding.rs`), the engine-choice
   question (`hold_for_engine_choice`, before any player starts), `prepare_frontend`, then
   `serve_until_quit`. Auto-update is off (`no_update: true`).
4. **`serve_until_quit`** is the tick loop: a `tokio::select!` over the tick (`Driver::tick`, then
   `Publisher::publish`), the visualizer frame clock, the pump's "events handled" notification
   (publish at once), the window's inbox (`Inbound::{Action, Load, DismissError, Quit}`), the
   cover-lookup results and Ctrl-C or SIGTERM (`stop_signal`: a session's end or `kill` saves like a
   normal quit). When the window closes, or fails because the display went away, the engine saves the playhead
   (`Publisher::finish`), closes the IO channel and shuts the frontend down; the window waits for
   it for a bounded time (`ENGINE_STOP_GRACE` in `egui_ui/mod.rs`).

Offline and probe modes run no engine thread at all (`Mode::Offline`, `Mode::Probe`).

## Data flow

```
App (engine thread, behind Arc<Mutex<App>>)
      │  display revisions say which domain moved
      ▼
publish.rs:Publisher::publish        [engine side: builds views]
      │  collections.rs / catalogue.rs build the page and Home/Library views
      ▼
link.rs:Shared  (Mutex<Snapshot>, model.rs views as Arc fields)
      │  snapshot() = a handful of Arc clones, once per frame
      ▼
mod.rs:Window::ui -> shell.rs:show   [UI thread: draws, never locks App]
      │  regions return Vec<Command>
      ▼
mod.rs:Window::dispatch
      ├─ spotagui's own settings (colour, viz style, lyrics offset, party name): settings.rs
      ├─ Command::Restore: read a page snapshot from disk (cache/pages.rs), UI side
      └─ otherwise Inbound over an unbounded channel
            ▼
      runtime/egui.rs:serve_until_quit
            ├─ Inbound::Action  -> app.apply(Action::...)      (shared vocabulary)
            ├─ Inbound::Load    -> load(): app.dispatch(IoEvent::...) via the pump
            └─ Inbound::DismissError -> app.clear_api_error()
```

- `Shared::update` changes the snapshot and requests a repaint; `update_quietly` does not
  (the playhead, which the window interpolates). Neither side waits for the other: the UI clones
  a snapshot, the engine sends on an unbounded channel. The one blocking wait is the engine
  side asking a first-launch question and waiting for the window's answer
  (`egui_ui/onboarding.rs`, `Questions`), and that wait gives up when the window closes.
- The visualizer's levels do not go through the snapshot (`link.rs:Shared::viz`,
  [visualizer.md](../features/pages/visualizer.md)).
- *Why a snapshot of `Arc` views:* `model.rs` says the UI only ever holds cheap `Arc` clones and
  never `App`; `Publisher` rebuilds only the views whose revision moved (`publish.rs` module
  comment) and wakes the window only when one came out different. Page views derive serde so they can be cached on disk ([page-cache](../features/shell/page-cache.md)).

## Module map: `src/egui_ui/` and the entry point

Every file and folder under `src/egui_ui/` is named once below, with the page that covers it.
The feature indices are [features/pages/README.md](../features/pages/README.md) and
[features/shell/README.md](../features/shell/README.md).

### The seam and the frame (covered on this page)

| Path | Role |
| --- | --- |
| `src/runtime/egui.rs` | Entry point: argument parsing, engine thread, `serve_until_quit`, background cover lookup, `--probe-viz` |
| `src/egui_ui/local_match.rs` | The `Matcher` that resolves a Spotify playlist's local rows (`spotify:local:...`) to scanned files; built per scan by `runtime/local_library.rs`, used by the `Publisher` ([local-files](../features/pages/local-files.md)) |
| `src/egui_ui/queue_locals.rs` | Lays a mixed playlist's upcoming local songs (`App::mixed_upcoming`) between Spotify's rows in the Queue tab's "Next from" group ([now-column](../features/shell/now-column.md)) |
| `src/core/mixed_plan.rs`, `src/core/app/mixed_playlist.rs`, `src/runtime/mixed_read.rs` | A playlist that mixes Spotify songs with local files, played in order ("watch and insert"): the pure order/boundary/shuffle decisions, the `App` session (hooks in `transport.rs`, `queue_own.rs`, `queue.rs`, the driver tick and `infra/local/dispatch.rs`) and the runtime's order read and entry resolution ([local-files](../features/pages/local-files.md)) |
| `src/runtime/playlist_edits.rs` | The window's edits of playlists and liked songs: one ordered worker beside the pump, and what each answer changes ([playlist-editing](../features/pages/playlist-editing.md)) |
| `src/runtime/library_sync.rs` | What keeps the library whole and current beside the pump: retries after a start without network, the later pages of the saved lists, songs liked elsewhere ([library-sync](../features/shell/library-sync.md)) |
| `src/runtime/smart_dj.rs`, `src/runtime/local_library.rs` | Engine-thread sessions the window reads from the snapshot: the Smart DJ session ([smart-dj](../features/shell/smart-dj.md)) and the Local files list, scanned off the loop with a generation per scan ([local-files](../features/pages/local-files.md)) |
| `src/bin/spotagui.rs` | Binary shim (`--version` shortcut, then `run_spotagui`) |
| `src/egui_ui/mod.rs` | `run_window` (eframe setup, caches open before the engine), `Window` (the `eframe::App`), `Window::dispatch` (where `Command`s are routed), remembering size and page |
| `src/egui_ui/publish.rs` | `Publisher`: engine-side view builders, revision diffing, playhead, mosaic backfill hooks, saving page snapshots |
| `src/egui_ui/collections.rs` | Engine-side builders for the playlist, album, artist, podcast and liked-songs views (each view carries the key of the page it belongs to) |
| `src/egui_ui/catalogue.rs` | Engine-side builders for the Home and Library views; a section the engine has not loaded keeps the previous view |
| `src/egui_ui/model.rs` | The view types the UI reads (`Snapshot`, `Phase`, `PlaybackView`, `CollectionView`, `HomeView`, ...); a new screen adds its struct here, an `Arc` field on `Snapshot` and a builder in `publish.rs` |
| `src/egui_ui/predict.rs` | What a click or a song's end will play, laid over the snapshot until the engine confirms ([prediction](../features/shell/prediction.md)) |
| `src/egui_ui/link.rs` | `Command` (UI to engine), `Inbound` (what the engine loop receives), `Load`, `Shared`, `UiLink`/`EngineLink`, `pair` |
| `src/egui_ui/shell.rs` | The frame: bottom bar, left column, content area as nested panes; overlays (Preferences, key cheat sheet); fullscreen mode; small-layout screens (`Screen::{Player, Content}`) |
| `src/egui_ui/nav.rs` | `Page`, `Target`, `Tab` and the back/forward history; pure data with no egui |
| `src/egui_ui/layout.rs` | `Form::{Normal, Small}` and the switch thresholds ([small-layout.md](../features/shell/small-layout.md)) |

### Files and folders with a feature page

| Path | Role | Page |
| --- | --- | --- |
| `bar/` | Bottom player bar (`left`, `centre`, `right`, `devices`, `logic`); `small.rs` is the small-layout player and now-playing strip | [player-bar](../features/shell/player-bar.md), [small-layout](../features/shell/small-layout.md) |
| `now/` | Left column (`words.rs` clickable title words, `typing.rs` track-change typing): big cover, title block, "Playing from", Playlists / Queue / History tabs and lists | [now-column](../features/shell/now-column.md) |
| `prefs/`, `widgets/prefs.rs` | Preferences sheet (audio caches, colouring, dropdown) | [preferences](../features/shell/preferences.md) |
| `soloist/`, `engine_choice.rs`, `onboarding.rs`, `content.rs` | Soloist setup panel; the Soloist-or-built-in startup question; first-launch questions in the window; `content.rs` is the UI content area (the boot and connection screen before the engine runs, the pages with their top strip after) | [onboarding-and-engine](../features/shell/onboarding-and-engine.md) |
| `theme.rs`, `style.rs` | Colours from covers and their fade; fonts, base palette and frames | [theme-and-colour](../features/shell/theme-and-colour.md) |
| `glyphs.rs` | Lazy system-font fallback for characters the embedded fonts lack ("♪", block elements, CJK, symbols) | [widgets](../features/shell/widgets.md) |
| `widgets/` (the rest) | Icon button, slider, cover, track row, kbd chip, svg icon painter, `icons.rs`, `clip.rs` (list keys and clipboard: [track-clipboard](../features/pages/track-clipboard.md)) | [widgets](../features/shell/widgets.md) |
| `cache/covers.rs`, `disk.rs`, `textures.rs`, `mod.rs` | Cover bytes, disk LRU, textures, palettes | [cover-cache](../features/shell/cover-cache.md) |
| `cache/mosaic.rs`, `backfill.rs` | Playlist mosaics and their paced background fill | [playlist-mosaics](../features/shell/playlist-mosaics.md) |
| `cache/pages.rs` | Page snapshots shown stale at once | [page-cache](../features/shell/page-cache.md) |
| `toast.rs` | The pill of the engine's messages above the bar, and the notice kept out of it | [toast](../features/shell/toast.md) |
| `scroll.rs` | A wheel scroll stays with the region it started in | [scroll](../features/shell/scroll.md) |
| `keys.rs`, `cheat.rs` | The one key table and the cheat sheet generated from it | [keys](../features/shell/keys.md) |
| `settings.rs`, `remember.rs`, `dirs.rs` | spotagui's own `settings.yml`, remembered size and page, its config and cache folders | [settings-and-remembered-state](../features/shell/settings-and-remembered-state.md) |
| `offline.rs`, `demo.rs`, `trace.rs` | The in-memory echo and `SPOTAGUI_OFFLINE_*` scenarios; invented demo data; first-frame timing | [offline-demo](../features/shell/offline-demo.md) |
| `pages/mod.rs` | The page dispatcher: history, fade, `Pick`, refresh rules | [pages index](../features/pages/README.md) |
| `pages/home.rs`, `pages/card.rs` | Home; cover cards and grid | [home](../features/pages/home.md) |
| `pages/library.rs` | Library | [library](../features/pages/library.md) |
| `prefs/music.rs`, `pages/library.rs:local` | The Preferences > Library > Local files page (the four switches, off by default, and the music folder); the Local files tile of the Library; the Local files page is `pages/collection.rs` with `Kind::Local` | [local-files](../features/pages/local-files.md) |
| `pages/collection.rs` | Playlist, album, artist, show and liked-songs pages: hero, actions | [collection](../features/pages/collection.md) |
| `pages/artist.rs` | The artist page's Popular length, discography shelves, Fans also like | [artist](../features/pages/artist.md) |
| `pages/table.rs` | The track table | [track-table](../features/pages/track-table.md) |
| `menu/` | Track-row context menu (`mod.rs` decides entries, `draw.rs` paints) | [context-menu](../features/pages/context-menu.md) |
| `pages/omni.rs` | Search and command box | [omnibox](../features/pages/omnibox.md) |
| `pages/search.rs`, `spotify_link.rs` | The search page (tabs, deep-search lists) and the pure Spotify link parser the omnibox uses | [search](../features/pages/search.md), [omnibox](../features/pages/omnibox.md) |
| `pages/strip.rs` | Top strip: back/forward, tabs, sync indicator | [strip](../features/pages/strip.md) |
| `pages/lyrics/` | Lyrics page (`backdrop`, `layout`, `stack`, `sync`, `timing`) | [lyrics](../features/pages/lyrics.md) |
| `pages/visualizer/`, `viz.rs` | Visualizer page (`glow`) and the capture and smoothing numbers | [visualizer](../features/pages/visualizer.md) |
| `pages/party.rs` | Listening-party page | [party](../features/pages/party.md) |
| `pages/fullscreen.rs` | Fullscreen ambient view | [fullscreen](../features/pages/fullscreen.md) |

The two layouts (`Form::Normal`, `Form::Small`), their thresholds and the three-pane frame
(`shell.rs`: `BAR_HEIGHT`, `LEFT_WIDTH`) are covered by [small-layout](../features/shell/small-layout.md)
and [now-column](../features/shell/now-column.md).

## Where to look for X

- **A new view the UI needs:** struct in `model.rs`, `Arc` field on `Snapshot`, builder in
  `publish.rs` (page views in `collections.rs`/`catalogue.rs`), bump `cache/pages.rs:PAGE_VERSION`
  if a saved view changes shape.
- **A new control that changes engine state:** return a `Command::act(Action::...)` from the
  region; the existing `Action` vocabulary in `src/core/action/` must already have it (see
  [engine-seam-rules.md](engine-seam-rules.md)).
- **A new setting of spotagui's own:** one line in the `settings!` list in `settings.rs`, plus a
  `Command` variant in `link.rs` and its arm in `Window::dispatch` (`mod.rs`) if a region sets it.
- **A new page:** `nav.rs:Page` (and `Tab` if it has a tab), a file under `pages/`, its arm in
  `pages/mod.rs`; offline data in `demo.rs`/`offline.rs`.
- **A key:** the table in `keys.rs`; the cheat sheet follows it automatically.
- **Cover or page caching:** `cache/` (sizes come from `settings.rs`).
- **A list the engine thread owns (not `App` state), built off the loop:** `runtime/local_library.rs` (the Local files list), published into `Snapshot.local` and `Collections.local`; see [local-files](../features/pages/local-files.md).
- **A background engine-side read:** `runtime/egui.rs:first_covers` through
  `infra::network::requests::spotify_get_typed_for`.
- **Window size thresholds / small layout:** `layout.rs`, `bar/small.rs`, `shell.rs`.
- **Argument parsing, shutdown, tick order:** `runtime/egui.rs`.
- **Engine behaviour (playback owner, IoEvent pump, native streaming, Soloist):** the root
  `AGENTS.md` and `src/core/app/AGENTS.md`, `src/infra/network/AGENTS.md`,
  `src/infra/player/AGENTS.md`, `src/infra/soloist/AGENTS.md`.
