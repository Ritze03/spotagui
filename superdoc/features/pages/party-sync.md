# Party sync — how everyone hears the same song

What the members of a listening party send each other and what each player does with it. The party page itself is [Party](party.md).

*Why this exists (the user's wish):* "in a party, when everyone has controls on, one of the members basically controls the playlist that is currently playing. So that member should provide the 'next from'; it should be done in a way that it's synced properly in between all of the individual users."

## Who decides

The host is the hub: its player is the clock, and everything a guest does in Everyone controls is a request to the host. Guests only follow the host's state. *Why:* the relay passes guest messages to the host only and host states to everyone, and one player that decides cannot disagree with itself.

- Code: `core/app/party.rs` (the App side, `PartyFollowState`), `infra/network/mod.rs` (`sync_playback`, `handle_incoming_sync_state`, `handle_incoming_playback_command`), `infra/network/sync.rs` (messages, socket).
- Tests: `infra/network/party_tests.rs` runs a host and two guests as real `App`s and `Network`s over a loopback copy of the relay with its rules (4096 characters, dropped types, `from` added); only the Spotify players are replaced. The pure decisions are tested in `party.rs`.

## Messages

The host sends `sync_state` every 2 s and after a guest's command; a guest sends `playback_command`. What newer versions add sits in one optional `party` object (`sync.rs:PartyInfo`) on both. It is read leniently: a broken one counts as missing, and the message is kept.

| Field | Side | Meaning |
| --- | --- | --- |
| `v` | both | the sender knows this object (1) |
| `title`, `dur` | host | title and length of the playing song |
| `next`, `queued` | host | what plays after it (at most 20; tracks as bare ids, song files as their `spotify:local:` tags) and how many of those are queued by hand; absent while the host does not know it yet |
| `from`, `by` | host | the name of the list that plays and the guest who started it (absent: the host) |
| `who`, `pic` | host; `pic` also guest | the sender's Spotify display name (host only; never the account id) and profile picture address |
| `members`, `pics` | host | the guests' names (at most 8) and, in the same order, each one's picture address (`""` for none); `pics` is a list of its own so an older guest still reads `members` as plain names |
| `shuffle`, `repeat` | host | the host's modes (`off`, `track`, `context`) |
| `list`, `at` | guest | a pick's list (the part around the song, at most 100) and the song's place in it |
| `context`, `name` | guest | an album, artist or show to play as what it is (never a playlist), and the list's name |
| `note` | host | for 10 s: a guest's song file the host did not have was skipped |
| `seen` | guest | the host's song on the guest's screen when it sent a command |

New command actions (`queue_tracks {tracks, front}`, `set_shuffle {on}`, `set_repeat {mode}`, `hello`) go only to a host whose state carries `v` (`hello`: 2 or more; `PARTY_VERSION` is 2): an older one cannot read a message with an action it does not know.

The relay drops a message over 4096 characters without a word; `sync.rs:to_wire` cuts `next` and `list` (the songs farthest from the playing or picked one first) until it is under 3500. Everything in the object is bounded where it is read (`core/party_plan.rs:read_uri`, `read_list`; `clean_text` for names): a uri is one track, episode or `spotify:local:` entry, never a path; at most 300 characters, 1000 for a `spotify:local:` entry. *Why more for those:* tags are percent-encoded, so an ordinary Japanese or Cyrillic title was over 300 and the room was silent with no word. An older client still drops the longer ones, as before. A guest whose host plays an entry over the limit is treated as one without the file. One queue request carries at most 3000 characters of songs (`queue_add`) and the status says how many went.

- A host that plays nothing a guest can follow sends the song `-` (`NO_SONG`). *Why:* guests know it is still there (their picks go to it, not to their own player) and the relay does not close the room. *Why not an empty string:* an older guest takes that for a track id.
- Older versions: they ignore the object, and a state without it is followed as they always were.
- The relay (`worker-relay/`) is not changed for any of this.

## Following the host's song (`follow_track`)

- What plays here is the player's own report (`App::party_now`: Soloist's push, librespot, then the poll).
- It is the host's song when the uri is equal, or title and length (within 2 s) are, or it is the uri the player went to when our start took. *Why:* Spotify relinks songs, and the poll can stay on the old one for seconds; comparing uris alone restarted the song at 0 every 6-8 s.
- Not the host's song: one start, repeated after 6 s when it did not take, at most 3 times per host song.
- Under the host's repeat-one two places are compared around the loop (`party_plan::place_in_loop`): 2 s before the end and 1 s after the start are 3 s apart. *Why:* the guest was sent to the start or the end of the song at every seam.
- A guest's own pause in Host controls holds (`paused_here`): the follow step does nothing, over the host's song changes too, until the guest presses Play. Then it goes at once to the host's song and place, taken from the last host state (`party_own_play_key`, `party_follow_host`). A player seen playing more than 5 s after the pause ends it, and so does the party. *Why:* the docs always promised "pause stays its own", and the 2 s state undid it. Media keys ask the party first also while a song file plays. In Everyone controls a pause is the room's.
- A player that ran on into another song while the host stays is given 5 s, then brought back (`RUN_ON_GRACE`). *Why:* two players never end a song at the same moment.
- The start begins at the host's place, paused when the host is, with shuffle and repeat off (`App::party_start`, `party_start_for`; `seek_to` and `initially_paused` in the play command, `LoadRequestOptions` for librespot; a guest's own copy of a song file is staged, sought and left paused before it sounds, `infra/local/dispatch.rs:start_point`). UNVERIFIED whether Soloist honours both; when it does not, the drift correction seeks once.
- The age of a state is its time on the network (the smallest clock difference among the last 30 states taken out, so an early wrong timestamp or a clock step ages out; a timestamp a day away counts as no delay) plus the time it waited here for the engine (`received`, stamped by the socket task).

## One list for everyone

*Why (the user):* "that member should provide the 'next from'; it should be done in a way that it's synced properly in between all of the individual users."

- A guest's pick carries its list (`App::party_guest_pick`, from `PlayUris`, `PlayUrisInContext`, `PlayContext`, `PlayTrackInContext`, `mixed_play` and `sorted_play`). The network side (`Network::party_send_pick`) reads a playlist the window does not hold whole (`playlists/{id}/items?uris_only=1`) and sends its songs, never its id; a `file:` uri never goes out. With the room's shuffle on (`party_room_shuffles`: what this guest asked for in the last 5 s counts before the host's last word, because the Shuffle button asks and picks in one go) the 100 are the picked song plus a random draw of the whole list (`party_plan::pick_window`). An album, artist or show the window did not list goes as `context`.
- The host plays the list from the song (`App::party_host_pick`) and remembers who provided it (`party_set_provider`) until it starts something outside it (`party_note_start`; a sorted list of its own forgets the guest at once, `party_forget_provider`, because it starts with one song that can be in the guest's list too). Its state then says `next`, `from` and `by`; a change of song, list or modes goes out within 250 ms (`party_share_due`, from the tick), not with the next 2 s state.
- `next` is what the host's own Queue tab lists: its own queue, Spotify's hand-queued songs, then the continuation (a mixed playlist's with its song files, a sorted list's own order, else the player's list; `App::party_upcoming`).
- A guest's Queue tab and its shuffle and repeat buttons show the host's (`party_host_list`, `party_host_rows`; names it does not hold, tracks and episodes, are read with `GetPartyTracks`, and again after 10 s when that failed). The heading is "Next from <list>, by <member>" (`party_list_label`), "by the host" when the host started it; the host sees the same heading while a guest's list plays.
- A guest's player gets the host's song plus the host's next songs up to the first it cannot play (`party_list_to_load`; only a `next` the host sent for this very song, `HostList::song`: right after a song change the host's first state may not know the new list, and the old one would load the song twice), so it moves on by itself and gaplessly. When the host's next song changes (a queue edit, a reorder), only that one song is put into Spotify's queue (`party_plan::Loaded::correct`, `SetUserQueue`); the playing song is never restarted to load a new list. A guest on Soloist gets the host's song alone and every next song that way. *Why:* Soloist plays only the first song of a list with no context, so the others counted as loaded, none was pushed, and each song ended in autoplay or silence. The host's repeat-one is set on the guest's player too; shuffle is not (the guest plays the host's order).
- A guest a few seconds behind the host at a song change rolls into the next song by itself when its player has it next and at most 4 s are left (`party_rolls_on`, at most 5 s). *Why:* starting it would cut the end of the song.
- A blip remains in two cases: the host changes its next song in the last moment of a song (the push has not reached the guest's player yet), and a song file comes next or ends (a song file plays alone on a guest; the host's next state starts what follows, see Song files).
- A mixed playlist session (`mixed_playlist.rs`) never runs on a guest that follows either: `party_park` ends it and none is adopted while parked, so no song file of its own starts at a host's song change.
- A sorted list (`sorted_play.rs`) never runs on a guest that follows: `party_park` ends it and `sorted_tick` ends one that appears, so it cannot correct the host's order, and its handed next song never reaches the party's list or the guest's restored queue. A sorted list at the host is the room's list in its own order.

## A guest's own queue, shuffle and repeat

Put aside while it follows (`party_park`) and given back on every way out (`party_unpark`, called by `set_party_session`): leaving, the host ending, a lost connection. What is saved to disk meanwhile is the guest's own queue and shuffle. A phone as the guest's player is under the app's queue only while the party runs, so the pushed song is taken out of it when the party ends (`queue_take_back`). Closing the app inside a party leaves it the same way (`party_leave_on_quit`, in the window before the command channel closes, `runtime/egui.rs:leave_party_and_close`: a closed channel drops what leaving sends) and gives the pump 400 ms to tell the player; that part is best effort: a player that does not hear it in time keeps the party's shuffle-off, repeat-one or pushed song until the next start, while the saved queue and shuffle are the guest's own either way. *Why:* an armed queue started its own songs at the host's song changes, and the guest's shuffle mixed the host's songs.

## Seeking

- Host seeks: guests follow within about a second. The host publishes a state once the seeking pauses (250 ms quiet, at most 1 s of steps), not one per step of a held key or drag. A guest seeks once, then waits 5 s for it to take; if it still did not, it tries again. A later, different jump by the host is followed at once.
- Everyone controls: a guest's seek (bar, seek keys, lyric click, MPRIS SetPosition and Seek, Windows media keys) is sent as `PlaybackAction::Seek` and also moves the guest's own player and bar at once; host states from before the seek are ignored until one agrees with it. A seek past the end is the host's next track. The host seeks (`party_host_seek`) and publishes immediately.
- Host controls: a guest's seek, Next and Previous are refused with the status "The host controls playback"; nothing moves (play and pause stay the guest's own, see Following). Also while it plays its own copy of the host's song file.
- A song file (a decoded source) seeks through the same party hooks (`party_swallows_seek` in the decoded branches of `seek.rs`); its length comes from `party_now`. MPRIS and Windows media keys go through `party_seek_gate`, which also keeps a relayed seek past the end from skipping the guest's own player.
- *Why:* the state repeats every 2 s and the player (Soloist especially) reports a seek late, so a guest that judged each state alone seeked again and again, or was pulled back by a stale anchor.

## A guest's pick

- Everyone controls: the picked song is sent to the host with its list (see One list for everyone), nothing starts locally. Host controls: refused with the status. An older host plays the song alone, as before.
- The host starts a guest's list (no album, artist or show to name) at the picked row and keeps it in order with the sorted session (`party_host_pick` -> `App::sorted_play`, run one song at a time as every list with no context, [Sorted play](sort-play.md)): Next, Previous and the end of a song go on in the guest's list, and its rows are named by `GetPartyTracks` (`sorted_learn_tracks`). A list with no context is sent to Soloist as a context named by the started song, with `skip_to` naming it too (`infra/spotify/player.rs:play_command`); it used to be named by the list's first song and skipped to by row. *Why (user: "Currently, it is stuck"):* Soloist resolves a context by its uri and not by the pages sent with it (issue #10), so a list named by its first song holds one song and no row 46. In a live party the host's log showed no stream after any of a guest's seven picks from rows 42 to 46 of a 51-song list; the room stood still and the guest picked again and again. The same start served the host's own Liked Songs, search and top-track rows. *Why the session:* the resolved context still holds only that one song, so left to the player the list would not go on. INFERRED from the log and issue #10, UNVERIFIED with a real Soloist.
- Nothing picks by itself: a pick is sent only by a user's start (`Action::PlayUris`, `PlayUrisInContext`, `PlayContext`, `PlayTrackInContext`, the window's sorted and mixed starts, Play now on a row); a guest's follow start, its drift seek, its Next and Previous (relayed as skips), its parked sorted or mixed session and its Smart DJ (it does not tick while the guest follows) never do. The bench checks half a minute of a room after a pick (`party_tests.rs`).
- The same pick again within 2 s is the same start, and for 12 s after a pick the host's own queue does not answer a track change with a corrective start (`party_host_pick`, `party_pick_settles`). *Why:* a song must not begin again at the host because a late report looked like a wrong one.

## Song files (`core/app/party_files.rs`)

*Why (the user):* "if one client wants to play a local file, it should then check the same way we check playlists with local files if the other user has the same local file as well."

- A song file never travels as a path: only as its tags, `spotify:local:<artist>:<album>:<title>:<seconds>`, the form a Spotify playlist holds it in (`party_entry_of`, from the music folder's list, or `party_playing_entry` from the playing song's tags).
- An untagged file has its file name (without folder or extension) for a title, as in Spotify playlists' local rows. *Why:* that is the only name another member's copy of the same untagged file can be matched by.
- Every member finds its own copy with the matcher the playlists' local rows use (`egui_ui/local_match.rs`, "Use local files" and "Play local songs" applied); the runtime hands it to the engine with `App::set_party_files` whenever the folder or the switches change.
- The host plays a file: its state names the tags; each guest plays its own copy (alone; the host's next state starts what follows) or, without one, is silent for the song and reads "You don't have '<title>' by <artist>. You're back with the next song." It never plays a Spotify song of the same name (it may be another recording).
- A guest picks or queues a file: it goes as its tags. The host plays its own copy; without one it skips the song for the room, goes on with the next Spotify song of the guest's list, and every member reads "The host doesn't have '<title>' by <artist>, so it was skipped" (`note`).
- The host's own mixed playlist (`mixed_playlist.rs`) is shared like any list: its song files are in `next` by their tags.
- While a song file plays at the host (its own or a guest's), Add to queue and Play next of a Spotify song, the host's own or a guest's (`QueueTracks`), go into the host's own queue (`queue_track`: `after_file`), not Soloist's queue, and the host's `next` is its own queue (`party_upcoming`), so every member's Queue tab shows them. When the file ends the queue router takes the head; under Soloist, which has no queue slot, it starts as an ordinary start of that song (`App::queue_start_on_soloist`, from `infra/queue/dispatch.rs:play_queued_spotify`), and the own queue's next is handed to the player after it. *Why (user):* "the queue should be synced for the party. Currently when a friend ... played a local file and I tried adding something to the queue ... it just straight up didn't work. Only when I started playing something then it got put into the queue." The song had gone to the paused Soloist's queue, which no Queue tab shows while a file plays, and the queue slot's path needs librespot ("Native streaming isn't connected").
- The host's log names the entry it found no file for (`[party] host has no file for a guest's song spotify:local:...`). The matcher is the playlists' one with tiers for two people's copies (a shared artist, an untagged file named "<artist> - <title>"), see [Local files](local-files.md), "Matching rules".
- Play now on a song file row of the host's list at a guest: the host plays it from where its list holds it (`party_jump_to` with its own file), not a second time alone.
- Not done: a guest's list that holds song files plays at the host without them (the host's mixed session needs the playlist's id, which is never sent); only a picked or queued file plays. A pick from the Local files page plays that one file at the host, not the rest of the page.
- Not done: Liked Songs cannot be picked as a whole list (its collection context is not sent); a song of it plays with the list the window shows.

## A guest's requests (`core/app/party_commands.rs`)

Everyone controls: every request goes to the host, nothing acts on the guest's own player. Host controls: refused with "The host controls playback", nothing is sent.

- Next, Previous: the host runs them through its own key chains (`Action::NextTrack` and so on), so its own queue, a mixed or a sorted list keep their order, the same as the host's own key. *Why a guest says `seen`:* two members pressing Next for one song skip one song. One member's quick presses all count; another member's skip for a song skipped a moment ago does not, nor one for a song that changed in the last 5 s (`party_plan::Skip`). The song is named the way the host shares it, a song file by its tags, also by a guest that has no copy and is silent (`ListState::heard`).
- Add to queue, Play next (one request for a whole selection): the songs go into the host's own queue (`party_host_queue`, at most 200 there; songs over that, or that the host's player refuses, are told to everyone in `note`), named once read (`GetPartyTracks` at the host). They stay in the host's queue like its own songs, also when the party ends.
- Shuffle and repeat buttons, keys and MPRIS: the guest asks for the host's state flipped or set (`set_shuffle`, `set_repeat`); the buttons show the host's.
- Play now on a row of the host's list at a guest: the host jumps there (`party_jump_to`: its own queue, a sorted list, or Spotify's queue); taking rows out is the host's alone.
- Smart DJ, "Play next" of a whole list (context switch): wait until the guest leaves ("... waits until you leave the party"). The guest's Smart DJ does not tick while it follows.
- Limits at the host (`party_plan::Limiter`): 10 requests per member in 5 s, seeks 30 apart; all guests together three times that. *Why:* a client that repeats a request must not keep the host's player busy, and a limit by name alone is passed by changing the name.

## Names and pictures

*Why (the user):* "Can we take the spotify account name + profile picture for the party?"

- The host puts its own `who` and `pic` and its guests' `pics` in every state (`party_profile.rs:party_share_profile`, also while it plays nothing). A guest sends one `hello` (action `hello`, its `pic`) once the host's state says `v` 2 and the room is Everyone controls; it goes again after joining again (`party_hello_again`). The host keeps the picture by the name the relay added (`from`), only for a name it lists as a guest, and drops it at `guest_left` unless another guest has that name.
- *Why a guest's picture only travels in Everyone controls:* the relay (`worker-relay/src/index.ts`, `handleMessage`) passes a guest's message to the host only in shared control and knows no other type; it is not changed. In Host controls only the host's name and picture travel and guests show initials; switching to Everyone controls makes every guest say hello at its next host state. A relay that also passed a `hello` in Host controls would remove that limit.
- *Why the pictures are separate from `members`:* a list of objects would break an older guest's read of the names.
- *Security:* an address from another member is untrusted. `party_plan::read_pic` takes only `https`, no login, no port, at most 300 characters, no control character or space, and a host that is `*.scdn.co`, `*.spotifycdn.com`, `*.fbcdn.net` or `platform-lookaside.fbsbx.com` (not `i.scdn.co.evil.example`); anything else is dropped. The same check runs when it is sent, when it is read, and again in the window's cover cache, which never follows a redirect. Names go through `party_plan::shareable_name` (control characters out, 32 characters, never equal to the account id) and `clean_text`.
- *Budget:* `to_wire` drops pictures before anything else when a state is too long (the last member's first, then the host's own), so names and the song list win.
- Where the account's name and picture come from: `App.user` (`UserInfo.display_name`, `image_url`), loaded by `GetUser` from `GET me`; no extra Spotify call.

## The room

- Members: the host's state names its guests (`members`, at most 8, cleaned), so every guest's page lists all of them (`party_take_members`; its own name once left out). Two guests may share a name: the host's list counts every join and takes one name out per leave, so a guest that joins again before its old connection's leave stays in it. A request made while a guest joins again is not kept: "Not sent: joining the party again".
- Connecting (`sync.rs:open_party_socket`) is a task of its own with 10 s for the relay to answer; the session starts at its `Connected`. *Why:* awaited on the pump, an unanswered connect held up every play and pause of the app, and the Cancel too.
- Silence: a guest that hears nothing for 15 s has lost its connection (`expects_more`). *Why:* a network that vanishes without a goodbye reports nothing to a socket that only reads. It counts only after a state whose `party` has `v`: such a host speaks every 2 s, also idle and paused, while an older one may be quiet. After joining again it counts from the host's next state on, so a host that is itself away costs one try. A host does not notice its own silent loss: nothing in the protocol answers it.
- A guest's broken connection (the socket task says `CONNECTION_LOST`): it joins again with its code and name, five tries after 2, 5, 10, 20 and 30 s, over a minute in all; the relay allows ten joins an hour from one address (it is back in only at the relay's `joined_room`; a refusal after the upgrade, such as a full room or the old connection still counting, is one failed try, `party_rejoining`), with its session and its put-aside queue kept (`party_connection_lost`, `rejoin_party`); after that the party ends for it and its own queue is back. *Why:* a network change must not end the party. A host's broken connection ends its party with "Start a new party to go on" (the relay never gives a code back); the relay closes the room for its guests.
- A host that plays nothing a guest can follow for 3 s: a guest still on the room's song pauses, once (`party_host_idle`).

## The player Spotify does not know (404)

A play can be answered "Requested entity was not found": Spotify does not know the device the command goes to, or ours it comes from (likely, not proven). `infra/spotify/player.rs:command` logs which of the two the cluster misses and registers this session again; `player_command_with_saved_device_retry` asks Soloist to announce itself and sends the command once more; after that the user reads "The player is not reachable right now. Press play again." This holds outside a party too.

## Logs

`[party]` lines: every start, skip and seek a player gets while a party runs, with the time since the last guest's pick (info), and the states sent and followed (debug).
