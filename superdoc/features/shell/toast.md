# Toast — what the engine says happened

`src/egui_ui/toast.rs` (the pill) and `publish.rs:status_view` (what reaches it). A small pill centred over the content area just above the player bar, in a layer above the pages and below the menus; it takes no pointer input and shifts no layout. It fades in and out in 150 ms and lives as long as the engine keeps the message (its TTL); a new message replaces the one shown. The window can also raise a notice of its own, optionally with one button (`toast::Notice`, `Command::Notice`).

## What reaches it

- `status_view` copies the engine's status message into `StatusView.message`, except three kinds: a "Loading ..." message (shown as the strip's sync pill, `loading`), the Soloist start-up quality notice and the local source's "♪ <song>" start note.
- **The local start note is kept out** (user: local songs show a toast, "they should be just like other songs"). `local/dispatch.rs` sets "♪ <song>" on every start; Spotify songs say nothing. `publish.rs:is_song_start` drops a non-error message with that prefix; an error (a file that cannot be played) still toasts. *Why at the window:* the terminal frontend needs the message. Covered by `a_local_song_start_note_is_not_a_toast_but_other_messages_and_errors_are`.
- **The quality notice is kept out** (round 4, C8: "remove the quality notice in the beginning"). The engine says "Soloist streams <quality>." (`soloist_streams`) once per engine start and, for a lossy stream, the longer "... For lossless, pick spotatui in the Spotify mobile app's device menu ..." (`soloist_lossy_hint`) from `App::note_soloist_quality`. `publish.rs:is_quality_notice` matches a message that begins with the text before the `{quality}` placeholder of either template, in the language the engine is set to (`app.strings().status.infra`), so the filter follows the translation. "Soloist dropped to <quality>." stays, because it reports a change, as does "Restarting Soloist to apply the audio quality." (the user just asked for it). *Why at the window:* the engine's message is also what the terminal frontend shows; the window filters it rather than edit the engine. The offline demo has no engine, so this cannot be seen there; it is covered by `the_soloist_start_up_quality_notice_is_not_a_toast_but_a_drop_is`.
- An API error is the toast too when there is no message (`toast::current`); errors block normal messages in the engine until they expire.

## Related

[strip.md](../pages/strip.md) (the sync pill), [playlist-editing](../pages/playlist-editing.md) (notices with a button), [small-layout.md](small-layout.md)
