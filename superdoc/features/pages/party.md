# Party — host or join a listening party

The party page shows the engine's listening-party state and asks the engine through its own actions. The engine owns the party (relay connection, session, control mode); the page has no engine-fetched content of its own, so it is never stale or loading. The mock has no connecting or error state and no name field; those use its card and quiet-colour language.

## How it works

- File: `src/egui_ui/pages/party.rs` (`show`, `State`, `screen`, `commands_for`, `join_request`, `normalize_code`, `members`, `start`, `join_form`, `room`, `controls`, `settle`, `press`).
- Data: `Snapshot.party`, a `PartyView` (`src/egui_ui/model.rs`: `phase: PartyPhase::{Disconnected, Connecting, Hosting, Joined}`, `code`, `host_name`, `guests`, `shared_control`, `available`, `error`), built by `party_view` in `src/egui_ui/publish.rs` from `app.party_status()` and `app.party_session()`. `available` is `app.spotify_connected`: a party needs a Spotify session.
- The engine has no field for a failed start or join: it writes the text to the live API error. `party_view` therefore sets `error` only while no party runs and the API error begins with one of the localised party-failure prefixes (`party_start_failed`, `party_join_failed`, `party_error`).
- Screens (`screen(view, cancelling)`): `Start` (two cards), `Connecting`, `Cancelling`, `Room`, `Failed(error)`. Heading "Listening party" or "You are hosting" / "You joined a party".
  - Start: "Host a party" card (Start a party) and "Join a party" card: six boxes for the code over one invisible text field that keeps keyboard, paste and Enter (`join_form`, `paint_boxes`), a "Your name" field and "Join party". Cards sit side by side with equal height and stack under `STACK_BELOW = 560` px. Without a Spotify session a note says so and the buttons are disabled.
  - Room: the code in 44.8 px bold with letter spacing and a Copy button (it reads "Copied" for 1.4 s, sized to the wider word so it does not jump), the member list (You first, the host marked with a "Host" pill; a guest only learns who joined after it; avatar colours and initials as the mock), the control-mode switch ("Host controls" / "Everyone controls", the host's alone, read-only for a guest) and "End party" (host) or "Leave party" (guest); the mode switch and the leave button stack when the card is too narrow. A guest also gets a line that says who controls playback.
  - Connecting: spinner, "Connecting…" and Cancel.
  - Failed: the error in the error colour and Back.
- Input rules: the code is upper-case letters and digits, six at most (`normalize_code`, the relay's format); the name is cut at 32 characters (the engine's limit); a join needs all six characters and a non-blank name (`join_request`).

## Using it

| Control | Commands sent (`commands_for`) |
| --- | --- |
| Start a party | `Command::DismissError`, then `Action::StartParty` |
| Join party (or Enter in either field) | `Command::PartyName(name)` (remembered as spotagui's `party_name` setting, `seed_party_name` seeds the field at start), `Command::DismissError`, then `Action::JoinParty { code, name }` |
| Leave / End party / Cancel | `Action::LeaveParty` |
| Control switch | `Action::TogglePartyControlMode`, only for the host (a guest's click sends nothing) |
| Back (from Failed) | `Command::DismissError` (the engine's `App::clear_api_error`) |
| Copy | clipboard, local only |

- *Why:* the old failure is dismissed first so it neither shows again nor hides a new one (comment in `commands_for`).
- A host or join waits for the engine: a second one before the phase moved or a failure showed sends nothing, for at most `PENDING_FOR = 5` s (a refused start may never change the phase). Cancel while connecting shows "Cancelling…" until the party is gone, then dismisses its late failure unread (`settle`). *Why:* the connect still runs ahead of the leave in the engine's queue (comment on `cancelling`).
- Leaving from outside the page (the omnibox command "Leave the party") while connecting counts as a cancel (`State::note_leave`, called by the shell); leaving a room does not.
- Keyboard: Ctrl+P goes to the page, the commands "Host a party" / "Join a party" in the [omnibox](omnibox.md) open it (join also focuses the code field via `focus_party_code`).

## Invariants pinned by tests (`party.rs` `tests`)

`a_code_is_upper_case_letters_and_digits_at_most_six`, `a_join_needs_all_six_characters_and_a_name_that_is_not_blank`, `the_name_is_cut_at_the_engines_limit`, `the_host_button_asks_the_engine_to_start_a_party`, `the_join_button_carries_the_code_and_the_name_and_remembers_the_name`, `leaving_and_cancelling_ask_the_engine_to_leave`, `the_control_switch_works_for_the_host_only`, `the_screen_follows_the_phase_and_shows_a_failure`, `back_dismisses_the_engines_error_and_a_start_or_join_dismisses_the_old_one_first`, `a_second_host_or_join_before_the_engine_answered_sends_nothing_until_the_wait_ends`, `cancelling_shows_cancelling_until_the_party_is_gone_and_dismisses_its_late_failure`, `leaving_from_outside_while_connecting_counts_as_a_cancel_and_leaving_a_room_does_not`, `the_member_list_has_you_first_and_the_host_marked`, `the_copy_button_says_copied_for_a_moment`, `initials_are_upper_case_and_a_blank_name_has_a_mark`. Offline: `SPOTAGUI_OFFLINE_PARTY` selects a canned state and the page's buttons then change it in memory (`src/egui_ui/offline.rs`).

## What a guest's pick does

- Everyone controls, host state fresh (< 5 s), not playing a local source: a track the guest plays (`Action::PlayTrackInContext`, `PlayUris`, `PlayUrisInContext`: the track at `offset`, else the first) is sent to the host as `PlaybackAction::PlayTrack`; nothing starts locally (`App::relay_party_play_track`, `party_guest_pick`).
- Host controls: nothing starts; the status "The host controls playback" shows. `PlayContext` (no single track) always stays local; hosting or no party is unchanged.
- *Why:* a local start is overwritten by the host's next sync state (every 2 s).
- A guest does not repeat a sync-issued start for the same host track while it settles (`follow_track`, 6 s window, at most 3 tries). Before, a Soloist guest got a dropped start every 2 s.
- *Why (Soloist):* it drops a play whose context uri is empty. A uris-only play now names its first track as the context uri (`play_command`), pages unchanged. This also covers Liked Songs and artist top tracks.
- Debug logs: `[party]` lines in the sync send, the guest follow and the host command handler.

## Following the host's track and place

- What plays is the player's own report (`party_current_uri`: Soloist, librespot, then the polled item). A start counts as taken as soon as that report names a song other than the one before it, and stays taken until the host's uri changes. *Why:* judging by the polled item alone restarted the song at 0 every 6-8 s when that item stayed another uri than the host's (a late poll, a relinked track).
- A start that did not take (still the old song, or nothing) is repeated after the window, at most 3 times per host track. The host's place is reached by the drift correction once the start took (a start cannot carry a position), so a guest that joins late lands at the host's place within a state or two.

## Seeking

- Host seeks: guests follow within about a second. The host publishes a state once the seeking pauses (250 ms quiet, at most 1 s of steps), not one per step of a held key or drag. A guest seeks once, then waits 5 s for it to take; if it still did not, it tries again. A later, different jump by the host is followed at once.
- Everyone controls: a guest's seek (bar, seek keys, lyric click, MPRIS SetPosition and Seek, Windows media keys) is sent as `PlaybackAction::Seek` and also moves the guest's own player and bar at once; host states from before the seek are ignored until one agrees with it. A seek past the end is the host's next track. The host seeks (`party_host_seek`) and publishes immediately.
- Host controls: a guest's seek is refused with the status "The host controls playback"; nothing moves.
- *Why:* the state repeats every 2 s and the player (Soloist especially) reports a seek late, so a guest that judged each state alone seeked again and again, or was pulled back by a stale anchor; and `Network::seek` under Soloist only sent the command, leaving the old position anchor for the host's next state. Clock skew between machines is removed by subtracting the smallest age seen in the party.
- Both sides need the update: an older host answers a relayed seek with the old place, an older guest repeats its corrections. An older friend is no worse off than before.

## Known limits

- The engine side (relay, sync, control mode, guests) is upstream's: see `src/infra/network/AGENTS.md` ("Listening Party / sync"). The page never touches the connection.
- The page sends the shared `Action::TogglePartyControlMode`; the engine's network layer works with the `IoEvent::SetPartyControlMode` that the network AGENTS file names.

## Related links

- [Omnibox](omnibox.md) (party commands), [Strip](strip.md)
- [Engine network notes](../../../src/infra/network/AGENTS.md), [Architecture overview](../../architecture/overview.md)
