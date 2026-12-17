# Content pages — index

The pages of spotagui's content area (`src/egui_ui/pages/`, plus the context menu in `src/egui_ui/menu/`): one page per capability. All of them read the published `Snapshot` views (`src/egui_ui/model.rs`), draw with `&Snapshot` and never touch the engine; what they want from it they return as `link.rs` `Command`s. Read [architecture overview](../../architecture/overview.md) first for the engine/UI seam, then only the page you need. The player bar, small layout, now column, preferences, caches, keys and onboarding are in [shell features](../shell/README.md); vocabulary is in [terminology](../../meta/TERMINOLOGY.md). The engine side (actions, network, audio) is upstream's: see the root [AGENTS.md](../../../AGENTS.md).

- [Home](home.md) — greeting, "Jump back in", made-for-you shelves, recent albums; the card widgets and grid math (`home.rs`, `card.rs`).
- [Library](library.md) — five sections, playlist folders, filter and sort, paging, new playlist (`library.rs`).
- [Local files](local-files.md) — the one flat list of every song in the music folder: scan, runtime-owned list, Library tile, page, what its songs never offer (`library.rs`, `local_library.rs`).
- [Collection page](collection.md) — playlist, album, artist, liked songs and show on one page: content selection (live, cached, empty), hero, action row, "More" menu, playlist picker (`collection.rs`).
- [Artist page](artist.md) — round header, Follow pill, Popular (5 or 10), discography shelves by type, Fans also like (`artist.rs`).
- [Track table](track-table.md) — columns per kind, number column, hover play slot, sorting and filtering, click gestures, the 360 px rules (`table.rs`).
- [Sorted play](sort-play.md) — a sorted or filtered list plays in exactly the shown order: why it drifted per sort key, the engine's sorted session (`core/app/sorted_play.rs`).
- [Playlist editing and queue](playlist-editing.md) — queue groups, faster track switch, reorder and insert in an own playlist, rename, membership marks (`link.rs:Call`, `edit.rs`, `cache/membership.rs`).
- [Playlist management](playlist-management.md) — rename, edit description, delete or remove from library from the three-dot menu and the right-click menu of playlists, the delete confirmation, cache cleanup (`playlist_manage.rs`).
- [Track list keys](track-clipboard.md) — Delete, Ctrl+C / X / V on selected tracks of playlists, Liked Songs and the Queue tab (`widgets/clip.rs`).
- [Track info](track-info.md) — the Track info dialog: everything Spotify says about a track, built from the engine's details (`pages/track_info.rs`).
- [Context menu](context-menu.md) — entries per row kind and place, what each sends, what is left out and why (`menu/`).
- [Omnibox](omnibox.md) — search (library plus Spotify) and the `>` command mode (`omni.rs`).
- [Search page](search.md) — the full results of a query in tabs (All, Songs, Artists, Albums, Playlists, Podcasts), opened from the omnibox (`search.rs`).
- [Strip](strip.md) — back/forward, tabs, help and gear, sync dot (`strip.rs`).
- [Lyrics](lyrics.md) — synced lyrics, timing, layout, backdrop, the sync menu (`lyrics/`).
- [Visualizer](visualizer.md) — bars and glow, the audio feed, probe flag (`visualizer/`, `viz.rs`).
- [Party](party.md) — listening party start, join and room (`party.rs`).
- [Party sync](party-sync.md) — how a host and its guests stay on the same song (`core/app/party.rs`, the messages, the fallbacks).
- [Fullscreen](fullscreen.md) — the ambient now-playing view, its clock and idle rules (`fullscreen.rs`).

## Shared rules of the content area

- `src/egui_ui/pages/mod.rs` is the dispatcher: `State::open` / `back` / `forward` / `arrive` push the history, fade the page in once (0.22 s), send `Command::Restore` for a collection's saved snapshot and `Command::act(Action::Open(..))`, and refresh Home and Library at most once a minute (`Command::Load`). `Pick::{Open, Play}` is how cards report clicks.
- Pages scroll in a `scroll` area with 20 px side insets (`SIDE`); every grid is nested vertical/horizontal boxes, never hand-placed positions.
- A page's saved snapshot is shown stale until the engine answers (`Snapshot.stale`, `Snapshot.cached`); the [strip](strip.md)'s dot says so.
- [card-menu.md](card-menu.md) — the right-click menu of cover cards: play, shuffle, save/follow, copy link, move a playlist to a folder.
- [library-ordering.md](library-ordering.md) — Custom order and dragging playlists and folders into place.
