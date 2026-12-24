# Playtest

`tools/playtest.sh` plays through playlists of Spotify songs and local files, uses the queue, skips,
repeat, shuffle and the context switch, checks after every step what the window shows and what
sounds, and measures two delays. Exit code 0 only when every step passed within its limits.

```bash
tools/playtest.sh                      # simulated: no login, no network, no sound
tools/playtest.sh queue-edit order     # only these scenarios
tools/playtest.sh --live --spotify URI [--mixed URI] [--volume N]   # the user's real login
```

The exit code of a live run is 0 when every step that ran passed; skipped steps do not fail it.

`CARGO_TARGET_DIR` sets the build folder, `PLAYTEST_JOBS` (12) how many runs go at once,
`SPOTAGUI_PLAYTEST_TRACE=1` prints what reaches the simulation. The logs stay in
`<build folder>/playtest/`. The simulated run is not part of `cargo test`: the tests behind it are
`#[ignore]`d and refuse to run outside the private home the script makes, because an engine tick
writes under `HOME`. No test starts the live run.

## Running it from an agent session

**Simulated (the default choice, no permission needed).** It has no login, network, window or audio
device, so nothing can be heard or seen. Wrap it in the headless sway below anyway when `sway` is
installed: should a change ever open a window, it does not land on the user's desktop.

1. `export CARGO_TARGET_DIR=<build folder>` outside the repository and outside `/tmp`.
2. While working, run only what you touched: `tools/playtest.sh queue-edit next-previous`. Names are
   in `scenarios.rs`. Run all of it before handing the work back.
3. Use `PLAYTEST_JOBS=4` when anything else is building: at 12 jobs load alone pushes steps over the
   50 ms window limit. A failure that is only a delay counts once it shows again on a quiet machine.
4. Exit code 1 means failed steps, not a broken script. Compare the failing steps with a run of the
   base commit; the columns are scenario, profile, step, expected, what happened, window ms, sound
   ms, result. Never raise a limit or weaken a step to get a pass.

**Live: only after the user said yes to this run in this session.** It uses their real account and
player. An earlier yes, a yes for the simulated run, or one relayed by another agent does not count.
Without it do not start it, not even to see it refuse; give the user the command instead.

1. Ask for the yes and the playlist link or links, and say what stays behind (see *The live run*:
   songs count as played, playback ends paused). Do not look for playlists in the user's data.
2. The user closes spotagui and spotatui. Do not close them yourself.
3. **Muted:** leave `--volume` out, 0 is the default. Pass another volume only if the user asks.
4. **Headless sway, if available.** The run opens no window, so without `sway` it still works. Keep
   the real `XDG_*_HOME` folders here: private ones hide the login and the run stops.
5. It asks for `yes` on standard input, so pipe it in. It takes many minutes: run it in the
   background, and end it early with one SIGINT or SIGTERM to the `spotagui-playtest` process you
   started, never with `kill -9`, which skips the restore.
6. Read only the printed output and `report-<time>.txt`, never `private/` or the user's folders. Tell
   the user the result, and whether the last note says `restored` or `NOT fully restored`.

```bash
dir=<private folder>; mkdir -p "$dir"
echo "exec echo \$WAYLAND_DISPLAY > $dir/display" > "$dir/sway.conf"
WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 sway -c "$dir/sway.conf" & sway=$!
until [ -s "$dir/display" ]; do kill -0 $sway || break; sleep 0.2; done
export WAYLAND_DISPLAY=$(cat "$dir/display"); unset DISPLAY

tools/playtest.sh                                            # simulated
echo yes | tools/playtest.sh --live --spotify URI --mixed URI   # live, after the user's yes

kill $sway                                                   # only the one started here
```

## What is real and what is modelled

The code is `src/runtime/playtest/`: the simulated side is compiled for tests only, the live side
only into the `spotagui-playtest` binary (feature `playtest`, in no default, meta or release list).
Real: the window's command dispatch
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

Songs are told apart by uri, a local file by its `file://` uri (`mod.rs:Keys`); names are only for
the report. A uri no list holds (a relinked copy) takes the row with its title, if only one has it.
"A song ends" seeks to 1.5 s before the song's own length and measures from the end.

## Adding a scenario

Scenarios are data in `src/runtime/playtest/scenarios.rs`: a name, the profiles and steps. A step is
a name, what is clicked (`Do`), what the sound has to do for it (`Sound`, which picks the limit) and
what is expected (`.now`, `.queue`, `.playing`, `.at`, `.shuffle`, `.repeat`). What is not named has
to stay as it was. Songs are places (`Row(n)`, `Extra(n)`, `Local`, ...), so the same scenario runs
on the user's playlists. Shuffle and repeat are not checked at the player while a local file
sounds: the window's session holds them then.

## The live run

`--live` runs the same scenarios against the real engine and Soloist with the user's login, with no
window. **The user starts it, or an agent with their yes for that run** (see above). It has not been
run by the agents that wrote it; treat it as unproven. The code is `run.rs` (the run) and `live.rs` (its decisions, unit-tested).

Why a binary of its own: the run was once a test, but a test build keeps every file in a private
folder (`core/paths.rs`) and never reaches Spotify (`infra/spotify/session.rs`), so it found no
login. Both guards stay as they are.

- **Start.** It takes spotagui's single-instance lock first and holds it to the end, so it refuses
  when spotagui or spotatui runs. It stops without a cached Spotify login ("no login"), a set-up
  Soloist (engine, program, API key) or `config.yml` and `state.yml`; it never logs in or opens a
  browser. Then it says what it touches, prints a rough total time and asks for `yes`.
- **Playlists.** `--spotify` needs at least 8 Spotify songs of 75 s or longer. `--mixed` is any
  playlist with local files found in the music folder; no playlist is ever created or changed. Per
  scenario the run takes the stretch of rows that lets the most steps run (`live.rs:pick`): row n of
  the stretch must be of the kind `LAYOUT` has there. The first step that cannot, and all after it,
  are listed as `SKIP` with the reason. Without `--mixed` that skips whatever needs a local row,
  and the context switch, which needs a second playlist. `repeat` needs the stretch at the start of
  the playlist, since it plays the last and the first row.
- **Order.** Cheap and harmless scenarios first (`live.rs:ORDER`).
- **Private copies.** The engine reads and writes copies of `config.yml` and `state.yml` in
  `<build folder>/playtest/live/private/` (`core/paths.rs:use_sandbox`, only in this build). So the
  queue file (`last_session.yml`), the play history, the settings, the volume and the playlist sync
  links of the user are not touched, and the user's queue is not loaded into the run. The copy of
  `config.yml` switches Discord presence, the song counter, the cloud sync token, MCP, the recap and
  play-on-start off (`live.rs:sandbox_config`). Both copies are deleted at the end; the folder keeps
  the run's window pages and, after a crash, the panic log. Why copies and not save-and-restore:
  nothing has to be written back, so a killed run loses nothing.
- **Real folders it uses.** The login and Soloist's own folders (session, prefs, cache) are the
  user's, so the login can be refreshed as in any run, and the loudness cache may gain the files it
  measured.
- **Restore.** Volume (0 unless `--volume` says otherwise), shuffle, repeat are put back, the queue
  it made is cleared and playback pauses, also after Ctrl+C, a closed terminal, `kill`, a failed
  step or a panic. What stays: Spotify counts the songs as played, and the player is paused on a
  test song; what played before is not resumed. After `kill -9` nothing is restored (the player's
  shuffle, repeat, volume and queue are as the run left them) and the copies stay until the next run.
- **Report.** The table is printed at the end, also after Ctrl+C, and written to
  `<build folder>/playtest/live/report-<time>.txt`. It holds song titles and delays, no token,
  account name, playlist name or id.
