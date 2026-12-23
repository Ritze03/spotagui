### The `core/app/` module folder

`App` was one 10,920-line file; it is now 37 files. The struct stays **flat** - all
171 fields declared once in `src/core/app/mod.rs` (27 of them feature-gated), plus
the 81 presentation fields grouped in `App.view` - and its ~270 methods are split
across 36 sibling modules by concern, each with its own `impl App` block. The
boundaries are organizational, not architectural.

Rules when working in here:

- **Child modules open with `use super::*;`** and declare no other top-level
  imports; all external imports live in `mod.rs`. When a type is only importable
  under a feature that does not gate the function, use a **function-local** `use`
  instead of adding a top-level import.
- **`track_table`, `library` and `liked_song_ids_set` are `Tracked`** (`models.rs`): a mutable
  borrow stamps them, and `note_display_changes` skips a list whose stamp stood still. Write them
  as plain fields; do not borrow them mutably on every tick, which only makes the check slow.
- **A private helper called from a sibling module needs `pub(super)`**; one reached
  from `tui/` or `infra/` needs `pub(crate)`. Private *fields* need nothing - they
  are declared in `mod.rs` and visible to all descendants.
- New `impl App` methods go to the concern module that owns that state, not `mod.rs`.

Tests are colocated (`#[cfg(test)] mod tests`) in most - not all - modules. Shared
fixtures are `pub(super) fn`s in `test_support.rs`, imported as
`use crate::core::app::test_support::*;`.

### Playback ownership

- A decoded start (Local/Subsonic/Qobuz/Radio/YouTube) **parks** librespot when
  spotatui owned the sink (the active Connect device, a Spotify queue slot, a
  failed backend) and only **pauses** it otherwise (an idle device under a
  phone, a decoded queue slot over a Spotify context). A paused librespot keeps
  the native flag true, so driving it directly resumes the wrong player.
- A park (`App::release_native_for_decoded`, then `App::park_native_backend`)
  shuts librespot down, removes it from `App` and sets the private
  `native_parked` marker; the Spotify context and the recovery snapshot stay.
  A shut-down player never resumes. An explicit Spotify start (unless another
  device plays the cached playback), a queued Spotify item, Enter on the
  parked device row, or a bare resume while the parked device held the
  playback (`App::native_parked_here`) sends a reacquire request
  (`App::reacquire_parked_backend`), and the recovery loop rebuilds the
  backend and replays. Without the marker, a start after a park reaches the
  Web API and the saved-device retry, which can start the phone. The rebuild
  install refuses a new player while parked under a decoded owner
  (`App::accept_rebuilt_native_backend`). Any other transport on the parked
  device answers "Press play to resume Spotify", or "Reconnecting native
  streaming…" once its rebuild is pending.
- A decoded start claims the sink (`App::claim_decoded_sink`) before it pauses
  librespot, and `active_decoded_source()` reads the claim: the owner is
  `Decoded` from the first line of the start, through a failed start or a lost
  output device, until the source's queue runs out (the driver's teardown, the
  queue's exhausted-context resume) or an explicit Spotify start (a URI or a
  context) reaches `Network::start_playback`, which releases it. A bare resume
  never releases it, so a media key or Space during a download cannot resume
  librespot.
- Every hand-over of the sink away from librespot goes through
  `App::pause_native_playback` (the park calls it too), never a bare
  `player.pause()`: it clears the native play intent with the pause, so a
  backend rebuild under the new owner comes back idle instead of restoring
  Spotify over it. A path that loads librespot again afterwards re-arms the
  intent (`play_queued_spotify`, `resume_native_shuffle_session`), or the stall
  watchdog disarms on the false intent and a stalled load never rebuilds.
- The decoded *queue* path claims the sink as well (`release_librespot`).
  `resume_or_finish` releases that claim only where no decoded context resumes
  (nothing suspended, a Spotify context, a lost device). A resumed decoded
  context keeps it: only `start_*_queue` sets the claim, `play_index` does not.
- A native entry point asks one of two predicates before it drives librespot.
  `App::native_should_drive()` is false under an Apple Music or decoded owner
  and true under a Spotify queue slot, whose track librespot plays.
  `App::native_context_should_drive()` is also false under any queue slot; it
  guards the paths that restore or continue the *cached* context (the restore,
  the end-of-track continuation, the shuffle-session handlers). The recovery
  rebuild itself is never refused: every sender removes the player before it
  sends, so a refusal there loses the backend for the process.
- While the native queue slot owns the sink, `current_playback_context` names the
  *suspended* context's track. Inside `core/app/`, resolve the playing *track*
  through `App::playing_item()` (`core/app/playback_routing.rs`): it answers
  with the slot's `TrackInfo` (`uri`, `album_id`, `artist_refs`; a slot has
  no play context) and refuses a decoded owner. Outside `core/app/` read the
  `PlaybackSnapshot` (`infra/media_metadata.rs`), never the field:
  `direct_playback_context_reads` counts every other reader and may only fall.
- Radio is in `active_decoded_source` but deliberately out of
  `active_queueable_decoded_source` (repeat/shuffle) and
  `active_source_position_ms` (seek).

### Volume (`volume.rs`)

- Set, increase and decrease share one commit step, `App::commit_volume`: an exhaustive `match` over
  `PlaybackOwner` (no `_` arm). A decoded owner sets the gain directly on the active session's
  `LocalPlayer` (`active_decoded_player`), writes `runtime_state.volume_percent`, saves it and tells MPRIS at
  once; it never dispatches `IoEvent::ChangeVolume` (the serial pump would queue it behind starts and
  downloads). librespot is set directly, Soloist (`hold_soloist_volume`) and an external device take the
  coalesced Web API path (`queue_api_volume`). Apple Music keeps its own path in the callers.
- **A new decoded source** needs one arm in `App::decoded_player_of` (an exhaustive `match` over `Source`,
  no `_` arm): the build fails with "non-exhaustive patterns" until it answers with its `*_playback` player.
  That one lookup serves volume, transport and seek (`active_decoded_player`). With no session yet the volume
  is only recorded, and the source's start applies `runtime_state.volume_percent` to its new sink.
- `LocalPlayer::set_volume` must stay non-blocking: it runs under the `App` lock. Never call a `bounded` method there.

### The mixed playlist session (`mixed_playlist.rs`)

- A Spotify playlist with local entries plays in order by *watching and inserting*: Soloist (the only
  engine a session runs with) keeps the real context, `App` knows the order and starts the files itself. The session
  is private state (`App.mixed`); nothing outside `core/app/` reads it except `mixed_context()`,
  `mixed_play()`, `mixed_transport()` and the runtime's `mixed_take_read` / `mixed_order_read`.
- It ends when anything starts that is not its own: `mute_queue_check_for` calls
  `mixed_note_dispatch` for every event, and a start of the session's own sets `own_dispatch`
  (`mixed_dispatch_own`, `mixed_enter_own`) so it neither ends it nor cancels a pending context
  switch. A new start path that dispatches a start from inside `core/app/` on the session's behalf
  must do the same.
- The decoded session of a file in a mixed session is latched (`advancing = true`) by the session
  before the driver's `decoded_auto_advance!` sees it: `App::mixed_tick` runs first. Anything that
  teardowns or advances a local session must leave a latched one alone.
- A mixed playlist has **one shuffle state**: `Session.shuffle`, shown by `App::mixed_shuffle_shown()`
  (the snapshot, the MPRIS decoded branch and `App::shuffle` read it first). A shuffle change while a
  file plays goes through `mixed_set_shuffle` and never toggles `decoded_shuffle` (the Local files
  page's own); one sent to the player while a Spotify song plays is noted by `mixed_note_dispatch`.
  The session itself reads the player through `raw_playback_snapshot`, never through the snapshot
  with the state laid over it. A new producer of a shuffle change goes through `App::shuffle` or an
  `IoEvent::Shuffle`; one that writes the player's shuffle by another way calls `mixed_note_shuffle`.
- Every random pair a shuffle boundary needs comes from `Dice::take` (the queue drawn ahead by `mixed_tick`), never from `Dice::next` directly: the Queue tab's preview (`mixed_upcoming`) reads the same queue, and a boundary that drew its own numbers would make the preview lie. A new boundary-like decision that rolls goes through `take` too, and a change to what the preview depends on is covered by `mixed_note_preview`'s key (it bumps `DisplayDomain::Queue`).
- **Back and Next in a shuffle walk `Session.line`** (`mixed_plan::Line`: what played, with a cursor), never the dice, while songs lie ahead of the cursor: user: "when it switches to a local song, I go back and then forth again, then [the] local song is just cut out of the queue for some reason". A song reaches the line only through `Line::arrive` (a no-op where the cursor already is, so our own step reaching its goal adds nothing; anything else cuts what lay ahead) - call `Session::line_arrived` for a song the player reports (it treats a song of the line during a `Walk` as a stage of it), `line.arrive` for one we start. A Spotify song of the line is reached by `mixed_reach_spotify` (hold: seek and resume; neighbour: the player's own skip; else the playlist starts at it) and is verified by the `Walk`; the player's landing is accepted, never fought. Shuffle changes go through `Session::set_shuffle` (it cuts the forward part), and an edit through `Line::remap`. A new step that moves the cursor must keep the preview honest: `mixed_upcoming` lists the forward part first, and `PreviewKey` carries the cursor.
- **A sorted or filtered view (`shown`) never rolls**: `Session::rolls()` is the shuffle of a whole
  playlist; a view keeps its rows in `table` and lays its own draw into `order` (`draw`). A new
  shuffle decision asks `rolls()`, not `shuffle` (which is what the button shows).
- No session is adopted while a sorted list runs (`sorted_runs`) or while the player still reports
  the playlist a start of ours just left (`starting`).
- With no session every hook is a no-op: `mixed_transport` returns false, `mixed_tick` returns
  before it observes anything when no library exists or the engine is not Soloist.
- **Soloist only** (`mixed_active`: library and `mixed_engine_selected`, which stays true while a
  file holds the sink, unlike `soloist_is_target`). Without it no session is created or adopted,
  nothing is read, a window start is the plain one, and a session that outlives the engine ends at
  the tick. Tests of the session set `soloist_for_test` (`mixed_app`, `mixed_soloist_for_test`).
- **Every `mixed_end` releases a file that holds the sink** (`mixed_finish`; `release_sink` false
  only after a user's stop). A caller that ends the session must decide what plays next: a new
  start, a plain start, `AdvanceNativeQueue` (another source queued), or nothing on purpose.
  `keep_queue` is for a new session that follows at once; other ends drop queued files under
  Soloist (they cannot play without a session).
- Reads: `reading` times out (20 s); an order read that began before an edit of its playlist is
  dropped (`edited` against `reading_edits`); a 403/404 read (`mixed_order_refused`) is kept until
  an edit or a library change. A local start that fails bumps `mixed_note_local_start_failed`; the
  file's `Phase::Local.failures` compares it. The Local files page's `decoded_repeat` is saved in
  `saved_decoded_repeat` while a session's file plays and restored by `mixed_drop_local` /
  `mixed_finish`.

### Errors

- Nothing else clears `api_error`. `update_on_tick` retires it once the
  lifetime passes, handing the text to the status bar only when the error frame
  is the current screen, so a frontend with no dismissal gesture does not latch
  the first failure forever. The CLI never ticks, so its latch is intact.
- Demote a site to `set_error_status_message` only when all three hold: it
  fires from the tick or a self-refreshing retry loop (so every retry restamps
  the lifetime and the backstop can never win), it is provably unreachable as a
  CLI exit signal, and the failed operation is bookkeeping rather than the thing
  the user asked for. Two sites qualify today: `flush_state_save`, which
  latches its report to once per failure run, and the GUI's `visualizer.yml`
  check (`apply_visualizer_look`), whose `LookFile` reports a read only when
  its text or error changed. Repeating either report at the retry
  rate would hold `status_message_is_error` and silently drop every ordinary
  status message for the rest of the session.
