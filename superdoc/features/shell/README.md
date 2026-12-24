# Shell capabilities of spotagui

The parts of the egui frontend that are not a page: the bottom bar, the layouts, the left column, the Preferences sheet, colour, the caches, keys, first launch, the frontend's own settings, the offline window and the shared widgets. One page per capability. Start with [../../architecture/overview.md](../../architecture/overview.md) for the process shape and the engine/UI seam; the pages themselves (home, library, collections, artist, track table, context menu, omnibox, lyrics, visualizer, party, fullscreen) are in [../pages/README.md](../pages/README.md). Vocabulary: [../../meta/TERMINOLOGY.md](../../meta/TERMINOLOGY.md). Rules for touching engine code from the UI: [../../architecture/engine-seam-rules.md](../../architecture/engine-seam-rules.md); building and testing: [../../architecture/building-and-testing.md](../../architecture/building-and-testing.md).

## Window regions

- [Player bar](player-bar.md) — `bar/`: transport, scrubber, volume, device picker, like.
- [Prediction](prediction.md) — `predict.rs`: the song, place and queue shown at the click, before the engine answers.
- [Small layout](small-layout.md) — `layout.rs`, `bar/small.rs`: enter/leave thresholds, the Player and Content screens, the now-playing strip.
- [Now column](now-column.md) — `now/`: cover, title, Queue / History tabs and rows.
- [Preferences](preferences.md) — `prefs/`, `widgets/prefs.rs`: the sheet, frontend vs engine settings, the dropdown.
- [Keys](keys.md) — `keys.rs`, `cheat.rs`, `widgets/kbd.rs`: the shortcut table, typing blocks keys, the help overlay.
- [Selection and reordering](selection.md) — `widgets/select.rs`, `reorder.rs`, `dnd.rs`: the multi-selection of every track list, the multi-track menu, dragging a selection, drag-reorder of the own queue.
- [Toast](toast.md) — `toast.rs`, `publish.rs:status_view`: what the engine says, as a pill above the bar; what is kept out.
- [Wheel scroll ownership](scroll.md) — `scroll.rs`: a wheel scroll stays with the region it started in.
- [Widgets](widgets.md) — `widgets/`: buttons, slider, cover, row, icons, SVG painter, house rules.

## Colour and caches

- [Theme and colour](theme-and-colour.md) — `theme.rs`, `style.rs`: which cover colours the window and the open page take.
- [Cover cache](cover-cache.md) — `cache/covers.rs`, `disk.rs`, `textures.rs`: fetch, host policy, LRU, textures, palettes.
- [Playlist mosaics](playlist-mosaics.md) — `cache/mosaic.rs`, `backfill.rs`: 2 x 2 pictures for image-less playlists, and the background fill.
- [Page cache](page-cache.md) — `cache/pages.rs`: page snapshots shown at once.
- [Library sync](library-sync.md) — `runtime/library_sync.rs`: retries after a start without network, refreshes, lists read whole, songs liked elsewhere.

## Startup, settings and development

- [Onboarding and engine choice](onboarding-and-engine.md) — `onboarding.rs`, `engine_choice.rs`, `soloist/`, `content.rs`: first-launch questions, pairing, Soloist or librespot.
- [Settings and remembered state](settings-and-remembered-state.md) — `settings.rs`, `remember.rs`, `dirs.rs`: the frontend's own file, window size, last page.
- [Offline window, demo data and probes](offline-demo.md) — `offline.rs`, `demo.rs`, `trace.rs`: `--offline`, demo pages, first-frame probe.
- [Packaging](packaging.md) — `install.sh`, `spotagui.desktop`, `icon.png`, `egui_ui/icon.rs`, `SPOTAGUI.md`: what ships beside the binary and the window icon.

`content.rs` (the boot screen and Soloist notices) is covered in the onboarding page; the pages inside the content area are in [../pages/README.md](../pages/README.md).
- [smart-dj.md](smart-dj.md) — the Smart DJ button: analyse a playlist and play it in a smooth order.
