### Alternative sources (Local / Subsonic / Radio / YouTube / Qobuz)

- Repeat/shuffle for decoded sources live in the pure module
  `src/infra/queue/mod.rs` (`advance_decision`, `resume_index_after_queue`, …);
  state is player-global on `App` (`decoded_repeat`, `decoded_shuffle`).
  Repeat-one affects auto-advance only, never a manual skip. Note
  `resume_index_after_queue` returning `None` means "context exhausted, tear
  down" - the *opposite* of `advance_index`'s `None` ("clamp, no-op").

### The own queue of Spotify tracks (window only, `core/queue_plan.rs`, `core/app/queue_own.rs`)

`App::native_queue` is the master copy and lives only in spotagui; the window calls
`App::enable_queue_delegation` (the terminal frontend does not, and keeps the suspend/resume path
for every item). Spotify's Connect queue (librespot's or Soloist's) is handed **at most one entry**:
the own queue's head, when it is a Spotify track (`queue_plan::handed_count`), as the single
user-queue entry, so the playing context stays and the change is gapless. Nothing else is ever
pushed, and Spotify is never asked to reorder. Rules:

- **Hand-over = `IoEvent::SetUserQueue([head])`** (`infra/spotify/player.rs:set_user_queue`, one
  `set_queue` that replaces the whole queue group and keeps the context's continuation). The same
  call with `[]` takes the entry out. When the head changes (Play next, remove, clear, reorder in
  spotagui) the new group *is* the swap: old out, new in, one command. A one-entry replace is not
  a reorder, which is what failed live for longer groups. `flush_user_queue` runs once per tick
  after an edit and skips an edit that leaves the head alone. Why this and not `AddItemToQueue` +
  `RemoveQueueEntry`: that is two racy commands, and the remove addresses a row by index in a
  list that may have moved on; `set_queue` carries the intended end state.
- **Boundary**: the driver reports every track change to `queue_track_started`; the handed head
  starting pops exactly that entry and hands the next. When something else starts while a head was
  due and spotagui asked for no start (`dispatch` mutes the check for 12 s), the head plus the
  context's continuation start as one `PlayUris` (corrective start, a short cut). A corrective
  start also forgets the hand-over (the new context dropped it).
- **Watching Spotify's queue** (`reconcile_user_queue`, after each stored fetch; silent for 3 s
  after a hand-over): the first group entry equal to the handed head is ours; any other entry
  whose uri the own queue does not hold is foreign (a phone added it): it is appended to the END
  of the own queue and the hand-over that follows removes it from Spotify's queue. A vanished head
  (phone removed it, new context) is handed again; an echo of an older head that the own queue
  still holds is pushed away, never imported. Imports and re-hands share a bound of 2 in a row
  (`PUSH_RETRIES`, reset by a track change or a clean fetch) so an engine that refuses removal
  cannot loop. A phone's reorder/removal of our entry is ignored.
- A queue row click on the handed head does the corrective start.
- Not handed: another Connect device playing, a parked backend, decoded owners, a non-Spotify head
  (old boundary interception).
- Window: own-queue rows first, then "Next from <context>"; the handed head is hidden from the
  Spotify list (`egui_ui/publish.rs:hide_mirrored_entries`).

*Why:* "I can see that it tries to move the queue around, but it doesn't manage to actually
reorder it, so it's still broken. Thus, I think the best thing we can do is just have our own fake
queue, but still watch for the queue on like if a phone, for example, adds a song, we can still
pick that up, remove it from the Spotify queue, and add it to the queue in Spota GUI. But that
means that queue edits aren't possible, but that's fine" (user, 2026-12-06). Earlier: "Soloist
sometimes has a lot of issues with the queue. So it can sync to it, but the main queue would be
spotagui managed". Unverified live: that Soloist honours a one-entry `set_queue` replace.

### Under a mixed playlist session (`core/app/mixed_playlist.rs`)

The own queue goes first and the playlist's place does not move while queued songs play. A
queued Spotify song is handed to the player as above; at the end of a *file* of the session the
queued head starts as the corrective start does (`StartPlayback(None, [head, following Spotify
songs of the playlist])`, `mixed_play_queue_head`), because `play_queued_spotify` needs librespot
and used to skip the song under Soloist ("Native streaming isn't connected"). `queue_track`
accepts a `file:` item under Soloist while a session runs; the session starts it at the next
boundary and pops it; they are kept when a new session replaces the old and dropped (with a status message) when a session ends for good under Soloist. `start_queue_head` and the session's starts are the app's own
(`own_dispatch`), so they do not end the session.

### Context switch (`core/app/context_switch.rs`)

`App::request_context_switch(uri, name)` holds one pending context (a later call replaces it). The hook sits at the end of `queue_track_started`: when a track change is seen that is no start spotagui asked for (not muted), a track played before, and the own queue was empty *before* the pop (so it is the old context's continuation, not a queued entry), the pending context starts with `start_playback_context` (current shuffle applies) and the switch clears. Any other `StartPlayback` with a context or uris, and `ResumeSpotifyContext`, cancel it in `mute_queue_check_for`; the corrective start in `start_queue_head` sets it aside so it does not cancel itself. It does not touch the hand-over or the reconcile. The short cut of the continuation's first moment is accepted; a gapless swap would need `set_queue` to replace the continuation (`infra/spotify/player.rs:splice_queue`), not done.

*Why:* "switch to the other playlist, while letting the current song and queue finish before" (user, 2026-12-05).
