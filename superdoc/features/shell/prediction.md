# The song shows at the click (prediction)

A start on Spotify is answered after tens of milliseconds to seconds. The window does not wait: the frame after a click on a song, Play on a page or card, Next, Previous, Play now, repeat, and the frame at a song's natural end show what will play (title, artists, cover, length, place 0:00, the playing marker, the queue moved on, the context). *Why:* the owner's "no delays, fast in the window, the rest in the back".

Code: `egui_ui/predict.rs:Layer`, held in `link.rs:Shared` beside the snapshot. The engine's content is kept beside the overlay and is what the publisher and the engine loop read (`Shared::engine_snapshot`); the window reads the overlaid one (`Shared::snapshot`). *Why a layer and not a change in the engine:* the engine publishes what is true; a guess must be droppable without touching it. `Window::dispatch` hands every command to `Shared::press`; `runtime/egui.rs` has one timer arm (`Shared::predict_due`) for the moments no publish marks: a song's end and the expiry of a prediction.

## What is predicted

Only what the window knows: the clicked row and the rows after it; for Next the head of the own queue, the list asked for next, the head of the shown continuation, or the next of the list the window started; for Previous the restart (at or past 3 s) or the song before in that list or among the songs heard. Unknown order (shuffle with nothing listed) keeps the old song, dimmed. A party guest, another device and radio are left alone. A press on top of a prediction builds on it, so three Nexts show the third song; pause applies to the predicted song. Media keys (MPRIS) reach the engine directly and are not predicted.

## How a prediction ends

| Event | Result |
|---|---|
| The engine reports the predicted song | confirmed; for `GRACE` (2 s) late reports of older songs are still ignored |
| It reports another song for `PASSING` (500 ms) | the engine's content shows. *Why not at once:* it passes through songs on its way. What follows a confirmed song shows at once |
| It reports a paused other song within `HELD` (4 s) | ignored: the player still holds it, or pauses before the asked song (`queue_hush`) |
| A new engine error | the engine's content and the existing message |
| `LIMIT` (8 s) without any of these | the engine's content |

So a wrong guess shows the predicted song until the engine says otherwise, at most 8 s when the engine only reports songs that were passed on the way (a press it dropped).

## Limits

- Three quick Nexts against a refused queue add can leave the engine a song behind the guess; the window then holds its guess for the 8 s.
- The end of a song is guessed from the engine's position (`END_NEAR_MS`); a jump in the position that no seek from the window explains does not count as playing to the end. A seek from another device near the end therefore gets no guess, only the engine's report.

Tests: `predict.rs` (life of a prediction) and the playtest's window delays ([playtest](../../architecture/playtest.md)).
