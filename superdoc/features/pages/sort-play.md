# Sorted play — the played order is the shown order

A track table sorted by a column (Title, Album, Added, Time, either direction) or filtered plays in exactly the order its rows are drawn: a double click, Enter, the hover play slot, the page's Play and Shuffle buttons, Next and Previous, the Queue tab's "Next from" list, with local songs in the playlist or without, under Soloist and under librespot.

## Why it went wrong before (per sort key)

Before, the window sorted the rows itself (`table.rs:order`) but handed the *player* the job of keeping that order: it sent the playlist context with the rows in our order as its pages plus the sort as `sorting.criteria` (`title`, `album_title`, `added_at`, with ` DESC`). Soloist does not play those pages: it resolves a playlist or album context by its uri and orders it by its own rules (issue #10 showed it: without the criteria it went on in the playlist's own order). So two places computed the order, and they differ:

- **Time:** no criteria spelling is known for duration, so nothing was sent and Soloist went on in the playlist's own order after the clicked song.
- **Date added:** songs added together share one timestamp (a playlist filled in one go, copied, imported). The window keeps their playlist order and reverses it for newest-first; Spotify's player breaks those ties its own way (the official clients send a list of tie-breakers, `added_at,album_title,album_artist_name,album_disc_number,album_track_number`). Rows without a date (pages not loaded yet) go last in the window and are sorted by date in the player.
- **Album:** every song of one album ties on the album name; same tie problem, worst for descending.
- **Title:** mostly right (titles rarely tie), but differs in collation (case, accents, numbers, punctuation) and for equal titles.
- **Every sort:** the player sorts the whole playlist, the window only the rows loaded so far; and the page's Play and Shuffle buttons ignored the sort entirely (they played the context in its own order, or for a playlist with local songs its own order).
- **With local songs** (a [mixed session](local-files.md)): the session left every Spotify-to-Spotify step to the player, so the player's own sort decided which Spotify song came next and the local songs landed at the wrong places.
- **librespot** played our list, but only a 100-song window of it (the Web API trim), so a long sorted list stopped early.

## How it works now

**One order.** `table.rs:order` makes the row order the table draws (`Shown::rows` caches it); every start takes that same `shown` list: `table::play` (a row) and `collection::play_shown` (the Play and Shuffle buttons) hand the engine `table::play_order(view, shown)`, the shown rows that have a Spotify uri, as they are. Nothing else sorts. *Why:* two places that compute one order drift; the user asked that the order "always" stay in sync and the cause be removed, not patched per key.

**The engine keeps it.** A list of Spotify tracks from a table (a sorted or filtered playlist or album, the Liked Songs, an artist's top tracks, the search page's songs) is sent as `Call::PlaySorted(SortedStart { context, tracks, offset, sort })` to `App::sorted_play` (`core/app/sorted_play.rs`). The session holds the exact list and:

- starts it as before (`start_playback_uris_in_context`: the context, our order as its pages, `sorting.criteria` only as a hint; `start_playback_uris` for a list with no context in a frontend without the own queue), so a player that follows our list plays on gaplessly. In the window a list with no context is instead always run as under "spotagui controls playback" (below);
- at each song's end (150 ms plus one tick before it, as the mixed session) compares the next song the player itself reports for the song that plays (`App::queue`, the "Up next" read that is refreshed on every change: `player_next_of`) with the list's next; when they differ or the player's next is unknown it starts the list's next itself, before the end, so the player's own pick is never heard. A player that agrees is left alone;
- Next and Previous (shuffle off) start the list's neighbour (`sorted_transport`, called from `App::next_track` / `previous_track` / `force_previous_track` right after the mixed session's hook); Previous past 3 s is the player's restart;
- a wrong song that still starts at a natural end (the boundary was missed) is replaced at once (fallback);
- the own queue plays first (its songs keep the list's place) and a pending context switch is left to fire;
- repeat all wraps to the first row, repeat one is the player's, the end of the list starts nothing;
- shuffle on (a playlist or album, not under control): the player decides and the session only watches; shuffle off goes on in the list after the song that plays;
- a start that has not shown yet is waited for (10 s) before any song is judged, under the player's shuffle too: the song that played before it is remembered at the start, so it is neither taken for a song outside the list nor, when it was about to end, for a missed boundary;
- it ends at any start that is not its own (`sorted_note_dispatch` from `mute_queue_check_for`), a device change, or a song that is not in the list.

The **mixed session** (a playlist with local songs) does the same for a shown order (`MixedPlay.shown` is `Some`): `mixed_shown_needs_start` at the boundary, the shown neighbour on Next and Previous, the fallback for a wrong song at a natural end (`core/app/mixed_playlist.rs`).

**The Queue tab** lists the session's own continuation (`App::sorted_upcoming`, up to 50 rows, laid by `queue_locals::lay_sorted` over the player's list in `publish.rs:queue_view`); a click on such a row starts the list there (`Call::PlayQueueLocal` -> `App::sorted_play_entry` when no mixed session takes it). The rows are addressed like a mixed playlist's local songs (`QueueView::locals`), because the player's own list may not hold them where they are shown.

**A sort change while a list plays** does not change what plays: the session keeps the order it was started with, and the Queue tab keeps showing it; the next click or Play starts the new order. *Why:* a re-sort of the view is not a request to change playback, and a page opened later in its remembered sort would otherwise reorder a list started from a card.

**Filter.** A filtered table plays only the rows it shows, in their order (as before).

UNVERIFIED live: that Soloist accepts the start at the boundary without a gap worth noticing; that the "Up next" read under Soloist names Soloist's real next (the router reads connect-state's `next_tracks`). Both only decide whether a start is needed: a wrong guess costs a start, never a wrong song.

## Lists with no context

The Liked Songs, an artist's Popular tracks and the search page's songs have no context. The window runs them as under "spotagui controls playback" whether the setting is on or not (`App::sorted_play`: `context.is_none()` with the own queue's hand-over on; `sorted_set_controlled(false)` leaves them so). The clicked song plays, the others follow in the shown order, or under shuffle in spotagui's own draw (each song once, the clicked one first); Next, Previous and the Queue tab's "Next from" follow the same order, and repeat all wraps it.

*Why:* a start with no context is named by its song (`infra/spotify/player.rs:play_command`, since Soloist drops an empty context), and Soloist resolves that as a one-song context and ignores the list sent with it. Its shuffle then has nothing to pick from, so what follows is not the list. A frontend without the own queue (the terminal one, as a party host) keeps the plain list start.

## spotagui controls playback (experimental)

A window setting, off by default (`settings.yml` `controls_playback`; Preferences > Playback > Engine, under the Soloist panel: "spotagui controls playback (experimental)"). *Why:* the user wanted a mode where the player never decides the order at all, kept switchable so normal playback stays the default.

- **What starts under it:** every list a track table starts (`table::play`, `collection::play_shown`), sorted or not: `table::controls()` (a thread-local the window sets each frame, like `model::adding_local`) makes the list's own order a `PlaySorted` too, with `SortedStart.controlled = true`.
- **What the player gets:** `sorted_start_at` sends only the song (`start_playback_uris([uri])`, no context; Soloist names the track as its context, `play_command`). The one next song goes through the own queue's hand-over: `delegated_queue_uris` returns `sorted_handed_next()` when the own queue is empty, and `sorted_apply` sets `queue_push_pending` whenever that next changes (a step, a shuffle draw, a repeat change). So the player has the right next song for a gapless change, and a phone's Next plays it. When the hand-over is missing at the end, the normal boundary check starts the next song alone.
- **Own queue:** an own queue entry is handed before the list's next (the list keeps its place). `queue_track_started` pops nothing when the own queue is empty (the started song is the list's, judged by the session), and tells the session when a queued song starts (`sorted_note_queued_start`), so a queued song that the list also holds plays as the queued one and again at its place. `reconcile_user_queue` takes only songs really handed over for older hand-overs: a song of the list that a phone queues is imported like any other. *Why:* the whole list counted as ours, so such a song was wiped.
- **Shuffle and repeat:** shuffle is spotagui's own draw (`sorted_reshuffle`, Fisher-Yates over the rows, the playing song first; the Queue tab and Next follow it); shuffle off returns to the shown order at the playing song. Repeat all wraps (the first row is handed at the end); repeat one hands nothing (the player repeats).
- **Switching it off** (`Call::SortedControl(false)` -> `sorted_set_controlled`): nothing is handed any more (the push empties the player's queue of it), a shuffle draw is dropped, and at the next song the normal path starts the rest of the list with its context. Switching on mid-list hands the next song from then. Nothing is written as if the user made it (no own queue entry, no saved sort).

Left as before (the player's context): starts from cards, Home, the omnibox, MPRIS and a phone; a playlist with local songs (the mixed session); podcasts and the Local files page. UNVERIFIED live: that librespot and Soloist play a handed queue entry after a one-song play without a gap, and that neither starts autoplay before it.

## Tests

`table.rs`: `for_every_sort_and_direction_the_played_order_is_the_shown_order_from_every_row` (ties, a grey local row, missing dates, filter on and off), `the_play_button_of_a_sorted_table_plays_the_shown_order_from_its_first_row`, `local_row_tests::with_local_songs_every_sort_plays_the_whole_list_in_the_shown_order_from_any_row`. `core/app/sorted_play.rs` `tests` (player follows, player differs, unknown next, missed boundary, Next/Previous, shuffle, repeat, own queue, ends, preview, preview click). `core/app/mixed_playlist/tests/shown.rs` (the same for a playlist with a local song). `queue_locals.rs`: `a_sorted_list_replaces_the_players_continuation_and_keeps_the_hand_queued_rows`. Controlled mode: `table.rs` `under_control_every_list_plays_as_shown_its_own_order_too_and_says_so`; `sorted_play.rs` `under_control_the_player_gets_only_the_song_and_its_next_through_the_queue`, `under_control_a_missing_hand_over_starts_the_next_song_alone_before_the_end`, `under_control_next_and_previous_start_the_lists_neighbour_alone`, `under_control_shuffle_is_spotaguis_draw_and_off_returns_to_the_shown_order`, `switching_control_off_returns_to_the_normal_list_start_at_the_next_song`, `a_phone_queue_entry_goes_before_the_controlled_next_and_the_list_keeps_its_place`, `an_older_hand_over_left_in_the_players_queue_is_replaced_not_imported`. Lists with no context and starts not yet shown: `a_list_without_a_context_under_shuffle_plays_every_song_once_the_clicked_one_first`, `switching_control_off_leaves_a_list_without_a_context_controlled`, `a_start_under_shuffle_waits_out_the_song_that_still_plays`, `the_song_before_a_start_near_its_end_does_not_skip_the_clicked_one`.
