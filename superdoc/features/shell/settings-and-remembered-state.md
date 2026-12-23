# Settings and remembered state — the frontend's own file

spotagui keeps its own small settings file, separate from the engine's `config.yml` and `state.yml`, plus the window size and last page it restores at launch. Files: `src/egui_ui/settings.rs`, `remember.rs`, `dirs.rs`, and their use in `src/egui_ui/mod.rs` (`Window::new`, `remember`, `dispatch`, `on_exit`).

## Where the files live (`dirs.rs`)

`Dirs::resolve()` takes the engine's config and cache folders from `core::paths` (`app_config_dir`, `app_cache_dir`) and swaps the last component: `<config home>/spotatui` becomes `<config home>/spotagui`, `<cache home>/spotatui` becomes `<cache home>/spotagui`. So an XDG override or relocated home is respected, and nothing here ever writes into the engine's folders (decision D25, header of `dirs.rs`). `Dirs::create` makes both with private permissions. `None` when there is no home: settings fall back to defaults and the caches are off. What is in the config folder: `settings.yml` (this page). The cache folder holds `covers/` ([cover-cache.md](cover-cache.md)) and `pages/` ([page-cache.md](page-cache.md)). For the engine's own folders and their owners see the root [AGENTS.md](../../../AGENTS.md) ("Config & on-disk files").

## `settings.yml` (`settings.rs`)

- **Format.** YAML of the struct `Settings`, defined by the `settings!` macro list (one line per field adds a field). `#[serde(default)]`: a missing key, an unknown key or an older file loads.

| Field | Default | Meaning |
| --- | --- | --- |
| `colouring` | `playlist_first` | where colours come from ([theme-and-colour.md](theme-and-colour.md)) |
| `colour_amount` | `subtle` | how much of the cover's colour the window takes: `colorful` (full) or `subtle` (toned down everywhere, as the Lyrics page was); lenient ([theme-and-colour.md](theme-and-colour.md)) |
| `cover_cache_mb` | 512 | cap of the on-disk cover folder |
| `texture_cache_mb` | 96 | cap of decoded textures in memory |
| `page_cache_mb` | 64 | cap of each page-cache folder |
| `keep_librespot` | false | the user chose the built-in player; the startup question is never asked again |
| `song_counter_reset` | false | the one-time switch-off of the engine's Global Song Counter has run. *Why:* the engine's default became off (`core/user_config.rs`), but a `config.yml` written earlier keeps its `true`; the runtime sends `SetSetting(behavior.enable_global_song_count, false)` once (`SettingsHandle::take_song_counter_reset`, taken in `runtime/egui.rs`), after which the user's own choice stands. The first-run prompt of the engine still asks once on a fresh install |
| `lyrics_offset_ms` | 0 | lyrics timing nudge (positive shows lyrics later); the engine keeps a nudge of its own that this window never touches |
| `viz_style` | `bars` | visualizer page style (`bars` or `glow`) |
| `glow_style` | `smooth` | how the glow reacts: `smooth` (as before), `reactive` (quick, true band order), `static` (no reaction, no capture); lenient (a damaged value reads as `smooth`) |
| `viz_smoothing` | `medium` | how calmly the visualizer follows the music: `off`, `low`, `medium` (the mock's constants), `high`; lenient (a damaged value reads as `medium`) |
| `max_volume` | 100 | the maximum volume in percent (10..100, clamped on use, a damaged value reads 100); mirrored into `volume::user_cap()` by the handle, which also pushes the output gain to the players; see [player-bar](player-bar.md) |
| `scroll_percent` | 100 | wheel scroll speed in percent of 108 points a notch (50..300, clamped, a damaged value reads 100); `style::sync_scroll` applies it to egui's `line_scroll_speed` each frame the bar draws |
| `collection_sorts` | empty | each collection page's remembered sort, keyed `playlist:<uri>`, `album:<id>`, `liked`, ...; the view only, the playlist on Spotify is never reordered; a damaged entry is dropped alone ([track-table.md](../pages/track-table.md#remembered-sort)) |
| `party_name` | empty | legacy: the name a guest once joined a party with. Read so old files parse, never used or written now: a guest joins under its Spotify display name (see `pages/party.md`) |
| `window_size` | none | inner size in points the last time the window was normal; no position, because Wayland has none |
| `last_page` | none | the page open when the window last settled or closed |

- **Tolerance of damage.** A value that does not fit its field, whichever field it is, costs that field alone: when the file does not parse as a whole, `settings.rs:parse` reads each key by itself and drops (and logs) those that fail. *Why for every field:* `lenient` was only on some, and one hand-edited or newer value in another field reset every setting. A file that is no list of keys, or cannot be read (not text, no permission), is renamed `settings.yml.bad` and defaults are used, so the next save never writes over it; an empty file is the defaults. A missing file creates nothing.
- **A refused window saves nothing.** When another spotagui already runs, the second window calls `SettingsHandle::stop_saving`: its changes (its window size, say) stay in memory. *Why:* a save writes the whole file from that window's copy, which put the first window's newer settings back.
- **Saving.** `SettingsHandle::update(change)` applies the change and, only when something changed, saves on a background thread: a temp file `.settings.yml.<pid>.tmp` in the same folder, then rename; saves run one at a time, each writing the latest value; a failure logs a warning. The write is a plain atomic replace (no private-permission helper; the folder itself is private). `wait_saved_for(limit)` bounds the wait at shutdown (2 s in `on_exit`).
- **Who writes.** Only commands from the window: `Command::Colour`, `ColourAmount`, `VizStyle`, `ToggleVizStyle`, `LyricsOffset`, `MaxVolume`, `ScrollSpeed`, `PlaylistsTabOrder`, `PlaylistsPinnedFirst`, `RememberSort` (`Window::dispatch`), `keep_librespot` (the startup question and the engine row), and the remembered size and page below.

`folders_first` (bool, default on, a damaged value reads as on) is the Library's "Folders first";
`Command::FoldersFirst` saves it and `Window::ui` feeds it to the Library page each frame.

`use_local_files` (bool, default **off**), `local_scan_at_start`, `local_play_mixed` and `local_allow_adding` (bools, default on; a damaged value reads as the default) are the Local files switches (Preferences > Library > Local files). `Command::LocalSwitch` saves them and copies them to `link::Shared` for the engine thread (`Shared::set_local_switches`); `Window::ui` repeats the copy each frame and feeds `library::State::local` and the Preferences `Env`. Off by default so that updating changes nothing; the lower three mean nothing while the first is off. See [local-files.md](../pages/local-files.md). `local_view` (`folders` default, `one_list`; a damaged value reads as the default; the file stores every value, so an installation that already saved `one_list` keeps it until switched; *Why Folders:* the user wanted it the default) says how the Local files page shows the music folder; it rides in `LocalSwitches.folders`. A remembered `last_page: LocalFiles` opens the Library when `use_local_files` is off.

`controls_playback` (bool, default **off**, a damaged value reads as off) is "spotagui controls playback (experimental)" (Preferences > Playback > Engine): `Command::ControlsPlayback` saves it and sets `pages::set_controls_playback`, which `Window::ui` repeats each frame; the tables read it through `table::controls`. See [sort-play.md](../pages/sort-play.md).

`sidebar_follow_library` (bool, default on), `sidebar_sort` (`last_listened`, `name`, `custom`; default `last_listened`), `sidebar_pinned_first` (bool, default on) and `sidebar_folders_first` (bool, default off) are the sidebar's settings (Preferences > Library > Sidebar); a damaged value reads as the default. The three own values are kept while the switch is on and apply when it goes off. `Command::SidebarFollow`, `SidebarSort`, `SidebarPinnedFirst` and `SidebarFoldersFirst` save them; `Window::new` and `Window::ui` feed `Settings::sidebar()` to `library::State::tab`, which the shell copies to `now::State::playlists_tab` and to the Preferences `Env`. **Migration** (`settings.rs:migrate_sidebar`): the keys `playlists_tab_order` and `playlists_pinned_first` of older files are read, only while their new key is missing: `last_listened` comes up as the switch off, Last listened, the saved pin value and folders mixed in (own folders-first off), so updating changes nothing on screen; `library`, a missing or a damaged key comes up with the switch on. The old keys are never written again, so a saved file's new keys cannot be overridden by them.

`library_sort` (`library_order`-style names: `library`, `custom`, `name`, `recent`; default `library`, an unknown or damaged value reads as the default) is the Library's sort for the Playlists section. `Command::LibrarySort` saves it when the sort menu changes it there; `Window::new` seeds the page with it once (`State::seed_sort`), so the left column's Playlists tab can drag in Custom order before the page was opened. See [library-ordering](../pages/library-ordering.md).

## Remembered window size and last page (`remember.rs`, `mod.rs`)

- **Size.** `normal_size(inner, maximized, fullscreen, previous)` keeps the last normal size while the window is maximised or fullscreen, ignores missing, non-finite or sub-1 values, rounds, and clamps to `MIN_WINDOW` (320 x 400) .. 7680. `initial_size(stored)` is the clamped stored size or the default 1200 x 750. The size is read from `ctx.content_rect()` (Wayland gives no inner position). The viewport also takes `MIN_WINDOW` as its minimum.
- **When written.** `Debounce<T>` (`remember.rs`): a value is written once it has stopped changing for `REMEMBER_QUIET` = 400 ms and the last write is at least `REMEMBER_GAP` = 1 s old, so dragging an edge writes nothing until it stops and nothing is written more than once a second; the stored value is never written again. `wait(now)` tells the window when to wake itself so an idle window still writes. `on_exit` writes the page and size that are still waiting.
- **Last page.** `Window::new`: a stored page other than Home opens instead of Home; the history holds just that page. The page's engine commands are held in `startup` until `Phase::Running` (`release_startup`) and dropped if the user left the page first; its disk snapshot is read at once (`Command::Restore`, [page-cache.md](page-cache.md)). An unknown or damaged page reads as none and opens Home.
- **Probe.** The first-frame probe (`--probe-first-frame`) always uses the default size, restores no page and writes nothing (`probe` flag).

## Tests that pin it

`settings.rs`: defaults and no file created, `keep_librespot`, unknown/missing keys, a broken file set aside, a bad value in every field in turn, a file that is no text, a refused window that changes nothing on disk, a changed value survives a reload, the lyrics offset, viz style, party name, a remembered sort (round trip, a damaged entry dropped alone), window size and last page defaults and round trips, an unknown page or damaged size reads as none without touching other settings, an unchanged value writes no file. `remember.rs`: stored size clamped and default, normal size rounding, maximised/fullscreen keep the last, absurd sizes ignored, the debounce (stored value not rewritten, quiet time, no write while moving, one write per second, `wait`). `dirs.rs`: spotagui folders are siblings, never inside the engine's. `mod.rs` window tests: the colour command changes and saves, the window opens on the remembered page, held commands wait for the engine, an unknown page opens Home, a page change is saved once it holds still, the size is saved on exit and a maximised size is not what is saved.

## Known limits

No window position is remembered. The probe and offline windows share the real settings folder unless the environment points elsewhere ([offline-demo.md](offline-demo.md)).

## Related

[preferences.md](preferences.md), [onboarding-and-engine.md](onboarding-and-engine.md), [page-cache.md](page-cache.md), [cover-cache.md](cover-cache.md), [offline-demo.md](offline-demo.md)
