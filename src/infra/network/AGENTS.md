### The IoEvent pump: source routing, three lanes, an auth gate

`runtime/pump.rs::start_tokio` drains IoEvents serially. The structural gates, all
worth knowing before adding an event:

- **Source routing**: non-Spotify playback is routed by URI scheme *before* the
  Spotify handler, in this order: the Apple Music router (`applemusic:`; while
  Music owns playback it also takes the transports) → `route_queue_event` → `route_local_event`
  (`file:`) → `route_subsonic_event` (`subsonic:`) → `route_qobuz_event`
  (`qobuz:`) → `route_radio_event` (`radio:`) → `route_youtube_event`
  (`youtube:`) → `Network::handle_network_event`.
  This is what keeps `infra/network/` Spotify-only.
- **Claim gate**: before the routers, `start_playback_has_taker` drops a
  `StartPlayback` whose URI scheme (`core::queue::queue_item_source`) names no
  compiled-in source and that no Spotify session can take. The routers'
  foreign-start teardown arms therefore only run for a real source-to-source
  handoff.
- **Service lane**: `Network::runs_on_service_lane` lists events that run on a
  detached task so slow, source-agnostic work cannot head-of-line-block the serial
  pump. The service lane's `Network` is built with **no Spotify login**
  (`Network::new(None, ..)`) and must not touch `Network` state. A service-lane
  handler that needs Spotify (the Spotify lyrics) calls only the free funnel
  `requests::spotify_api_request_json_for`, which applies the shared rate window
  and the deadline, and falls back when that call fails.
- **Spotify lane**: `Network::runs_on_spotify_lane` lists slow Spotify work (the
  DJ crawl, the DJ tool calls) that runs in order on one worker beside the pump,
  with a `Network` from `spotify_lane_network` (the pump's client, limits,
  fallback cache and rate gate, taken per event). In a rate-limit window the
  pump holds a gated lane event (`DjIndexLibrary`) back before the hand-off, so
  one flusher keeps the order; `DjToolCall` bypasses the gate and fails at once
  with the wait, inside its caller's 45 s timeout. Never a transport event, never one that writes `Network` state the pump
  reads (the login, the search limits). A detached task (the playlist sort and
  search walks) is the other way off the pump; it needs a staleness check of its
  own before it writes `App`.
- **Read lanes** (window only, `App::reads_beside_pump`): `Network::is_player_read` (the playback
  poll, the queue read) and `is_page_read` (lists and lookups) leave the pump for three workers: the
  poll, the queue read, the lists. They keep their order behind the actions dispatched before them.
  *Why:* "queue management has to work flawlessly with no delays": a Pause, a file start or a push
  waited for whatever read was in flight, and the next Spotify song was audible before a local row.
  A read an action crossed is not written (`core/app/reads.rs`: a guard, not an order, because a
  lane has none against the pump); a poll still counts when it names the song Soloist reports.
  The librespot poll stays on the pump (it shares `native_idle_recovery` with the starts). A new
  event that only reads belongs in one of the two lists, and if it writes what an action also
  writes, it needs the same guard.
- **Superseded starts** (window only): a `StartPlayback` with a context or uris is not sent when a
  newer one already waits behind it (`App::start_is_superseded`). The shuffle request after a start
  runs beside the pump and is taken as applied.
- **Auth gate**: `Network::event_bypasses_spotify_auth` lists events whose handlers
  never need a Spotify session.
- **Replay**: `Network::event_is_transport` lists events that drive whoever owns
  the sink. One held back by a rate-limit window is stamped with the
  `PlaybackOwner` at deferral time, dropped at the flush when the owner changed,
  and otherwise re-sent on the pump's channel so the routers see it.
  A new IoEvent must be classified against all four lists. One exception skips
  the hold: while the Soloist engine is the target, the transports it serves over
  its loopback WebSocket (`soloist_ws_transport`) go through at once. Most of them never reach the
  pump at all (`core/app/soloist_press.rs`); a new event a pressed pause or Next must not overtake
  belongs in `PumpWait::of`.

### On-demand track information and library order

- `GetTrackDetails(uri)` and `GetTrackFeatures(uris, generation)` start on the pump behind the
  auth gate and hand the work to a detached task (`track_info.rs`), like `GetAudioAnalysis`. They
  write `App` only through generation-checked setters (`set_track_features` ignores a run that
  `cancel_track_features` or a newer `request_track_features` replaced). A features run has
  up to 6 requests in flight (`FEATURES_IN_FLIGHT`, the first track alone, starts 60 ms apart), no
  new start while a rate-limit window is open, and one retry after a window; nothing else paces it.
- `GET tracks/{id}/details` (our own path, `infra/spotify/details.rs`) is one extended-metadata read
  for the track and one for its album, as raw protobuf (the parsed `Track`/`Album` lose the date
  precision). `GET audio-features/{id}` is an UNVERIFIED probe of Spotify's internal
  `audio-attributes/v1/audio-features`; the first "not there" answer switches it off for the session
  (`audio_features_available`).
- Added-at / added-by of playlist rows are recorded in `fetch_playlist_tracks_page` (the one funnel
  every page read goes through) into `App.track_info`, by raw playlist position. The same record
  carries `local_uri` for a local-file row (`spotify:local:...`): its typed track has a null `id`,
  so `TrackInfo.uri` stays `None` (consumers read `Some(uri)` as a playable Spotify track) and the
  router's `local_track` hands the uri through the track's `href`. Each page read replaces what
  earlier reads recorded for its positions and for everything past `total`
  (`record_playlist_page_meta`), because an edit moves rows and a stale uri would address the wrong
  one. Read it with `App::playlist_item_local_uri[_for_row]`; the pure uri build/parse/match is
  `core/local_entry.rs`.
- `AddTrackToPlaylist` with a `spotify:local:` uri has its own arm in `handle_network_event`
  (`add_local_track_to_playlist`): `ids::track_id` cannot read it and the add used to be dropped
  silently. It posts the uri as it is; the user confirmed in the real app that the service accepts adds and
  removals of local entries, and a refusal still goes through `handle_error` like any failed add.
- `MoveLibraryItem(item, before, into_folder)` and `CreateLibraryFolder(name)` edit the rootlist
  (`PUT me/playlists/order`, `POST me/playlists/folders`); both fetch `GetPlaylists` afterwards, a
  failed move too. Addressing is by identity (`spotify:playlist:..`, `spotify:folder:<group id>`);
  `resolve_library_move` in `infra/spotify/playlists.rs` turns it into raw indices. The MOV
  `to_index` is the gap in the list BEFORE the move, as for playlist items (verified for playlists,
  UNVERIFIED for the rootlist).
  `App::playlists_settled()` (`core/app/library_settle.rs`) tells a frontend that draws the playlists when the data is
  in between: page one of a refresh is published and the refresh has not finished, or a move was
  dispatched and no refresh that began after its answer has finished (20 s limit). The hooks:
  `get_current_user_playlists` reads `library_moves_answered()` before its request and calls
  `begin_playlist_refresh` at page one (`playlist_refresh_failed` if page one fails);
  `finish_playlists_fetch` calls `finish_playlist_refresh` after the final publish or the pagination
  error (a superseded generation does nothing); `move_library_item` calls
  `note_library_move_answered` before it dispatches the refetch, and the auth gate calls
  `note_library_move_dropped`. When the fetched rootlist lacks an accepted move, the final publish
  fetches once more after 1 s. A new refresh path that publishes playlists in two steps must use the same hooks,
  and lays `App::keep_own_edits` over every list it publishes (a rename or deletion the window made
  after the request began). Page one replaces only an empty list.

### The deep search of a window's results page

- `GetSearchPage { query, kind, offset, generation }` (additive; starts on the pump behind the auth
  gate, runs as a detached task, `search_page.rs`) asks `GET search` for one `type` with a page-sized
  `limit` (30) and an `offset`, and writes `App` only through `set_search_page` / `fail_search_page`
  (`core/app/search_page.rs`), which drop an answer of an older generation or one that does not
  start at the list's length. It leaves `get_search_results` and `SearchResult` (the omnibox's and
  the other frontends' 10-per-kind search) alone. UNVERIFIED against the live service: the router
  clamps `limit` at 50 (`infra/spotify/search.rs`), but only 10 has been seen answered.

### Listening Party / sync

`src/infra/network/sync.rs` is pure WebSocket transport (`SyncMessage`,
`PartyConnection`). `open_party_socket` never blocks the pump: one task connects (10 s), writes,
reads and tells a guest when the host went silent (15 s), and `Connected` starts the session; lifecycle logic lives in `src/infra/network/mod.rs`. Handlers
dispatch `StartParty` / `JoinParty` / `SetPartyControlMode` / `LeaveParty`;
`SyncPlayback` is fired by `App::on_tick` every 2s while hosting, not by a handler.

A guest follows the host's `SyncState` through `core/app/party.rs:follow_track` (which song is the
host's, one start, 3 tries) and starts at the host's place (`App::party_start`, picked up by
`start_playback` through `party_start_for`). Its own queue, shuffle and repeat are parked meanwhile
and never saved over (`party_park`). What newer versions send beyond the old fields is the optional
`party` object (`sync.rs:PartyInfo`), parsed leniently; a uri an older version must ignore must fail
`ids::playable_id` (an empty string passes it, so an idle host sends `NO_SONG`). Everything in it
comes from other people: bound it. The whole design with its reasons:
`superdoc/features/pages/party-sync.md`. The room is tested over a loopback relay in
`party_tests.rs`; never connect a test to the real one. Debug logs are prefixed `[party]`.
A guest's pick goes out as `IoEvent::PartyPick` (`party_send_pick` reads a playlist's songs so its
id never leaves), and `GetPartyTracks` reads the names of the host's next songs; both run on the
pump behind the auth gate (a party needs Spotify), on no lane and are no transport. The host's list
(`next`, `from`, `by`) is built by `core/app/party_list.rs`; the pure rules (what goes on the wire,
the 100-song window, a guest's one-song queue correction) are `core/party_plan.rs`.
Names and pictures (`core/app/party_profile.rs`): the host's state carries `who`, `pic` and `pics`
(parallel to `members`), a guest's `hello` its `pic`; every address goes through
`party_plan::read_pic` (https, Spotify image hosts only, 300 characters) and `to_wire` drops
pictures first when a state is too long. The relay passes a guest's message only in Everyone controls.
Guests' other requests (queue, shuffle, repeat, skips with the song they saw) are
`PlaybackAction::{QueueTracks, SetShuffle, SetRepeat}` and are answered in
`core/app/party_commands.rs`; a host runs a guest's skip through its own `Action` chain, and limits
each member's requests.

Seeking (`core/app/party.rs`, `core/app/seek.rs`): a guest's drift (> 3 s) is corrected by
`follow_seek` through `App::party_seek_player`, which records the seek like a user's (progress,
`last_api_seek`, the native clock) and then does not repeat it for 5 s while the host is still where
the correction put it; a host that moved elsewhere is followed at once. `Network::seek` under Soloist
also moves the link's position anchor (`SoloistLink::note_seek`): until Soloist reports the new place
its old anchor would put the position back, for the host's own bar and for the state it publishes.
In Everyone controls a guest's seek (`App::note_party_seek`, called where the throttle lets a seek
out, and by the media-key arms through `party_seek_gate`) is sent as `PlaybackAction::Seek` and also
moves the guest's own player; host states older than it are ignored until one agrees
(`PartyFollowState::own`). A host that gets a `Seek` runs `App::party_host_seek` (past the end is the
next track) and publishes at once; a host's own seeks are published once the seeking pauses
(`party_seek_sync_due`, `on_tick`). In Host controls `App::refuse_host_controls_guest` refuses with
the status. Clock skew is removed by subtracting the smallest `now - timestamp` seen in the party
(`PartyFollowState::transit_ms`). Why: the 2 s state repeats while a seek settles and players report
late, so judging each state alone made a guest seek again and again, or be sent back by a state from
before its own seek.
