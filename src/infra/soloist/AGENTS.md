### The Soloist engine (feature `soloist`)

Spotify Soloist plays the audio behind spotatui's own Connect device when
`behavior.playback_engine: soloist`. Soloist IS the device: it registers itself
under `streaming_device_name`, and spotatui starts no librespot Spirc device.

- In soloist mode `App.streaming_player` and `streaming_recovery_tx` stay `None`
  and `native_parked` is never set, so every librespot path stays off. The owner
  stays `PlaybackOwner::Spotify`; the engine adds narrow
  `App::soloist_is_target()` arms instead of a new owner.
- The librespot recovery supervisor runs under both engines. Under Soloist its
  sender waits in `App.librespot_standby`. A Playback Engine change in Settings
  dispatches `IoEvent::ApplyPlaybackEngine`: Soloist stops, then
  `App::apply_playback_engine` shuts librespot down before Soloist starts, or
  moves the sender back and asks for an idle librespot player. A rebuild that
  ends under Soloist is refused (`accept_rebuilt_native_backend`).
- When librespot fails three tracks in a row (the audio-key block), the player
  event handler calls `App::offer_soloist_setup`: once per run, a modal offers
  Soloist and opens Settings at the Playback Engine row.
- Call sites outside this folder and `core/app/soloist.rs` use only the
  ungated bool predicates
  `soloist_is_target()` and `soloist_engine_installed()`.
- Every write from the supervisor or the WebSocket reader goes through an `App`
  method that checks `Arc::ptr_eq` against the installed link first. A restart
  installs a new link, so a reader of a replaced child cannot write.
- Transports go over the loopback WebSocket. Context and URI-list starts go over
  connect-state with `device_id=<soloist id>`, because WS `play` takes no offset;
  they pay one round trip on the serial pump. WS transports skip the 429 hold
  only while Soloist is the target (`soloist_ws_transport`).
- **A pressed transport goes to the socket at the press** (`core/app/soloist_press.rs`): `App::dispatch`
  does its bookkeeping (`mute_queue_check_for`) and then `soloist_takes` sends pause, a bare play,
  next, previous and seek itself and drops the event. Only while `soloist_is_target()`; another
  device keeps the pump. The press waits in the pump when something it must not overtake is there:
  behind a start, a transport or a device change everything (`PumpWait::Transport`), behind an edit
  of Spotify's queue or a mode only a Next (`PumpWait::Queue`, the hand-over comes first). The pump
  reports each finished event (`pump_finished`); a raw send on the pump's channel calls `pump_took`.
  The pump's handlers run the same `soloist_transport`, which does no bookkeeping, so each press
  counts once. *Why:* the pump is serial, so a pause waited behind a page load or a slow start.
- The pressed play state is shown at once and held up to 2 s (`SoloistLink::press`): a report that says
  otherwise is kept back until Soloist follows or the time is up. A pause pressed while a start is on
  its way is sent again when that song starts (`soloist_pause_catches`), only after a start of ours.
- **When Soloist goes away** (`core/app/soloist_restart.rs`): `uninstall_soloist_link` notes the song,
  its context and place, shows paused and stops the clock (the poll keeps it so while no Soloist
  runs). At every login `soloist_is_back` sends the start that waited, else what played goes on at
  its place (`position_ms` in the play body; UNVERIFIED live, so a start that begins elsewhere gets
  one seek). It goes on by itself only within 2 minutes, not when the user paused it before or since,
  and not when another device or player has the sound. These starts are the app's own: they end no
  mixed or sorted list and cancel no context switch (`soloist_replay_start` too, the bookkeeping was
  done at the press). *Why:* a crash meant silence behind a bar that still said "playing".
- **A play press or a picked song starts Soloist again** when it gave up or never started
  (`IoEvent::StartSoloist`, service lane); the press waits as a parked start. A start made for a
  waiting press never asks again (`replaying`), or a start that cannot succeed would loop. The
  crashes are counted over new starts (`Shared::exits`): after three in ten minutes a press gives one
  try. Only a changed setup (`stop_for_restart`) clears the count. An unreachable WebSocket counts as a
  crash and is tried again.
- **No network at the start**: `startup::spotify_answers` asks for the session every 30 s, with a
  message, until it is there or Soloist is no longer the engine. A Soloist that gave up while Spotify
  could not be reached gets one more try when the session returns.
- Every run takes the volume, the path, the name and the sound settings from the app as they are then
  (`Config::refresh`). *Why:* a restart brought back the volume from launch, possibly much louder.
- A changed "Normalize volume" restarts an idle Soloist (`supervisor::restart_when_idle`, checked
  again in `run_once`); while music plays the user is told it applies after a restart.
- The Preferences maximum volume under Soloist is applied by scaling the engine volume
  (slider x cap, `egui_ui/volume.rs`), always: `volume::STREAM_METHOD` is `false`, and the
  runtime never runs the stream controller. `supervisor::spawn` starts Soloist at no more than
  the cap (`stream_gain::start_volume`). A phone or speaker that has the sound is not capped
  (`App::another_device_sounds`).
- A volume change under Soloist is held at once. `App::hold_soloist_volume` (from
  `queue_api_volume`, so MPRIS `SetVolume`, the window and the keys all pass it) sends
  `SoloistLink::set_volume` straight to the socket (no pump, no tick), writes the value into
  `runtime_state` (not the stored context: the gates ratchet counts those reads), tells MPRIS, and `desired_volume()` answers it (`volume_hold`)
  for 1 s (`VOLUME_ECHO`), ahead of Soloist's last report. `VolumeEcho` (`link.rs`) decides echoes:
  the last request's own value settles it; a different value inside the window (an older request
  of ours, or another client) is kept out of the snapshot and, at `settle_volume` (each
  `flush_pending_volume` tick), taken in only if it is not a value we sent. With no answer at all
  the asked value stands (*why:* a missing answer is no answer; the level from before the request
  came back). While a local player has the sound (`active_decoded_source`) Soloist's reports never
  write the app's volume; a different one is answered with the app's, once. Why: the volume went
  through the serial IoEvent pump and the tick-driven latch (`flush_pending_volume`), MPRIS was never told, and
  `pending_volume` only cleared on a Web API poll, so every surface lagged behind Soloist.
- `stream_gain.rs` (switched off, kept compiled) applies the cap to Soloist's own sink-input
  instead, because Soloist has no gain. It finds the stream in tiers, the first that finds
  anything wins: the node's own `application.process.id` (`supervisor::child_pid` and its
  descendants, `pactl` first, else `pw-dump` + `wpctl`); the owning PipeWire client's
  `application.process.id` / `pipewire.sec.pid` (Soloist's node carries no pid itself); a single
  stream naming Soloist. A result made for an old Soloist pid is dropped (`RESULT_PID`). The
  tools take cubic-scaled volumes: `volume_for` is the cube root of the wanted amplitude.
  `Status::Stream` only means a set exited successfully for the pid, not that the node playing
  now is that one; Soloist re-creates its stream at 100 %, which made the cap vanish while the
  engine volume was the unscaled slider. Do not turn it on without proving the stream per node.
- State comes from WebSocket events, never from `command_result`, which only
  means "dispatched".
- The key reaches Soloist through `soloist setup-api-key` (stdin; it stores the key in
  the data dir) before each start, so it is not on argv (`supervisor::store_key`). Only if
  that fails does `-k` carry it, and then other local programs can read it from the
  process list. Never log the argv, the key, or the account name:
  `logline::redact` runs on every stdout line before it reaches the log.
- The playback keys in `settings/Users/*/prefs` (quality,
  `audio.normalize_v2` from `behavior.normalize_volume`) are undocumented internal
  state; the official quality path is the per-device menu in the Spotify mobile app.
  The playbar badge shows what the log measured, never the setting.
- Never host, bundle or redistribute the Soloist binary. The Soloist Path
  row's button downloads the official build from Spotify's CDN
  (`download.rs`), and only when the user presses it.
- **The queue is a mirror, never the truth.** Under the window, Spotify tracks of the own queue
  (`App::native_queue`) only the head is handed to Soloist's queue (one `set_queue` entry, like librespot's), and spotagui checks
  at every track boundary that what started is what its own queue says, and starts the right track
  itself when not (`App::queue_track_started`, `core/queue_plan.rs`; details in
  `src/infra/queue/AGENTS.md`). An added song joins the own queue, never Soloist's directly, and an `error` event is shown as a
  status message. `soloist_queue_refused` now only refuses non-Spotify items.
  *Why:* "Soloist sometimes has a lot of issues with the queue. So it can sync to it, but the main
  queue would be spotagui managed" (user, 2026-12-05). Whether Soloist accepts `set_queue` and keeps
  it over a new context is UNVERIFIED live.

- The playing position is `link::Snapshot::position_at(now)`: the anchor moved on by the wall
  clock only while the status plays, frozen while it does not. A bare status event (`Event::Playback`)
  carries no anchor, so `apply_at` re-anchors on a pause and on a resume; an anchor stamped before
  a pause must never run on across it (the mixed playlist session cut songs a minute early that
  way). `App::soloist_position_ms` is this value. Buffering counts as playing for the buttons, never
  for the clock. After a sleep of the machine (`soloist_clock_tick`: the wall clock ran ahead of the
  running time) the anchor moves along and no boundary acts (`App::soloist_position_is_sound`)
  until Soloist names a place. *Why:* both made a song's end look near, and the next one was started
  too early.
- A Soloist event that changes what a window shows (state, track, playback status, context,
  options, device) counts the display changes and signals `App::soloist_shown()` from
  `apply_soloist_event`, so the window need not wait for its tick; position and volume reports do
  not. `infra/` never imports `runtime/`: the signal lives on the `App`.
