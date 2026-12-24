# Building and Testing spotagui

Commands, the safety rules for running the app from an agent session, and the facts of the test
harness. Architecture is in [overview.md](overview.md); the rules a change must keep are in
[engine-seam-rules.md](engine-seam-rules.md).

## Commands

Always point cargo at a build folder outside the repository (`CARGO_TARGET_DIR=<build folder>`),
never the repo's own `target/`.

```bash
# release build of the window
cargo build --release --no-default-features --features spotagui --bin spotagui

# small, fully optimized build (fat LTO, one codegen unit, size-optimized, stripped); output in <build folder>/optimized/
cargo build --profile optimized --no-default-features --features spotagui --bin spotagui

# lint (the bin target only, as upstream CI does)
cargo clippy --no-default-features --features spotagui --bin spotagui -- -D warnings

# tests
cargo test --no-default-features --features spotagui,self-update

# upstream still builds without the fork's feature (the fast upstream gate)
cargo check --locked --no-default-features --features telemetry,tui
```

Why: `--release` uses cargo's defaults so everyday builds are fast; the slow optimized settings moved to their own profile at the user's request.

Regenerate `Cargo.lock` after any `Cargo.toml` edit (CI passes `--locked`). Upstream's other
gates, the CI legs and the `gui/` and `desktop/` checks are in the root `AGENTS.md`; no workflow in
`.github/workflows/` builds the `spotagui` feature, so these commands are the only gate for it.
Check a test filter ran: a filter that matches nothing still exits 0, so read the
`N filtered out` count.

Playback behaviour and delays (mixed playlists, queue, skips, context switch) have their own
scripted test, `tools/playtest.sh`: see [playtest.md](playtest.md). Its `--live` mode builds the
`spotagui-playtest` binary (feature `playtest`) and uses the real login: **an agent starts it only
after the user's yes for that run**, muted and in a headless sway if there is one, as
[Running it from an agent session](playtest.md#running-it-from-an-agent-session) says. Lint it with
`cargo clippy --no-default-features --features playtest --bin spotagui-playtest -- -D warnings`.

## Safety rules for running the app

1. **NEVER run the `spotagui` binary bare, and never with the real engine, from an agent
   session.** (The one exception, the live playtest after the user's yes, is under Commands.)
   Not even `--help` or `--version` is a safe habit: a bare start opens a window on
   the user's desktop with their real Spotify login and starts the real player. *Why:* the comment
   in `run_spotagui` says "a mistyped flag must never start the real player".
   `runtime/egui.rs:parse_args` answers help, version and unknown arguments before the lock,
   log, login or window, but any start that is not one of the safe modes below reaches the real
   player, and `--debug` alone is a real start, not a safe mode (it only turns on debug logging).
2. **Run it only in a safe mode**, and only inside a headless compositor (rule 3):

   | Flag | What it does | Engine, login, lock |
   | --- | --- | --- |
   | `--offline [DIR]` | Demo window with an in-memory echo for the controls; pages come from `DIR`, or from the normal page cache when `DIR` is omitted | none |
   | `--write-demo-pages DIR` | Writes the demo pages into `DIR` and exits (no window); needs a folder | none |
   | `--probe-first-frame` | Opens the window, times the first painted frame, prints the line and closes | none |
   | `--probe-viz [SECONDS]` | Opens only the engine's audio capture (default 5 seconds), prints one line a second (peak and three band averages), exits; no window | none (audio capture only) |
   | `--debug` | Starts the real player with debug logging: **not safe** | real |
   | `-h`, `--help`, `-V`, `--version` | Print text and exit | none |

   An unknown argument exits with code 2 and a usage text; help, version and an unknown argument
   win over any mode wherever they stand (`args_tests` in `src/runtime/egui.rs`).
3. **Headless compositor, private folders.** Start a headless sway
   (`WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 sway -c <your own config>`), set the app's
   `WAYLAND_DISPLAY` to that sway's socket and all four `XDG_*_HOME` variables (config, cache,
   data, state) to private folders. *Why:* the
   offline window is not isolated by itself. It opens spotagui's own settings and cache folders
   (`egui_ui/dirs.rs`, siblings of spotatui's) and writes `settings.yml` (remembered window size and
   page) and the page and cover caches into them unless the `XDG_*_HOME` variables point
   elsewhere, and it still fetches real cover URLs over the network
   ([offline-demo.md](../features/shell/offline-demo.md)). A test window must also never open on the
   user's desktop, which `WAYLAND_DISPLAY` decides. Screenshots with `grim`, input with `swaymsg` and
   `wtype`.
4. **Stop only the processes you started**, by exact pid. No name-based kills (`pkill spotagui`
   and the like): the user may be running their own instance.
5. **Never read, print, log or commit the app's real config or cache folders.** They hold login
   tokens. Private folders from rule 3 are the only ones an agent may look into.

## Harness facts

- **`wtype` drops leading characters and cannot type `>` reliably.** Check the typed text in a
  screenshot before trusting it, and do not rely on `wtype` for the omnibox's `>` command mode.
- **`Response::has_focus()` is false without OS keyboard focus** (a test window has none). Ask
  `ctx.memory(|m| m.has_focus(id))` instead, as `src/egui_ui/shell.rs` and `pages/party.rs` do.
- **Time is injected.** The fullscreen page has a test-only field `Fullscreen.wall` that
  `Fullscreen::wall_now` returns instead of the local wall clock under `#[cfg(test)]`; fullscreen
  tests set it (a fixed date at 12:00:05) so the minute wake-up and clock text do not depend on
  when the test runs. Other time-dependent code takes `now: Instant` as an argument
  (`Publisher::publish`, `backfill_next`, `remember::Debounce`) so tests pass their own.
- **Tests run in a private path root.** Under `cfg(test)`, `core/paths.rs` resolves every
  implicit config, cache and state path to a process-private temp folder, so tests that call
  `dirs::Dirs::resolve` never touch real folders. Do not set environment variables in a test
  (root `AGENTS.md`); split the read into a function that takes the value.
- **Window logic is tested without a window**: `bar/logic.rs`, `layout.rs`, `nav.rs`,
  `viz.rs`, `cache/backfill.rs`, `engine_choice.rs` and `remember.rs` are plain functions over
  scalars; region tests run a headless `egui::Context` (`bar/mod.rs` uses `Context::default()` and
  `ctx.run_ui`).
- **Test names are behaviour sentences** without a `test_` prefix, colocated in
  `#[cfg(test)] mod tests` (or a `tests.rs` or `*_tests.rs` sibling, as in `menu/`, `prefs/`,
  `soloist/`).

## Environment switches

The Local files scenario `SPOTAGUI_OFFLINE_LOCAL` (`ready`, `scanning`, `missing`, `empty`, `nofolder`) is read by the offline window like the others; see [local-files](../features/pages/local-files.md). The `spotagui` feature carries the engine's `local-files` feature (the `Cargo.toml` comment above it says why): the real window scans the music folder from `behavior.local_music_path`, so a test window must point the XDG folders at private ones and never at a real music folder.

The `SPOTAGUI_OFFLINE_*` scenario variables (stale pages, lyrics, visualizer, party, Soloist,
Preferences) and `SPOTAGUI_TRACE_STARTUP` are read only by the offline window and the first-frame
trace. They are listed with their values in [offline-demo.md](../features/shell/offline-demo.md),
which owns them.

`SPOTAGUI_TRACE_REPAINT` (frames a second and their causes) and `SPOTAGUI_TRACE_VIZ=<file>` (one visualizer line a second, see [visualizer.md](../features/pages/visualizer.md)) work in the real window too. `SPOTAGUI_TRACE_SKIP=<file>` (an engine switch, `src/core/skip_trace.rs`; works in the real window and `--offline`, unset it costs nothing) appends one line per issued next, previous or advance with its origin and the time: use it to see what issued an unexpected extra skip. It sits beside `SPOTAGUI_TRACE_VIZ` and `SPOTAGUI_TRACE_MEM` ([performance.md](performance.md)).

## Known limits

- No workflow in `.github/workflows/` builds the `spotagui` feature: the local commands above are
  the only gate for the window code.
- The development flags are only as safe as the folders they run against (rule 3): `--offline`
  is not isolated from the real settings and cache folders by itself.
