# spotagui — Documentation

spotagui is a native egui window on the spotatui engine. These docs cover only what spotagui
adds and how it attaches to the engine; engine topics (the `App` state, the `Action` vocabulary,
the IoEvent pump, native streaming, Soloist, the CI legs) live in the root `AGENTS.md` and the
per-folder `AGENTS.md` files. Start with [architecture/overview.md](architecture/overview.md).

## architecture/ — how the code fits together

- [Overview](architecture/overview.md) — process model, the engine/window seam, module map of `src/egui_ui/`. **Start here.**
- [Engine seam rules](architecture/engine-seam-rules.md) — what a change must keep: additive-only engine edits, the `src/gates.rs` ratchets, no blocking, layout and icon rules.
- [Building and testing](architecture/building-and-testing.md) — commands, safe ways to run the app, test harness facts, `SPOTAGUI_*` switches.
- [Playtest](architecture/playtest.md) — `tools/playtest.sh`: scripted playback scenarios that check what shows and sounds and measure both delays.
- [Performance](architecture/performance.md) — the targets (startup, CPU, memory, binary size, upstream mergeability), how to measure them, the last measured values and what could not be measured.

## features/ — what spotagui does

- [Pages](features/pages/README.md) — home, library, collection, artist and track table, omnibox, lyrics, visualizer, party, fullscreen, context menu.
- [Shell](features/shell/README.md) — player bar and small layout, now column, preferences, theme and dynamic colour, caches and mosaics, keys, onboarding and engine choice, settings and remembered state, offline demo, packaging.

## claude-instructions/ — mandatory rules for agents

- [Working with the Docs](claude-instructions/documentation.md) — read before you touch, update after you change, record the why, write anonymized.
- [Documentation version policy](claude-instructions/documentation-version-policy.md) — manual: never invent versions or dates.

## meta/

- [Terminology](meta/TERMINOLOGY.md) — project vocabulary and the ask-before-acting rule.
