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

- A host that plays nothing a guest can follow sends the song `-` (`NO_SONG`). *Why:* guests know it is still there (their picks go to it, not to their own player) and the relay does not close the room. *Why not an empty string:* an older guest takes that for a track id.
- Older versions: they ignore the object, and a state without it is followed as they always were.
- The relay (`worker-relay/`) is not changed for any of this.

## Following the host's song (`follow_track`)

- What plays here is the player's own report (`App::party_now`: Soloist's push, librespot, then the poll).
- It is the host's song when the uri is equal, or title and length (within 2 s) are, or it is the uri the player went to when our start took. *Why:* Spotify relinks songs, and the poll can stay on the old one for seconds; comparing uris alone restarted the song at 0 every 6-8 s.
- Not the host's song: one start, repeated after 6 s when it did not take, at most 3 times per host song.
- A player that ran on into another song while the host stays is given 5 s, then brought back (`RUN_ON_GRACE`). *Why:* two players never end a song at the same moment.
- The start begins at the host's place, paused when the host is, with shuffle and repeat off (`App::party_start`, `party_start_for`; `seek_to` and `initially_paused` in the play command, `LoadRequestOptions` for librespot). UNVERIFIED whether Soloist honours both; when it does not, the drift correction seeks once.
- The age of a state is its time on the network (smallest clock difference seen in the party taken out) plus the time it waited here for the engine (`received`, stamped by the socket task).

## A guest's own queue, shuffle and repeat

Put aside while it follows (`party_park`) and given back on every way out (`party_unpark`, called by `set_party_session`): leaving, the host ending, a lost connection. What is saved to disk meanwhile is the guest's own queue and shuffle, so closing the app inside a party loses nothing. *Why:* an armed queue started its own songs at the host's song changes, and the guest's shuffle mixed the host's songs.

## Seeking

- Host seeks: guests follow within about a second. The host publishes a state once the seeking pauses (250 ms quiet, at most 1 s of steps), not one per step of a held key or drag. A guest seeks once, then waits 5 s for it to take; if it still did not, it tries again. A later, different jump by the host is followed at once.
- Everyone controls: a guest's seek (bar, seek keys, lyric click, MPRIS SetPosition and Seek, Windows media keys) is sent as `PlaybackAction::Seek` and also moves the guest's own player and bar at once; host states from before the seek are ignored until one agrees with it. A seek past the end is the host's next track. The host seeks (`party_host_seek`) and publishes immediately.
- Host controls: a guest's seek is refused with the status "The host controls playback"; nothing moves.
- *Why:* the state repeats every 2 s and the player (Soloist especially) reports a seek late, so a guest that judged each state alone seeked again and again, or was pulled back by a stale anchor.

## A guest's pick

- Everyone controls: the picked song is sent to the host, nothing starts locally. Host controls: refused with the status.
- The same pick again within 2 s is the same start, and for 12 s after a pick the host's own queue does not answer a track change with a corrective start (`party_host_pick`, `party_pick_settles`). *Why:* a song must not begin again at the host because a late report looked like a wrong one.

## The player Spotify does not know (404)

A play can be answered "Requested entity was not found": Spotify does not know the device the command goes to, or ours it comes from (likely, not proven). `infra/spotify/player.rs:command` logs which of the two the cluster misses and registers this session again; `player_command_with_saved_device_retry` asks Soloist to announce itself and sends the command once more; after that the user reads "The player is not reachable right now. Press play again." This holds outside a party too.

## Logs

`[party]` lines: every start, skip and seek a player gets while a party runs, with the time since the last guest's pick (info), and the states sent and followed (debug).
