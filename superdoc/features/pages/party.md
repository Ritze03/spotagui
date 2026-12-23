# Party — host or join a listening party

The party page shows the engine's listening-party state and asks the engine through its own actions. The engine owns the party (relay connection, session, control mode); the page has no engine-fetched content of its own, so it is never stale or loading. The mock has no connecting or error state and no name field; those use its card and quiet-colour language.

## How it works

- File: `src/egui_ui/pages/party.rs` (`show`, `State`, `screen`, `commands_for`, `join_request`, `normalize_code`, `members`, `start`, `join_form`, `room`, `controls`, `settle`, `press`).
- Data: `Snapshot.party`, a `PartyView` (`src/egui_ui/model.rs`: `phase: PartyPhase::{Disconnected, Connecting, Hosting, Joined}`, `code`, `host_name`, `guests`, `shared_control`, `available`, `error`, and the profile fields `account_name`, `account_pic`, `host_pic`, `guest_pics`), built by `party_view` in `src/egui_ui/publish.rs` from `app.party_status()` and `app.party_session()`. `available` is `app.spotify_connected`: a party needs a Spotify session.
- The engine has no field for a failed start or join: it writes the text to the live API error. `party_view` therefore sets `error` only while no party runs and the API error begins with one of the localised party-failure prefixes (`party_start_failed`, `party_join_failed`, `party_error`).
- Screens (`screen(view, cancelling)`): `Start` (two cards), `Connecting`, `Cancelling`, `Room`, `Failed(error)`. Heading "Listening party" or "You are hosting" / "You joined a party".
  - Start: "Host a party" card (Start a party) and "Join a party" card: six boxes for the code over one invisible text field that keeps keyboard, paste and Enter (`join_form`, `paint_boxes`), a "Joining as <name>" line with your own avatar (no name field while Spotify gave a display name; the "Your name" field appears only as the fallback, see Who is in the room) and "Join party". Cards sit side by side with equal height and stack under `STACK_BELOW = 560` px. Without a Spotify session a note says so and the buttons are disabled.
  - Room: the code in 44.8 px bold with letter spacing and a Copy button (it reads "Copied" for 1.4 s, sized to the wider word so it does not jump), the member list (You first, the host marked with a "Host" pill; a guest only learns who joined after it; a round 34 px avatar: the member's Spotify picture once the cover cache has it, else the mock's coloured circle with initials), the control-mode switch ("Host controls" / "Everyone controls", the host's alone, read-only for a guest) and "End party" (host) or "Leave party" (guest); the mode switch and the leave button stack when the card is too narrow. A guest also gets a line that says who controls playback, and in Host controls that its own pause holds until it plays again ([Party sync](party-sync.md), Following).
  - Connecting: spinner, "Connecting…" and Cancel.
  - Failed: the error in the error colour and Back.
- Input rules: the code is upper-case letters and digits, six at most (`normalize_code`, the relay's format); the name is cut at 32 characters (the engine's limit); a join needs all six characters and a non-blank name (`join_request`, fed by `State::join_name`).

## Using it

| Control | Commands sent (`commands_for`) |
| --- | --- |
| Start a party | `Command::DismissError`, then `Action::StartParty` |
| Join party (or Enter in either field) | `Command::DismissError`, then `Action::JoinParty { code, name }` |
| Leave / End party / Cancel | `Action::LeaveParty` |
| Control switch | `Action::TogglePartyControlMode`, only for the host (a guest's click sends nothing) |
| Back (from Failed) | `Command::DismissError` (the engine's `App::clear_api_error`) |
| Copy | clipboard, local only |

- *Why:* the old failure is dismissed first so it neither shows again nor hides a new one (comment in `commands_for`).
- A host or join waits for the engine: a second one before the phase moved or a failure showed sends nothing, for at most `PENDING_FOR = 5` s (a refused start may never change the phase). Cancel while connecting shows "Cancelling…" until the party is gone, then dismisses its late failure unread (`settle`). The engine connects off its queue, so this lasts a moment. *Why still there:* a failure that crossed the cancel must not be shown.
- Leaving from outside the page (the omnibox command "Leave the party") while connecting counts as a cancel (`State::note_leave`, called by the shell); leaving a room does not.
- Keyboard: Ctrl+P goes to the page, the commands "Host a party" / "Join a party" in the [omnibox](omnibox.md) open it (join also focuses the code field via `focus_party_code`).

## Invariants pinned by tests (`party.rs` `tests`)

`a_code_is_upper_case_letters_and_digits_at_most_six`, `a_join_needs_all_six_characters_and_a_name_that_is_not_blank`, `the_name_is_cut_at_the_engines_limit`, `the_host_button_asks_the_engine_to_start_a_party`, `the_join_button_carries_the_code_and_the_typed_name_and_remembers_nothing`, `leaving_and_cancelling_ask_the_engine_to_leave`, `the_control_switch_works_for_the_host_only`, `the_screen_follows_the_phase_and_shows_a_failure`, `back_dismisses_the_engines_error_and_a_start_or_join_dismisses_the_old_one_first`, `a_second_host_or_join_before_the_engine_answered_sends_nothing_until_the_wait_ends`, `cancelling_shows_cancelling_until_the_party_is_gone_and_dismisses_its_late_failure`, `leaving_from_outside_while_connecting_counts_as_a_cancel_and_leaving_a_room_does_not`, `the_member_list_has_you_first_and_the_host_marked`, `each_member_row_carries_its_own_picture`, `a_display_name_hides_the_name_field_and_the_join_goes_out_under_it`, `a_saved_old_party_name_is_ignored_by_the_join`, `without_a_display_name_the_join_goes_out_under_what_is_typed`, `an_empty_name_is_never_sent`, `a_long_display_name_is_cut_at_the_engines_limit`, `the_copy_button_says_copied_for_a_moment`, `initials_are_upper_case_and_a_blank_name_has_a_mark`. Offline: `SPOTAGUI_OFFLINE_PARTY` selects a canned state and the page's buttons then change it in memory (`src/egui_ui/offline.rs`).

## Who is in the room: names and pictures

*Why (the user):* "Can we take the spotify account name + profile picture for the party?"

- Name: a guest joins under its Spotify display name exactly like the host (`PartyView.account_name`, from `App::party_account_name`; `State::take_account`, `State::join_name`). While there is one the join form has no name field, only the code and a "Joining as <name>" line with the user's avatar. A previously saved `party_name` (window `settings.yml`) is ignored and no longer written; the key stays in `Settings` so old files parse. *Why:* spotagui stands in for the Spotify app, where you are your account (user: "friends that join should use their Spotify name since it's a Spotify client replacement basically.").
- Fallback: only without a shareable display name (the account has none, or the profile has not loaded yet) the "Your name" field shows and the join goes out under what is typed; a join never sends a blank name.
- When Spotify has no display name its answer is the account id (`infra/spotify/router.rs:user_json`); the engine then gives no name (`party_plan::shareable_name`), so the page falls back to the typed name. *Why:* an account id is a login name and must not go to other people.
- A host announces its display name too (guests then read "Hosted by <name>" instead of "Host"); a host has no typed name.
- Picture: each member row paints the Spotify picture (`PartyView.account_pic` for You, `host_pic`, `guest_pics` parallel to `guests`) through `Covers` (`Size::Thumb`, `widgets::paint_cover` with radius half the side, so a circle). Until it has loaded, and for a member without one, the coloured circle with initials stays. The cover cache's allow-list gained the two Facebook-linked profile hosts (`cache/covers.rs:Policy::check`, `party_plan::is_profile_host`); a redirect is never followed.
- Offline: the `guest`, `hosting` scenarios give the host and some guests demo pictures (`demo::cover_url`) and leave one without.

## How the room stays in sync

Picks, following, seeking and the messages are their own page: [Party sync](party-sync.md).

## Known limits

- A guest's own songs, the Queue tab and the shuffle and repeat buttons show the host's while it follows ([Party sync](party-sync.md)); the guest list comes from the host's state, so every guest sees all members.
- The engine side (relay, sync, control mode, guests) is upstream's: see `src/infra/network/AGENTS.md` ("Listening Party / sync"). The page never touches the connection.
- The page sends the shared `Action::TogglePartyControlMode`; the engine's network layer works with the `IoEvent::SetPartyControlMode` that the network AGENTS file names.

## Related links

- [Party sync](party-sync.md), [Omnibox](omnibox.md) (party commands), [Strip](strip.md)
- [Engine network notes](../../../src/infra/network/AGENTS.md), [Architecture overview](../../architecture/overview.md)
