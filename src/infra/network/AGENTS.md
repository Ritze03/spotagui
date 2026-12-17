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
- **Auth gate**: `Network::event_bypasses_spotify_auth` lists events whose handlers
  never need a Spotify session.
- **Replay**: `Network::event_is_transport` lists events that drive whoever owns
  the sink. One held back by a rate-limit window is stamped with the
  `PlaybackOwner` at deferral time, dropped at the flush when the owner changed,
  and otherwise re-sent on the pump's channel so the routers see it.
  A new IoEvent must be classified against all four lists. One exception skips
  the hold: while the Soloist engine is the target, the transports it serves over
  its loopback WebSocket (`soloist_ws_transport`) go through at once.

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
  fetches once more after 1 s. A new refresh path that publishes playlists in two steps must use the same hooks.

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
`PartyConnection`); lifecycle logic lives in `src/infra/network/mod.rs`. Handlers
dispatch `StartParty` / `JoinParty` / `SetPartyControlMode` / `LeaveParty`;
`SyncPlayback` is fired by `App::on_tick` every 2s while hosting, not by a handler.

A guest follows the host's `SyncState` (every 2 s) with `start_playback_uris`; the start is
deduped per track for 6 s (`App::take_party_sync_start`, `core/app/party.rs:sync_start_due`)
because the same state repeats while a start settles. A guest's own pick (`Action::PlayUris`,
`PlayUrisInContext`, `PlayTrackInContext`) in Everyone controls with a fresh host state is sent
as `PlaybackAction::PlayTrack` (`App::relay_party_play_track`) and the host plays it; in Host
controls it is refused with a status (`App::party_guest_pick`). Why: a local start would be
overwritten by the next sync state. Soloist drops a play with an empty context uri, so a
uris-only play gets its first track as context uri (`infra/spotify/player.rs:play_command`).
Debug logs are prefixed `[party]` (`RUST_LOG=spotatui=debug`-style filter).
