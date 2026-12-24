# Engine Seam Rules

The rules a change to spotagui must keep so the fork stays mergeable with upstream spotatui and
the window stays a thin layer over the engine. Process and data flow are in
[overview.md](overview.md); how to build and run safely is in
[building-and-testing.md](building-and-testing.md).

## 1. Engine edits are allowed, but additive only

A window feature may change engine code when the window needs it, but only additively: new
functions, routes, fields and settings next to the existing ones. No refactors, renames, moves or
deletions of upstream code. `src/tui`, `src/gui`, `gui/` and `desktop/` get only the lines a build
needs (a match arm, regenerated bindings), never behaviour changes. Keep the `src/gates.rs`
traps in mind (rule 2): an additive edit that moves a coupling counter is still a failed gate. Read
the folder's `AGENTS.md` (`src/core/action/`, `src/infra/network/`, `src/infra/audio/`, ...) first.
Engine-side edits so far: `Cargo.toml`/`Cargo.lock`, `src/lib.rs`, `src/runtime/mod.rs`,
`src/runtime/logging.rs`, and `src/infra/local/mod.rs` (additive: `LocalSource::all_tracks`, the flat scan of every song under the music root with the existing walk and tag reader, and `expand_home`; used only by `runtime/local_library.rs`), `src/egui_ui/widgets/dnd.rs` (one line: the add-to-playlist rule `model::can_join_playlist`), and `src/infra/audio/analyzer.rs` (the opt-in input levelling,
`normalise_input`, and the opt-in lighter smoothing, `set_noise_reduction`, with `Cava::set_noise_reduction` in `cavacore/mod.rs` and a re-export in `infra/audio/mod.rs`; both set only by `src/runtime/egui.rs`; the terminal's analyzer is unchanged).
The mixed playlist session (row 12) adds, additively: `src/core/mixed_plan.rs`, `src/core/app/mixed_playlist.rs` (a private `mixed` field on `App`, no new `pub` field), one-line hooks in `core/app/transport.rs` (`next_track`, `previous_track`, `force_previous_track`), `core/app/queue_own.rs` (`mute_queue_check_for`, the pop in `queue_track_started`, `start_queue_head`), `core/app/queue.rs` (`queue_track` accepts a queued file while a session runs), `core/app/playback_routing.rs` (`soloist_position_ms`), `core/driver/mod.rs` (`mixed_tick` before the decoded auto-advance) and `infra/local/dispatch.rs` (`route_local_event` offers a skip event to the session first). The one shuffle state per mixed playlist adds short hooks in `core/app/shuffle_repeat.rs` (`shuffle`, `set_decoded_shuffle`), `infra/media_metadata.rs` (`playback_snapshot_with` lays the session's shuffle over the snapshot; `raw_playback_snapshot` is the one without it), `core/driver/presence.rs` (the MPRIS decoded branch) and `runtime/startup.rs` (the MPRIS native fast path notes the change). With no session every hook is a no-op.
The library sync adds methods to `core/app/library_settle.rs` (own edits, taken-out items, new likes) and one-line calls to them in `infra/network/library.rs` and `metadata.rs`. One upstream condition changed: page one of a playlist refresh no longer replaces a list that is already whole (`get_current_user_playlists`), which the terminal's sidebar shares; why is on [library-sync](../features/shell/library-sync.md).
To check: `git diff <upstream merge-base> HEAD --stat` outside `src/egui_ui/`.

**Why:** the user, 2026-11-28: "Honestly, we could just modify the original and make it fully
custom, if that earns us more and better control." Additive-only because upstream ships fixes when
Spotify's internal API changes; a diverged engine would have to redo each of them by hand, while
additions merge cleanly.

- **Read the engine's content with `Shared::engine_snapshot()`** in `publish.rs` and `runtime/egui.rs`. `Shared::snapshot()` carries the window's guess of what plays ([prediction](../features/shell/prediction.md)); an engine decision made from it would act on a guess.

## 2. The ratchets in `src/gates.rs` that spotagui files trip

`src/gates.rs` is a test run by `cargo test`. It measures coupling counters by text-scanning the
sources and compares them with `tools/gates.count`. Every coupling counter is pinned exactly, so
a spotagui file that adds one fails the test. The ones that reach `src/egui_ui/` and
`src/runtime/egui.rs`:

- **`crate_tui_refs_outside_tui`**: the count of the text `crate::tui` in every `.rs` file outside
  `src/tui/` (this file excepted). Comments and strings count. spotagui files must not contain it
  at all, not even in a comment. The `headless` CI leg (no `tui` feature) turns a real import into
  a compile error too (root `AGENTS.md`).
- **`view_writes_outside_tui`**: the count of `<receiver>.view.<field>` followed on the same line
  by `=` or a compound assignment, in every file outside `src/tui/` and `src/core/app/`, **tests
  included**. Never write `app.view.<field> =` in spotagui, not even in a test. Presentation
  state of the window lives in the window's own structs (`shell::State` and friends), not in
  `App.view`.
- **`direct_playback_context_reads`**: the count of `.current_playback_context` on non-comment
  lines in every `.rs` file except `src/core/app/playback_routing.rs`, `src/infra/media_metadata.rs`
  and `src/gates.rs`. Never mention it in spotagui code. Ask the ownership-aware accessors
  instead (`App::playback_view()`, `App::playback_owner()`, as `runtime/egui.rs:sounding` does).
- **`pub_fields_on_app`**: the count of `pub`/`pub(crate)` fields of `App` in
  `src/core/app/mod.rs`; it may only fall. spotagui adds none, which rule 1 already implies.
- **`test_attribute_total`** (an adoption floor, it may only rise): spotagui's colocated tests
  count toward it. Do not edit this floor in a change; `.github/workflows/gates-floor.yml` raises
  it on `main` after the merge. Deleting tests lowers it and fails the gate.

**Why:** `src/gates.rs` states the purpose: each counter measures coupling that must reach zero
before a second frontend can share the core. `direct_playback_context_reads` exists because the
cached Spotify context names the suspended track while another source owns the sink, so a direct
reader can show the wrong track (comment on `count_playback_context_reads`). The other counters'
reasons are in the same file's module comment.

## 3. The UI never blocks on the engine and never touches `App`

The window reads a `Snapshot` (`link.rs:Shared::snapshot`) and returns `Command`s; it never locks
`App`, never calls `app.dispatch`, never awaits. `Window::dispatch` (`src/egui_ui/mod.rs`) is the
only place a `Command` leaves the window; the engine thread turns it into `app.apply(Action::...)`
or an `IoEvent` through the pump in `runtime/egui.rs:serve_until_quit`. Slow work (disk reads of
page snapshots, cover decode, cover download) runs on worker threads (`cache/`) and repaints the
window when done.

**Why:** `link.rs` module comment: neither side ever waits for the other. A frame that waited on
the engine would freeze the window while the engine boots, logs in or reconnects, and the window
is meant to paint in every `Phase`.

## 4. Background engine-side work goes through the existing request funnel

A read the window wants that the engine does not already publish is done on the engine side,
through the request funnel with its rate-limit window, and writes nothing to `App`. The worked
example is the playlist mosaic backfill: `runtime/egui.rs:first_covers` calls
`infra::network::requests::spotify_get_typed_for` for the first tracks of an image-less playlist,
paced by `cache/backfill.rs` (one lookup at a time, about one a second, at most `BUDGET` per
session, a failure that says to slow down ends the run). Never call Spotify directly, never send
the internal login's token to `api.spotify.com` (root `AGENTS.md`, "Dispatching network calls").

**Why:** the funnel carries the rate-limit window, deadline and payload normalization the engine
relies on; a side channel would bypass the rate gate. The cover CDN downloads in `cache/covers.rs`
are plain HTTPS GETs that carry no credentials.

## 5. Layout is nested vertical and horizontal boxes

egui layout is built from nested vertical and horizontal containers (panes, `ui.vertical`,
`ui.horizontal`, boxes of a computed size), not hand-placed positions. `shell.rs` nests three
panes (bottom bar, left column, content); `bar/mod.rs` sizes each bar column as a box of exactly
the computed size and lets what is inside lay itself out. Do not position widgets with absolute
rectangles to match the mock; compute a container size and nest.

**Why:** it is the project owner's explicit layout rule: hand-placed positions broke at other window sizes, while nested boxes follow the size they are given.

## 6. The mock is the visual reference

`design/mockup.html` is the reference for sizes, colours and timings. Module comments cite its
class names (`.ctrlbar`, `.qrow`, `.tbl`, `.amb`, ...). Take numbers from its source, not from
memory or from another screenshot, and keep the citation in the module comment when you port a
piece.

**Why:** the owner approved `design/mockup.html` as the visual reference, so sizes, colours and timings are taken from its source instead of being guessed.

## 7. Icons are copied, never drawn or resized

Do not draw, edit or resize an icon. The window's icons are the mock's own path data in
`widgets/icons.rs`, painted by `widgets/svg.rs` (a small path parser; strokes get round caps and
joins). One exception in kind, not in rule: the gear is generated geometry. `gear_paths`
builds the outline and the hole from one centre: 8 teeth (`TEETH`), tip radius 9.0, root radius
6.9, hole radius 3.0 in the 24-unit view box (`TIP`, `ROOT`, `HOLE`), every point a radius at an
angle around the same centre, so the hole and the ring of teeth share the centre by
construction (a test, `the_gears_hole_and_teeth_share_the_viewboxs_centre`, pins this). Project
and app icons elsewhere in the repo are copied from their masters, never redrawn.

**Why:** the code comment on `gear_paths` gives the technical reason for generating the gear (the
mock's own gear path is not symmetric, which put its hole off centre). Icons are only copied because the owner supplies them, and agent-drawn or resized icons were judged broken; the gear is the one exception, generated geometry after a traced path turned out off centre.

## Round 4 additions (row 87)

Engine calls the window now makes beyond `Action`s, all through `link::Call` (an `App` method with no `Action`): `request_track_details` (Track info, album footer), `move_library_item` (card menu "Move to folder", Custom order drag), plus the runtime-owned `SmartDj`. The Smart DJ session lives in `runtime/smart_dj.rs`, not in `App`: it reads the playlist through the same request funnel as the membership read, uses `request_track_features` / `track_features` / `seed_track_features` (row 86), and plays through `Action::PlayUris` and `Action::PlayContext`. Commands a deep widget cannot return (card menus) are parked in `widgets::pending` and taken by the shell. No `src/core` or `src/infra` file was changed by row 87. See [../features/shell/smart-dj.md](../features/shell/smart-dj.md), [../features/pages/card-menu.md](../features/pages/card-menu.md).
