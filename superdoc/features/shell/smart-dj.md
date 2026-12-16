# Smart DJ

A button left of the device selector (the big bar, `bar/dj.rs`; in the small layout's volume row too) that plays the playing **playlist or album** in a smooth order: tempo, key and loudness change gently (`core::smart_order::smart_order`, engine row 86). It never edits a playlist. The session is per run; what is saved is the fetched features and the finished orders.

Code: pure rules `src/egui_ui/smartdj.rs`; the session on the engine thread `src/runtime/smart_dj.rs` (mounted from `runtime/egui.rs` with `#[path]`); cache `src/egui_ui/cache/features.rs`.

## States

One `Stage` (`smartdj.rs`), published as `DjView` and read by the button (`bar/dj.rs`), its tooltip and the Queue tab's context line. Only *active* gets the lit button.

| Stage | Meaning | Button | Queue line |
| --- | --- | --- | --- |
| Off | no session | plain icon | "Next from ..." |
| Reading, Analysing, Ordering | generating | icon pulses, a progress line runs under it (a travelling piece while there is no count) | "Smart DJ: analysing 34 of 120", "reading the playlist", "finding an order" |
| Ready | the order exists, it takes over after the playing track | plain icon, accent dot under it | "Smart DJ starts after this track" |
| Active | the player plays one of the handed-over tracks | lit | "Smart DJ: NAME" |
| Stopping | switched off, the playlist resumes after this track | plain icon, hollow dot | "Smart DJ stops after this track" |

Repaints are requested (30 ms) only while generating. Clicks (`DjCmd`, decided by `smartdj::click`): a plain click starts with a **new random order** or stops (while generating or ready it cancels; while stopping it keeps the DJ). The right-click menu has "New order" (also while ready or active: made again from the playing track, taking over at the next boundary) and, when `DjView.stored` holds the playing context, "Continue last order".

*Not built:* a preview of the DJ's upcoming tracks in the Queue list. Rows need titles and covers, which the window only has for the queue the Publisher builds (not mine to change) and for saved pages read from disk; neither is cheap, so the heading says what happens and the list stays as it is.

## Flow

1. **Click** sends `Call::SmartDj(DjCmd)`. Refused with a toast when the playing context is neither a playlist nor an album ("Smart DJ works on a playing playlist or album") or when the list has under two tracks. Liked Songs is left out: its track list needs a hydrated page of the saved-tracks route per 20 to 50 tracks and `read_uris` has no uris-only form for it. Shuffle is switched off (and remembered): shuffle would reshuffle every list the DJ sends.
2. **Reading** the uris (`read_uris` for a playlist; `read_album_uris` for an album), then `App::request_track_features`. When every track is already known (cache, `features.json`) there is nothing to wait for: the order is built in the same step (no tick in between). Otherwise **Analysing**, "X of N".
3. **Ordering** runs in `spawn_blocking` (`smartdj::plan`, starts at the playing track, a fresh random seed per start). The finished order is stored (see below).
4. **Ready, then Active.** The playlist keeps playing; the order takes over at a track boundary. *Why not restart:* a `PlayUris` list that starts with the *next* track, sent when `LEAD_MS` (1.5 s) of the current track remain, leaves the current track untouched. `smartdj::step` decides: the next chunk is due when the next track is not inside the part already sent, and only while the player plays (a hand-over to a paused player would start the next track), and not under repeat-one. A chunk is at most 100 uris (`CHUNK`). **Next** goes down the order (`Dj::intercept_next`).

Local files: the DJ only takes `spotify:track:` uris (`runtime/smart_dj.rs:on_event`, `Event::Read`), so a playlist's local rows (`spotify:local:`) and the Local files page (its context is no playlist or album, so a click answers the toast above) never reach the features request or the play order. A playlist with local rows is ordered and played without them. Why: the features and `PlayUris` need Spotify ids.

## Randomisation

`smart_order_varied` (`core/smart_order.rs`, `VARIETY`): each next track is drawn by weight `exp(-(cost - cheapest) / 0.08)` from the 5 cheapest candidates instead of always the cheapest. A start-less chain opens with a random track; tracks without features are shuffled and their evenly spaced slots move by up to a third of the gap. The rng is a parameter (`StdRng` seeded per start), so tests are deterministic; `smart_order` stays the greedy order. Artist spacing is left out: the session only reads uris, and artist names would need extra requests.

Why these numbers (`variety_numbers_for_choosing_the_strength`, ignored test that prints the sweep; 150 synthetic tracks, 8 seeds, mean over seed pairs): greedy mean neighbour distance 0.142, a plain shuffle 0.486. Pool 5 / temperature 0.08 gives 0.185 (30 % above greedy, 38 % of a shuffle) while two seeds share only 22 % of their neighbour pairs (greedy: 100 %). Pool 3 / 0.08: 0.167 and 30 %; pool 8 / 0.2: 0.233 and 11 %. Pool 5 / 0.08 is the knee: clearly different each time, still smooth.

## Stored order

On every finished order `cache/djorders.rs` saves `StoredOrder { context, order, last }` in `djorders.json` (page cache, newest 24 contexts). `last` advances when the playing track changes while active (one small debounced write per track change, never per tick). "Continue last order" (`smartdj::continue_order`): tracks that left the playlist are dropped, new ones are woven in where they lengthen the chain least (without features: where their place in the list suggests), and the order starts at the playing track when the stored order has it, else at the playing track followed by what comes after `last`.

## Speed

- Up to 6 requests in flight (`network/track_info.rs`, `FEATURES_IN_FLIGHT`; justification in the code), the first track alone (it settles whether the audio-features endpoint exists), starts 60 ms apart, no new start while a rate-limit window is open, generation checked after every await. A track costs two requests only when audio-features answers without tempo, key, mode or loudness; when the endpoint is off (the usual case) it is one audio-analysis request.
- Saved every 20 tracks or 15 s during a run and on any end (stop, cancel); `features-missing.json` holds the "Spotify has no analysis" tracks so they are not asked again (`features.json` keeps its old format).
- Not done: the analysis answer is parsed into a full `serde_json::Value` in `infra/spotify/catalog.rs:audio_analysis` before only its `track` block is used. A partial struct there (plus a router arm) would skip the allocation; it is outside this feature's files, so it is a follow-up. Also a follow-up: starting before all tracks are analysed (the tracks without features would be spread through an early order, so it needs a prefix-fixed re-plan).

## Ending

- **Off** (click again): before the take-over it ends at once; after, **Stopping**: the playlist resumes at the next track boundary with `PlayContext` at the track after the current one (`exit_offset`); shuffle is restored then.
- **Over by itself** (`smartdj::session_over`): another context starts (before the take-over; a missing context alone does not end it), a track outside the order plays (after) unless it is an own-queue entry (`session.queued`, an interlude), nothing plays for 5 s (`GONE_MS`; a gap between tracks is shorter), or the listener switches shuffle on.
- The playlist playing again while the order had taken over (a click on a row) is detected (`returned_to_context`, 4 s after a hand-over): the order takes over again.

## Soloist

Row 87 refused Soloist because the engine's `PlayUris` for Soloist (a `pages:[{tracks}]` context) was unverified. It now tries (`Session.soloist`): the first hand-over of a session sets `Session.verify` (time, and the engine's `api_error` and error status as they were). On each tick until it is judged `smartdj::start_outcome(playing, sent, elapsed, engine_error)` says `Playing` (one of the sent uris plays: all is well, the check ends), `Failed` (the engine showed a new `api_error` or error status, or `VERIFY_MS` = 8 s passed with none of the sent uris playing) or `Waiting`. `Failed` shows the error toast "Smart DJ could not start on this player" and ends the session through the usual `finish`, which turns shuffle back on if it was on. While it waits, the "playing nothing ends the session" rule is held back (the old track ending leaves a moment with nothing playing). The check is for Soloist only; other engines behave as before. UNVERIFIED against a real Soloist: whether it accepts the list is exactly what this finds out. After a failed start nothing is resumed; the playlist's own context is not restarted.

## Known limits

- Unconfirmed without a live run: repeat-context with an order longer than one chunk loops the last chunk while the DJ still says active; an own-queue entry playing exactly at a chunk boundary; whether a `PlayUris` context is reported as no context (the pick-detection relies on it); that Spotify keeps the context continuation after a `SetUserQueue` entry inside our list.

- UNVERIFIED on the real engine: the `PlayUris` take-over and the exit's `PlayContext` offset (also for an album context), and Soloist accepting the list. The hand-over happens 1.5 s before the track ends (the player cannot be told "after this track"); `App::set_upcoming` over `set_queue_command` was not built.
- The glyph is the visualizer's bars as a stand-in; the icon set has no wand, and icons are not drawn here.
- Tracks Spotify has no analysis for are spread through the order, not dropped (`smart_order`).

## Offline

`SPOTAGUI_OFFLINE_DJ=reading|analysing|ordering|ready|on|stopping` shows those states (the demo playlist has a stored order); clicking the button toggles Active/Off locally.

## Tests

`smartdj.rs` (chunking, when the next chunk is due, Next, session end, replan, plan, exit offset, button text, `a_first_hand_over_that_does_not_play_or_errors_ends_the_session`: the pure half of "start failed: the session ends"; the shuffle restore is `finish`, the same path as every other end, and has no test of its own because the `Dj` needs a live `App` and pump), `cache/features.rs` (round trip, merge, missing entries, an old file loads), `cache/djorders.rs` (cap, position, restart round trip), `core/smart_order.rs` (variety numbers, seeds), `bar/dj.rs` (pulse, continue offered).
