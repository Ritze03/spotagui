# Terminology

Project-specific vocabulary. When the user uses a term defined here, use the same
meaning.

**If the user uses a non-standard term that is not defined here, ask what they mean by
it before acting on it.** Once its meaning is clear, add it to this file. Keep this
file up to date automatically: whenever the user introduces or clarifies a term, add or
amend the entry here.

**Keep every entry short: what the term is, and where to read more.** One or two
sentences, about 200 characters. Details, behaviour, option names, history and rationale
belong on the linked doc page. If that page doesn't exist and there is more to say, write
the page; don't grow the entry. When you amend an entry, trim it to this form instead of
appending. This file stays in context for the whole session.

## Terms

- **spotagui** — this fork's native egui window (`src/egui_ui/`, `src/runtime/egui.rs`, bin `spotagui`, feature `spotagui`). See `superdoc/architecture/overview.md`.
- **spotatui** — the upstream terminal Spotify client this repo forks; also names its terminal frontend and its config folders.
- **the engine** — everything outside the spotagui files: `App`, the driver, the IoEvent pump, Spotify and source code. Upstream-owned, documented in the `AGENTS.md` files.
- **snapshot / view** — `egui_ui/model.rs:Snapshot`, the window's per-frame read-only copy; each part is an `Arc` view struct (`PlaybackView`, `CollectionView`, ...) built by the Publisher.
- **Publisher** — `egui_ui/publish.rs:Publisher`, engine-side: turns changed `App` state into views and wakes the window.
- **Command** — `egui_ui/link.rs:Command`, what a window region asks for; routed by `Window::dispatch`, usually becoming an `Action` or `IoEvent` on the engine thread.
- **page** — one entry of the navigation history (`nav.rs:Page`): Home, Library, a collection, Lyrics, Visualizer or Party.
- **collection page** — a Playlist, Album, Artist, Podcast or Liked Songs page: a cover hero plus a track table, built from a `CollectionView`.
- **artist page** — the collection page of an artist: Popular top tracks plus discography shelves. See `superdoc/features/pages/artist.md`.
- **strip** — ambiguous: the content area's top strip (`pages/strip.rs`: back/forward, tabs) or the small layout's now-playing strip (`bar/small.rs`). Say which.
- **now column** — the left column (`now/`): big cover, title block, Queue | History tabs and lists. The user and Preferences call it the "sidebar".
- **player bar** — the bottom bar (`bar/`, 88 points high): now playing, transport and scrubber, volume and device.
- **small layout** — the "MP3 player" layout (`layout.rs:Form::Small`), one column with two screens: Player and Content (`shell.rs:Screen`).
- **search page** — `Page::Search(query)` (`pages/search.rs`): the full results of a query in tabs, opened from the omnibox. See `superdoc/features/pages/search.md`.
- **omnibox** — the search and command box (`pages/omni.rs`); a leading `>` lists commands.
- **mosaic** — the synthetic 2x2 cover of a playlist with no picture, from its first four track covers (`cache/mosaic.rs`).
- **backfill** — the paced background lookup of mosaic covers for image-less playlists (`cache/backfill.rs`).
- **page cache** — `cache::Pages`: one JSON snapshot per page on disk, shown stale at the next start until the engine republishes.
- **cover cache** — `cache::Covers`: cover bytes on disk (size-capped LRU) plus decoded textures in memory.
- **dynamic colour source** — which cover tints the window (`theme.rs:Source`: opened page, playing context, playing track), chosen by the `Colouring` setting.
- **Soloist** — Spotify's own player binary, an alternative to the built-in librespot engine (`behavior.playback_engine`); see `src/infra/soloist/AGENTS.md`.
- **own queue** — App::native_queue as the master copy of the queued tracks; Spotify/Soloist is handed only its head track (and a phone's added entries are imported to its end). See src/infra/queue/AGENTS.md.
- **party** — the engine's listening party (host or join with a code); the window only shows it (`pages/party.rs`).
- **host as hub** — in a party the host's player is the clock and decides; a guest's action is a request to the host. See `superdoc/features/pages/party-sync.md`.
- **provider** — the party member whose list plays for everyone ("Next from <list>, by <member>"). See `superdoc/features/pages/party-sync.md`.
- **short entries** — songs on the party wire: tracks as bare 22-character ids, song files as `spotify:local:` tags, never paths (`core/party_plan.rs:wire_uri`).
- **offline / demo mode** — `spotagui --offline`: the window with no engine and invented data (`offline.rs`, `demo.rs`). See `superdoc/architecture/building-and-testing.md`.
- **mixed session** — `core/app/mixed_playlist.rs`: a Spotify playlist with local entries played in order; Spotify's player keeps the context and spotagui inserts the files. See `superdoc/features/pages/local-files.md`.
- **sorted session** — `core/app/sorted_play.rs`: a list the window plays in its shown order (sorted, filtered, Liked, top tracks); the engine, not the player, decides each next song. See `superdoc/features/pages/sort-play.md`.
- **context switch** — a pending "play this playlist/album next": the playing track and own queue finish, then it starts (`core/app/context_switch.rs`). See `superdoc/features/pages/card-menu.md`.
- **Local files** — the one flat list of every song under the music folder (`behavior.local_music_path`), owned by `runtime/local_library.rs`; page `Page::LocalFiles`. See `superdoc/features/pages/local-files.md`.
- **local entry** — a song file as a Spotify playlist holds it, `spotify:local:<artist>:<album>:<title>:<seconds>`, built from its tags (`model.rs:playlist_uri_of`) and matched back to a file (`local_match.rs`). See `superdoc/features/pages/local-files.md`.
