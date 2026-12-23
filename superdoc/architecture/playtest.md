# Playtest

`tools/playtest.sh` plays through playlists of Spotify songs and local files, uses the queue, skips,
repeat, shuffle and the context switch, checks after every step what the window shows and what
sounds, and measures two delays. Exit code 0 only when every step passed within its limits.

```bash
tools/playtest.sh                      # simulated: no login, no network, no sound
tools/playtest.sh queue-edit order     # only these scenarios
tools/playtest.sh --live --mixed URI --spotify URI [--volume N]   # the user's real login
```

`CARGO_TARGET_DIR` sets the build folder, `PLAYTEST_JOBS` (12) how many runs go at once,
`SPOTAGUI_PLAYTEST_TRACE=1` prints what reaches the simulation. The logs stay in
`<build folder>/playtest/`. It is not part of `cargo test`: the tests behind it are `#[ignore]`d and
refuse to run outside the private home the script makes, because an engine tick writes under `HOME`.

## What is real and what is modelled

The code is `src/runtime/playtest/`, compiled for tests only. Real: the window's command dispatch
(`Window::dispatch`, the row and queue click functions), the engine loop, the tick, the IoEvent pump,
the routers, the Spotify handlers, the publisher, the local player. Modelled (`spotify.rs`):

- the Spotify Web API, as an HTTP server on loopback that the request funnel is pointed at
  (`infra/network/requests.rs:fake`), and Soloist on the far end of a `SoloistLink`, both over one
  player that runs on the wall clock;
- the audio device (`infra/audio/player_headless.rs`, switched on by `SPOTAGUI_PLAYTEST_HEADLESS`):
  the decoder runs and is drained in real time, so positions, song ends and seeks behave.

The model is not Spotify. It assumes that `set_queue` can be refused, that the player skips local
entries of a playlist, that Previous past 3 s restarts and that the cluster can lag or go back.
`egui_ui/queue_tests.rs` has its own, hand-stepped model; this one is time-based, because delays are
what is measured.

Each scenario runs once per answer profile, each run in its own process (the engine has global
state) with its own home and, where the system allows `unshare -rn`, no network but loopback:

| Profile | Web API answers | |
|---------|-----------------|---|
| `fast` | 50 ms | |
| `slow` | 500 ms | |
| `veryslow` | 3 s | |
| `refused` | 50 ms | queue edits answer 403 |
| `late` | 50 ms | the cluster is 1.5 s behind |
| `disorder` | 50 ms | an older cluster state arrives after a newer one |

The profile starts after the pages under test are loaded.

## Limits

In one place, `src/runtime/playtest/mod.rs:limits`. A step that is too slow is a failure; do not
raise a limit to make it pass.

| Delay | Limit | Why |
|-------|-------|-----|
| window | 50 ms | A click has to show at once whatever Spotify does: the window answers, the engine follows. |
| sound, local file | 300 ms | Open, decode, start; the engine hears of an end at its 250 ms tick. |
| sound, Soloist's socket | 150 ms | 20 ms there and 20 ms back in the model, plus the engine. |
| sound, one Web API request | answer + 250 ms | What cannot be avoided plus the engine. |
| sound, at a song's end | 400 ms (+ answer when a request is needed) | The end is seen at the tick. |

The window delay is from the click to the first snapshot that shows the result; at a natural end it
is measured from the moment the sound changed. The sound delay is from the click until the player
reports the result (after quick clicks: from the last one).

While watching (for a while after the result, so a late answer that undoes it is caught) a step also
fails when the window goes back to another song, when a queue row is shown twice or goes and comes
back, when something sounds that no list explains, or when two songs sound at once. `FAIL*` marks a
step after one that left a wrong state; it may only follow from it.

## Adding a scenario

Scenarios are data in `src/runtime/playtest/scenarios.rs`: a name, the profiles and steps. A step is
a name, what is clicked (`Do`), what the sound has to do for it (`Sound`, which picks the limit) and
what is expected (`.now`, `.queue`, `.playing`, `.at`, `.shuffle`, `.repeat`). What is not named has
to stay as it was. Songs are places (`Row(n)`, `Extra(n)`, `Local`, ...), so the same scenario runs
on the user's playlists. Shuffle and repeat are not checked at the player while a local file
sounds: the window's session holds them then.

## The live run

`--live` runs the same scenarios against the real engine and Soloist with the user's login. **Only
the user starts it.** It has not been run by the agents that wrote it; treat it as unproven.

- Needs `--mixed`, a playlist that holds somewhere in a row the songs `SLSLLSS` (S a Spotify song,
  L a local file found in the music folder), and `--spotify`, a playlist of at least 8 songs. The
  local files come from the folder spotagui is set to, and one more file than the playlist uses is
  needed for the queue.
- Refuses when spotagui runs (the single-instance lock) or when the own queue holds songs, and asks
  once before it starts.
- Sets the app's own volume, 0 unless `--volume` says otherwise (it covers Soloist and local files);
  volume, shuffle and repeat are put back, the queue it made is cleared and playback pauses. The
  previous playback is not resumed, and the songs count as played. No playlist, like or library entry
  is written. Ctrl+C stops after the restore.
- The window's settings and page cache go to a folder under the build folder, not to the user's.
