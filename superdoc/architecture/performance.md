# Performance — targets, how to measure, last measured values

The plan's acceptance numbers for the window, the exact way to measure each, what was measured last and what could not be. Safety rules for running the binary are in [building-and-testing.md](building-and-testing.md) and apply to every command here; the demo window used for measuring is in [../features/shell/offline-demo.md](../features/shell/offline-demo.md).

## Why a playing window repaints, and the rule

An idle-but-playing window draws only as often as what is visible changes. Each cause of a repaint is an explicit `request_repaint_after(delay)`; an immediate `request_repaint()` is for a tween that is in flight and must end exactly at its target (`theme.rs` colour fades, `pages/mod.rs` page fade) or for a page that animates by design (Lyrics, Visualizer).

| Source | Cadence | Visible condition |
| --- | --- | --- |
| Playhead and both clocks (`mod.rs`, `PLAYHEAD_REPAINT`) | 500 ms | playing |
| Playing row's bars (`table.rs`, `BARS_FRAME`) | 100 ms | playing and the row's number cell on screen (`bars_wake`) |
| Lyrics (`lyrics/mod.rs`, `FRAME`) | 33 ms | playing, synced or with a cover |
| Visualizer scene (`visualizer/mod.rs`) | every frame while levels move, else `SWEEP_FRAME` | page open |
| Volume card (`bar/vpop.rs`) | none while the pointer is on it; one wake-up at the end of its 250 ms grace | the card is open |

**Why:** a repainted frame redraws the whole window (egui keeps no damage regions), so the cost of an idle playing window is frames per second times the cost of a frame, and a frame costs about 30 ms of CPU in software rendering. A small animation (three 3 point bars) must therefore not set the frame rate: the playing row's bars asked for 20 frames a second (50 ms) and made a playlist page cost 50% of a core in software instead of 6%; at 10 frames a second it costs 25%. The 500 ms playhead cadence is not slack: the elapsed clock changes at whole seconds and the remaining clock (`remaining_clock`, rounded to the nearest second) half a second off, so two redraws a second is the least that shows both correctly.

**Diagnostic.** `SPOTAGUI_TRACE_REPAINT=1` prints, once a second on stderr, `spotagui: repaint: N frames; 20x file:line | ...`: the frames drawn and the call sites that asked for them (egui's `Context::repaint_causes`, needing no cargo feature), six most frequent (`trace.rs`, `RepaintTrace`). To find what keeps a window repainting: open the page in the demo, press Space, read the lines; a file:line with N close to the frame rate is the cause (found this way: `table.rs` bars, `lyrics/mod.rs`, `visualizer/mod.rs`). A line that is not `mod.rs` `PLAYHEAD_REPAINT` on Home, Library or the small layout is a regression.

**Memory diagnostic.** `SPOTAGUI_TRACE_MEM=<file>` (works in the real window and `--offline`; unset it costs nothing) makes the `spotagui-mem` thread (`runtime/egui.rs`, `mod mem`) append one line every 10 s: `<age>s RssAnon_kb= RssFile_kb= Pss_Anon_kb= VmSwap_kb= heap_used_kb= heap_free_kb= mmapped_kb= trim_ms=` (`/proc/self/status`, `smaps_rollup`, glibc `mallinfo2`, and the duration of the last `malloc_trim`), plus one `font loaded: <file> <bytes> bytes, mapped|heap` line each time a system fallback font is loaded (`glyphs.rs:font_data`). To measure a real session: `SPOTAGUI_TRACE_MEM=$HOME/tmp/mem.log spotagui`, use it for an hour, read the file; `RssAnon_kb` is the number to watch, `VmSwap_kb` is what the kernel already moved out, and `heap_used_kb` is what the program really holds (the gap to `RssAnon_kb` is freed-but-kept memory). Two switches exist to compare against the old behaviour: `SPOTAGUI_MALLOC_ARENAS=<n>` (default 2; `0` turns off the arena limit and the trims) and `SPOTAGUI_FONTS_ON_HEAP=1` (read fallback fonts onto the heap as before).

**A tick with nothing new costs nearly nothing.** `App::note_display_changes` runs four times a second and after every action and answer, with the app lock held. It used to compare the whole track table and rebuild the set of liked ids each time: 5.5 ms with 5,000 rows and 5,000 Liked Songs (test profile), about 1 to 3 µs now (`the_cost_of_a_quiet_tick_with_long_lists`, an ignored test that prints it). The long lists (`App.track_table`, `library`, `liked_song_ids_set`) are `Tracked` (`core/app/models.rs`): any mutable borrow gives them a new stamp, and only then is the content compared. *Why a wrapper and not a counter that writers bump:* dozens of places write the table, most of them upstream's; a forgotten bump would be a page that never updates, and the compiler cannot forget. A borrow that changes nothing only costs the old comparison.

Likewise `Publisher::publish_views` updates the snapshot (which redraws the window) only when some view came out different, a held playlist reload is built again only when its rows, its time limit or an answered edit can have ended it (`hold_due`), and `SettingsHandle::get` hands out a shared `Arc`.

**The measuring trap.** The previous measurement's "playing on Home, 184%" was not Home: the window restores the last page (`settings.yml` `last_page`), and the run before it had left the Visualizer there, so the "Home" row was Visualizer Bars (its 62 frames a second, 185%, match that row; its screenshot shows the Visualizer). Always set `last_page` explicitly in the private `settings.yml` before a run and check the page in a screenshot.

## Targets

| Target | Criterion |
| --- | --- |
| Paused CPU | window open and paused: under 1% of one core |
| Playing CPU | playing, Home page: under 3% of one core |
| Memory | after a minute of playback: under 300 MB resident |
| First frame | typically about 40 ms (`--probe-first-frame`) |
| Settings and layout | settings survive a restart; the small layout enters below 680 x 440 and leaves at 704 x 464 (tests, below) |
| Mergeability | `git merge --no-commit upstream/main` conflicts in no file outside `Cargo.toml`, `Cargo.lock`, `src/lib.rs` and `src/runtime/` |

## How to measure

All commands use a build folder outside the repository (`CARGO_TARGET_DIR`) and run the binary only inside a headless compositor with private `XDG_*_HOME` folders and the demo pages from `--write-demo-pages` ([building-and-testing.md](building-and-testing.md) rule 3).

- **Tests behind the settings and layout criterion:** `cargo test --no-default-features --features spotagui,self-update egui_ui::settings` and the same with `egui_ui::layout`, `egui_ui::remember`, `egui_ui::prefs`. A settings round trip through the file is pinned by `a_changed_value_survives_a_reload` and `the_window_size_and_every_kind_of_last_page_survive_a_round_trip` (`settings.rs`); the thresholds by `below_the_width_threshold_the_normal_layout_becomes_small`, `below_the_height_threshold_alone_the_normal_layout_becomes_small`, `at_the_entering_sizes_exactly_the_normal_layout_stays` and `the_small_layout_ends_at_704_wide_and_464_high_exactly` (`layout.rs`). The whole suite is the same command without a filter.
- **CPU:** `pidstat -u -p <pid> 1 30` after 10 s of settling. `pidstat` (package `sysstat`) was not installed where this was last measured, so the numbers came from the same quantity read directly: the process's `utime + stime` from `/proc/<pid>/stat` once a second for 30 s, in percent of one core. That sums every thread, including Mesa's software-rasteriser threads.
- **Memory:** `SPOTAGUI_TRACE_MEM` (above) gives anonymous and file memory separately; `ps -o rss= -p <pid>` (the last measurement read `VmRSS` of `/proc/<pid>/status`, the same number) at start, after 60 s and after 120 s.
- **First frame:** `spotagui --probe-first-frame` ten times, in the headless compositor.
- **Binary size:** `ls -l <build folder>/optimized/spotagui` after `cargo build --profile optimized --no-default-features --features spotagui --bin spotagui`.
- **Mergeability:** `git fetch upstream`, then `git merge --no-commit --no-ff upstream/main` on a throwaway branch, `git diff --name-only --diff-filter=U`, then `git merge --abort`. Also `git diff --name-only upstream/main HEAD` outside `src/egui_ui/`, `superdoc/`, `design/` and `packaging/` lists the files a future upstream change could collide with.

## Last measured values

Measured in the offline demo, not with the real engine (an agent may not start it): the demo has no librespot, no login and no real position updates, so engine CPU and memory are in none of these numbers.

**The renderer was software.** The headless compositor has no GPU; the window's OpenGL context came from Mesa's Gallium with LLVM (`libgallium` and `libLLVM` mapped, twenty `llvmpipe-N` threads in the process: the llvmpipe software rasteriser). Every repainted frame is therefore drawn on the CPU and the numbers below overstate a desktop with a GPU. The headless compositor also drew with its pixman renderer, and the host has 20 logical CPUs, so a value over 100% means several threads at once.

Window 1200 x 750 except the last two rows. Method: the offline demo with a fresh private `XDG_*_HOME` whose `settings.yml` names the page to show (so the page is known, see "The measuring trap" below), one Space press for the playing rows, 10 s of settling, then `utime + stime` of the process once a second for 30 s, `SPOTAGUI_TRACE_REPAINT=1` for the frame counts. A small `kitty` window animating in a corner is the second client that makes the headless compositor deliver frame callbacks; its own CPU is not counted (the sample is the spotagui process only). Window size by `swaymsg resize` after start.

| State | Frames/s | Average CPU | Max sample | RSS start (kB) | Repaint cause |
| --- | --- | --- | --- | --- | --- |
| Paused on Home | 0 | 0.00% | 0% | 154576 | none |
| Playing on Home | 2 | 6.20% | 7% | 152580 | `mod.rs` `PLAYHEAD_REPAINT` |
| Playing on Home, now column on History | 2 | 6.17% | 7% | 152936 | same |
| Playing on Library | 2 | 6.17% | 8% | 153464 | same |
| Playing on a playlist page, playing row visible | 10 | 24.93% | 26% | 162004 | track table bars (`table.rs`) |
| Playing on Lyrics | 35 | 119.33% | 186% | 162964 | lyrics page, 33 ms cadence (`lyrics/mod.rs`) |
| Playing on Visualizer, Bars | 62 | 185.40% | 189% | 157496 | visualizer scene, every frame |
| Playing on Visualizer, Glow | 62 | 572.63% | 580% | 156548 | same |
| Small layout 360 x 640, paused | 0 | 0.00% | 0% | 142156 | none |
| Small layout 360 x 640, playing (Player screen) | 2 | 1.40% | 2% | 143080 | `PLAYHEAD_REPAINT` |

Before the fix the playlist page ran 20 frames a second at 49.75% (max 51%), measured the same way on the previous build; every other row above is unchanged by it.

- **Paused: under 1%, met** (0.00%; no frame is drawn at all while nothing changes).
- **Playing on Home: under 3%, not met in software rendering (6.2%), and met by the application's own work.** The window draws 2 frames a second, the cadence the two clocks need. The process's threads split as: the window's own thread 0.4%, the llvmpipe rasteriser threads 5.7%. One software-rendered frame of the whole window costs about 30 ms of CPU; on a GPU the same frame is a fraction of a millisecond. So 6.2% is a software-renderer figure, not the application's (0.4%); a real-desktop number is still outstanding.
- **Playing on a playlist page: 25%, no criterion**, all of it the playing row's bars at 10 frames a second (about 25 ms of software rasterising a frame); the window's own thread is 1.9%.
- **Lyrics, Visualizer Bars and Glow animate by design** and have no target: Lyrics redraws at 33 ms while playing, the visualizer scene on every frame (60 fps), and Glow costs 570% only because llvmpipe rasterises its full-window blur on 20 threads. Their numbers are unchanged by the fix.
- **Memory: under 300 MB after a minute, met** in the demo: 139 MB on Home, 146 MB on Lyrics and Bars, 167 MB on Glow after 60 s, and no growth between 60 s and 120 s except on Home (+0.5 MB).
- **Visualizer and Glow have no criterion.** Glow cost 560% in software rendering.
- **First frame:** ten runs, in ms: 150, 40, 30, 40, 30, 40, 40, 30, 40, 40. Typical 40 ms (the first run was cold).
- **Binary size:** 26742856 bytes (25.5 MiB) with the `optimized` profile (upstream's old release settings: `opt-level = "s"`, `lto = true`, `codegen-units = 1`, `strip = true`). The CPU numbers are dominated by software rasterisation, so they say nothing against `opt-level = "s"`; no change to the `optimized` profile is recommended.
- **Tests:** the four filters (`settings` 12, `layout` 7, `remember` 14, `prefs` 34) and the full suite (2609 passed, 8 ignored) pass with `--no-default-features --features spotagui,self-update`.
- **Mergeability:** `git merge --no-commit --no-ff upstream/main` reported "Already up to date": upstream's main was already contained in the fork's history, so there was nothing to merge and no conflict. That check is vacuous until upstream moves; the files that differ from upstream and so could conflict then are `Cargo.toml` (+13 lines), `Cargo.lock`, `src/lib.rs` (+4), `src/runtime/mod.rs` (+4), `src/runtime/logging.rs` (+1), the new `src/runtime/egui.rs`, `src/bin/spotagui.rs`, the new `assets/fonts/`, and **`CLAUDE.md`** (the fork appends the docs block under upstream's one-line `@AGENTS.md`). `CLAUDE.md` is outside the allowed list: if upstream edits it, it conflicts. `git diff upstream/main --stat -- src/tui src/gui gui desktop` is empty.

## Idle memory of the window (two causes, two fixes)

A real instance after about two hours of playback held ~130 MB of anonymous memory, of which only ~19 MB was touched (the rest in swap). Two causes, in this order of size:

1. **Fallback fonts on the heap** (`glyphs.rs`, `SystemFallback::font_for`). egui asks the provider once per (font family, missing character), and the old code `fs::read` the whole file each time: a CJK collection (~19 MB) was read **three times** in the demo, plus a colour emoji font (~10 MB): ~70 MB on the heap for the process lifetime. epaint 0.37 (`text/font_data.rs`) keeps the bytes as `Blob = Arc<dyn AsRef<[u8]> + Send + Sync>`, `from_owned` and `from_static` only wrap them in an `Arc`, and `face_store.rs`/`font_face.rs` borrow from that `Arc` (skrifa views, no copy): it does not clone the bytes, and `FontData::from_blob`'s own doc names "a memory-mapped system font file" as the use case. So `font_data` maps the file (`memmap2::Mmap`, `FontData::from_blob`; `memmap2` was already in `Cargo.lock`, so no new download) and reads it onto the heap only when mapping fails. *Why that is safe enough:* the pages are clean file pages the kernel drops for free; the map is private (copy-on-write) but that does not matter for the one real risk, `SIGBUS` when the file is truncated in place while mapped. Package managers replace a font by writing a new file and renaming it over the old one, which leaves the mapped inode intact, so the risk is a font file being edited in place while the window runs.
2. **glibc arenas.** The start-up peaks (cover decodes on four workers, the library JSON, mosaics) are freed inside the app but stay in per-thread arenas (~50 threads). `mem::tune` (first line of `run_spotagui`, before any thread) calls `mallopt(M_ARENA_MAX, 2)`, and the `spotagui-mem` thread calls `malloc_trim(0)` 10 s after start and then at most once a minute, only when the process used under 5% of one core in the last 10 s (so never during a decode burst or backfill). Linux with glibc only (`cfg(all(target_os = "linux", target_env = "gnu"))`, `libc` was already a dependency); other targets do nothing. The trim runs on its own thread, so it can stall neither a frame nor the engine's tick; it took 0.1 to 0.7 ms. *Why 2 and not 4:* with 4 arenas the same session ended at 62 MB against 53 to 57 MB with 2; the first frame (`--probe-first-frame`, 8 runs each, two rounds) was the same with and without the limit (40 ms typical, 80 ms the first cold run), and the repaint trace was identical (14 frames in the same 10 s).

Measured in the offline demo (CJK, symbols and emoji in the playlist names, so the three fallback fonts load), headless compositor, software renderer: start, open Library, open two playlists, open Lyrics, wait. Same binary, the switches above. `RssAnon` after the scripted session (~20 s in), in MB; `Pss_Anon` was equal to `RssAnon` in every row (nothing shared); `RssFile` stayed at ~97 to 100 MB (mostly Mesa/LLVM here) and rose by ~3 MB with the fonts mapped; `VmSwap` was 0.

| Variant | RssAnon after the session | Notes |
| --- | --- | --- |
| main (fonts on heap, no arena limit) | 132.1, 130.0 (two runs) | the user's ~130 MB reproduced |
| fonts mapped only | 66.6 | -65 MB |
| arena limit and trims only | 121.7 | -10 MB; free heap 17.5 -> 9.6 MB after the first trim |
| both (default) | 53.4, 55.5 (two runs) | -76 MB |
| both, arenas 4 | 61.9 | |

In one "both" run the kernel swapped the process out after the session (RssAnon 22 MB, `VmSwap` 32 MB at +30 s): that is host memory pressure in the claude.slice, not the trim (`heap_used_kb` was unchanged), so the table takes the value before it.

## What could not be measured

- **The real engine**: playing CPU and memory with librespot or Soloist running, real position updates and the real visualizer capture. Needs a session where the real player may be started.
- **A GPU renderer**: all CPU numbers are software-rendered. A real desktop result needs the same procedure on a normal session (and the window left alone, see below).
- **A waking input.** A fresh offline window is paused (play icon, standing playhead, no frame drawn; `publish::restore` shows the saved session paused); the first Space starts playback in the echo. Every "playing" row was taken after one Space, each checked in a screenshot, every "paused" row with none.
- **A real desktop, real engine, real GPU:** the frame rates above are exact for any renderer (they count the application's draws), the CPU figures are software-rasteriser figures. Nothing was measured with the real engine or a GPU: an agent may not start the real engine.

## Related

[building-and-testing.md](building-and-testing.md), [overview.md](overview.md), [../features/shell/offline-demo.md](../features/shell/offline-demo.md), [../features/shell/small-layout.md](../features/shell/small-layout.md), [../features/shell/packaging.md](../features/shell/packaging.md)
