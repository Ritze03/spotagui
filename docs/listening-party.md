# Listening Party

A **Listening Party** keeps the playback of a host and one or more guests in sync, so everyone hears the same track at the same position. spotatui connects them through a small WebSocket relay.

Every participant needs a Spotify login, and Spotify in spotatui needs Premium. The party follows Spotify tracks only: while the host plays another source, the room stays open but the guests get nothing new.

## Opening the party menu

Press `Ctrl+p` (the `listening_party` key) in the terminal app. The desktop app has a **Listening party** page.

## Hosting

Press `1`, `h` or `Enter` to start a party. spotatui creates a room on the relay and shows a **6-character code**. Share it with your guests.

- Your track, position and play or pause state go to the guests every 2 seconds.
- `c` switches the control mode (below).
- `l` ends the party. `Esc` only closes the menu; the party keeps running.

## Joining

Press `2` or `j`, type the 6-character code, then your display name (up to 32 characters), and press `Enter`. Your playback then follows the host. When your position drifts by more than about 3 seconds, spotatui seeks once and then gives the seek a few seconds to take, with the network delay taken into account (a clock that is off by itself is not mistaken for delay). If the host skips ahead inside the song, you follow within about a second. A song that your player lists under another id than the host's is still the same song and is not started again. `l` leaves the party.

## Control modes

| Mode | Behavior |
| --- | --- |
| **Host only** (default) | Only the host controls playback; guests follow. |
| **Shared control** | The host accepts playback commands from guests: play, pause, next, previous, picking a track and seeking (progress bar, seek keys, a click on a lyric line, media keys). The guest's own player moves at once and the host tells everyone the new place. A guest in **Host only** mode who tries to seek or pick is told "The host controls playback" and nothing moves. |

## While a party runs

The playbar shows `Party: N listeners` (host) or `Party: following <host>` (guest), and a status message tells you when someone joins or leaves.

## Your own relay

The default relay is `wss://spotatui-party.spotatui.workers.dev/ws`. To use your own, set it in `config.yml`:

```yaml
behavior:
  relay_server_url: "wss://relay.example.com/ws"
```
