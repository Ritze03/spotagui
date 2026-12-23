# Listening Party

A **Listening Party** keeps the playback of a host and one or more guests in sync, so everyone hears the same track at the same position. spotatui connects them through a small WebSocket relay.

Every participant needs a Spotify login, and Spotify in spotatui needs Premium. The party follows Spotify tracks and, in the desktop app, song files from your music folder (see below). While the host plays another source (a radio, Apple Music), the room stays open; a guest that still plays the party's song pauses after a few seconds.

## Opening the party menu

Press `Ctrl+p` (the `listening_party` key) in the terminal app. The desktop app has a **Listening party** page.

## Hosting

Press `1`, `h` or `Enter` to start a party. spotatui creates a room on the relay and shows a **6-character code**. Share it with your guests.

- Your track, position and play or pause state go to the guests every 2 seconds.
- `c` switches the control mode (below).
- `l` ends the party. `Esc` only closes the menu; the party keeps running.

## Joining

Press `2` or `j`, type the 6-character code, then your display name (up to 32 characters), and press `Enter`. Your playback then follows the host. When your position drifts by more than about 3 seconds, spotatui seeks once and then gives the seek a few seconds to take, with the network delay taken into account (a clock that is off by itself is not mistaken for delay). If the host skips ahead inside the song, you follow within about a second. A song that your player lists under another id than the host's is still the same song and is not started again. `l` leaves the party.

## Everyone hears the same list (desktop app)

The host is the hub: its player is the clock, and what plays next is the host's list for everyone. Every member's Queue tab shows the same songs under "Next from <list>, by <member>" ("by the host" when the host started it). A guest's own queue, shuffle and repeat are put aside while it is in the party and come back when it leaves, when the host ends the party, or when the connection is lost; nothing of the party's is saved as your own queue.

- A guest's pick in **Shared control** sends the whole list it was picked from (a playlist's songs, never its id), so the list plays on for everyone after it. The host's shuffle and repeat are the room's.
- Each guest's player gets the host's next songs too, so songs change at the same moment without a restart. When the host changes what comes next, only that one song is handed to each guest's player.
- Next and Previous of two members for the same song skip one song, not two.
- Adding to the queue, Play next, shuffle and repeat go to the host. Play now on a row of the Queue tab makes the host jump there.
- Smart DJ and "Play next" of a whole list wait until a guest leaves.

## Song files

A song from your music folder is shared by its tags only (artist, album, title and length), never by its path. An untagged file has its file name as its title, the way Spotify lists such a file in a playlist. Every member looks for the same song in its own music folder the way local songs of Spotify playlists are matched, and plays its own copy. A guest without it stays silent for that song and is told which song it is; when the host does not have a song a guest picked, it is skipped for everyone and everyone is told. "Use local files" and "Play local songs" stay your own settings.

## A broken connection

A guest whose connection breaks joins again by itself with the same code and name (five tries over about a minute). A connection that dies without a sign is noticed after 15 seconds of silence. A host cannot get its code back: it is told and starts a new party; its guests get their own queue back.

## Names and pictures

Your Spotify display name and profile picture are shared with the party: the desktop app joins under your display name (it has no name field then) and shows everyone's picture next to their name. A host's name is shown to its guests as well. Your account id (the login name) is never shared, so an account without a display name (or a profile that has not loaded yet) is asked for a name to join with. Only pictures served by Spotify's own image hosts (and the Facebook hosts Spotify uses for linked profiles) are shown; anything else a member sends is ignored. A guest's picture reaches the others only while the room is in **Shared control** (the relay passes nothing else from a guest); in **Host only** guests show their initials. Older versions ignore all of it.

## Control modes

| Mode | Behavior |
| --- | --- |
| **Host only** (default) | Only the host controls playback; guests follow. A guest's seek, Next and Previous are refused; pause stays its own: it holds, also when the host changes the song, until the guest presses play and goes on where the host is. |
| **Shared control** | The host accepts playback commands from guests: play, pause, next, previous, picking a track (with its list), seeking (progress bar, seek keys, a click on a lyric line, media keys) and, in the desktop app, the queue, shuffle and repeat. The guest's own player moves at once and the host tells everyone the new place. A guest in **Host only** mode who tries to seek or pick is told "The host controls playback" and nothing moves. |

## While a party runs

The playbar shows `Party: N listeners` (host) or `Party: following <host>` (guest), and a status message tells you when someone joins or leaves.

## Your own relay

The default relay is `wss://spotatui-party.spotatui.workers.dev/ws`. To use your own, set it in `config.yml`:

```yaml
behavior:
  relay_server_url: "wss://relay.example.com/ws"
```
