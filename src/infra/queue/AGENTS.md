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
- **Own adds join the own queue** also under Soloist (`App::queue_add_goes_to_the_device` is false
  while `queue_delegating`). Only a device that plays by itself (a phone) gets `AddItemToQueue`.
  *Why:* sent to Soloist's queue, an add came back with the next read as "a phone's song": it showed
  twice, a push in between wiped it, and Play next was last.
- **The state of the hand-over** is `App::hand` (`HandOver`): wanted, sent, confirmed (a read showed
  it), failed. `set_user_queue` reports the answer (`queue_push_answered`). A refused push goes out
  again after 1, 3 and 10 s; when none works, the head is started by us just before the song ends
  (`queue_boundary`). `HandOver::ours` remembers every uri spotagui put into Spotify's queue that
  may still be there: `handed_queue_uris` hides them in the Queue tab and the party's list, and the
  reconcile step replaces them. *Why:* a failed push counted as done, so a removed song still
  played; and hiding only the wanted head let the one before it show twice.
- **One source for "this song started"**: `queue_watch` (each driver tick) and `queue_note_report`
  (at Soloist's report) lead to `queue_track_started`; Soloist's report wins over the poll. The
  handed head starting pops exactly that entry and hands the next. The same song from its start
  again, after its end or a Next, counts as a start (one song queued twice). *Why:* the pop hung on
  the poll and the reads on Soloist's report; a read in between missed the head that had just
  started and handed it over again while it played.
- **A wrong song at a boundary** starts the head ourselves, with the context's continuation as one
  `PlayUris` (`start_queue_head`, a short cut). A song nobody listed that starts exactly where the
  head was due is the head under another uri (Spotify swaps versions): it is popped, not corrected.
- **A start carries its song** (`mute_queue_check_for` -> `Asked`), at most 12 s: until that song
  shows, other songs are no divergence, and no push goes out for 5 s (a start replaces what a push
  edits). A start of the song that plays asks for nothing. *Why:* a mute by time alone judged the
  first of two quick starts, or let a wrong song pass.
- **After a start of the head** the playlist it replaced (`HandOver::resume`, context and next song)
  goes on once the own queue is empty. A mixed or sorted session keeps its own place instead.
- **Watching Spotify's queue** (`reconcile_user_queue`, after each stored fetch; for 3 s after a
  push only a confirmation counts, then one more read is asked for): an entry in neither the handed
  head nor `ours` is foreign (a phone added it): it goes to the END of the own queue and the push
  that follows takes it out of Spotify's. A vanished head is handed again, at most twice in a row
  (`PUSH_RETRIES`), never when it is the song that plays.
- **No push over a phone's songs**: `set_queue` replaces the whole group, so `set_user_queue` first
  compares the cluster's group with `queue_known_entries` and sends nothing when it holds an unknown
  song; the read that follows takes it over, and the push goes out then (after three such answers in
  a row it replaces anyway).
- **Play now** on the handed head, or on a later row (it becomes the head first), is a skip: the
  player gets the head and then `NextTrack`, so the playlist or list is not replaced. A refused push
  falls back to a start of the head. Next right after an add takes the same path. The push goes
  out at the press, not at the next tick.
- **Quick presses add up.** A head already skipped to, awaited or started by name counts as passed
  at the next Next (`queue_next_passes_head`), and the one after it is started by name, because the
  player holds one song of the queue. Without a further queued song the replaced playlist is
  started again, since a song given by name leaves the player with no playlist.
  A head being started by name is not handed over as well: it would play twice.
  *Why:* "it should be fast in the GUI and handle the rest in the back".
- Not handed: another Connect device that plays by itself (its queue stays its own, and a left-over
  own queue waits; a sorted list or a party guest is driven by spotagui, so there it is handed), a
  parked backend, decoded owners, a non-Spotify head
  (old boundary interception).
- Window: own-queue rows first, then "Next from <context>"; the handed songs are hidden from the
  Spotify list (`egui_ui/publish.rs:hide_mirrored_entries`).

*Why:* "I can see that it tries to move the queue around, but it doesn't manage to actually
reorder it, so it's still broken. Thus, I think the best thing we can do is just have our own fake
queue, but still watch for the queue on like if a phone, for example, adds a song, we can still
pick that up, remove it from the Spotify queue, and add it to the queue in Spota GUI. But that
means that queue edits aren't possible, but that's fine" (user, 2026-12-06). Earlier: "Soloist
sometimes has a lot of issues with the queue. So it can sync to it, but the main queue would be
spotagui managed". Tests: `egui_ui/queue_tests.rs` (whole stories against a model of Soloist).
Unverified live: that Soloist honours a one-entry `set_queue` replace, that a skip right after it
plays the new entry, and whether Soloist keeps its queue on a new play.

### Under a mixed playlist session (`core/app/mixed_playlist.rs`)

The own queue goes first and the playlist's place does not move while queued songs play. A
queued Spotify song is handed to the player as above; at the end of a *file* of the session the
queued head starts as the corrective start does (`StartPlayback(None, [head, following Spotify
songs of the playlist])`, `mixed_play_queue_head`), because `play_queued_spotify` needs librespot
and used to skip the song under Soloist ("Native streaming isn't connected"). `queue_track`
accepts a `file:` item under Soloist while a session runs; the session starts it at the next
boundary and pops it; they are kept when a new session replaces the old and dropped (with a status message) when a session ends for good under Soloist. `start_queue_head` and the session's starts are the app's own
(`own_dispatch`), so they do not end the session.

Next from a queued song, or while a start by row is on its way, is the session's to step
(`mixed_spotify_transport`): the player's own skip knows no local row.

### What holds a push back

`flush_user_queue` also waits while a start of ours shows in Soloist's report but the poll still
names the song before it (`queue_waits_for_the_cluster`, a few seconds at most), and while a
transfer of ours is on its way (`sorted_is_moving`). *Why:* the push keeps what Spotify last knew to
follow, which is then still the old playlist or the old device.

### Context switch (`core/app/context_switch.rs`)

`App::request_context_switch(uri, name)` (the window: `request_switch`, with the target's own way to start, `SwitchStart`) holds one pending target (a later call replaces it). The hook sits at the end of `queue_track_started`: when a track change is seen that is no start spotagui asked for (not muted), a track played before, and the own queue was empty *before* the pop (so it is the old context's continuation, not a queued entry), the pending target starts as its Play button would (`start_pending_context_switch`; current shuffle applies) and the switch clears. Any other `StartPlayback` with a context or uris, and `ResumeSpotifyContext`, cancel it in `mute_queue_check_for`; the corrective start in `start_queue_head` sets it aside so it does not cancel itself. It does not touch the hand-over or the reconcile. The short cut of the continuation's first moment is accepted; a gapless swap would need `set_queue` to replace the continuation (`infra/spotify/player.rs:splice_queue`), not done.

The switch also starts from `queue_boundary`, at the end of the playing song with the own queue
empty (not under repeat one), and from Next in a sorted or mixed session
(`sorted_transport`, `mixed_spotify_transport`), after a song file (`mixed_continue_after_local`), at any Next with an empty own queue (`switch_on_next`, ahead of every list's own Next), where a decoded source would go on (`driver/plan.rs:switch_takes_over`) and when the queue slot drains (`resume_or_finish`, instead of the suspended context).
*Why:* the hook waits for a song change of the player's own, and there is none after the last song
of a list; a session that starts its next song itself hid it.

*Why:* "switch to the other playlist, while letting the current song and queue finish before" (user, 2026-12-05).
