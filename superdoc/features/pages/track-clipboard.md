# Track list keys — Delete, copy, cut, paste

Keys on a list of tracks, next to Ctrl+A (round 4, N16). Code: `src/egui_ui/widgets/clip.rs` (the keys, the window's clipboard, the link parser), `pages/table.rs` (`Props.keys`, `delete_rows`, `keyed`), `now/lists.rs` (`keyed`, the Queue tab).

## Behaviour

| Key | Collection page (selected rows) | Queue tab (selected entries) |
| --- | --- | --- |
| Delete | own playlist: remove the rows; Liked Songs: unlike them (`Call::SetLiked`, never a toggle); elsewhere nothing | remove the entries (`remove_entries`) |
| Ctrl+C | copies the tracks | copies the tracks |
| Ctrl+X | copy, then remove where Delete would; on a list that cannot lose tracks it only copies | copy, then remove |
| Ctrl+V | own playlist only: inserts the copied tracks after the last selected row, at the end with no selection (`Call::AddTracksAt`) | nothing |

A removal is one request, and its toast ("Removed 3 songs from Late Shift") is Spotify's answer, not a promise made at the key press. *Why `SetLiked` and not the engine's toggle:* pressing Delete twice, or on a row whose heart is out of date, liked the song again.

Copy keeps the uris in the window and puts `https://open.spotify.com/track/<id>` links, one per line, on the system clipboard (`ctx.copy_text`), so they paste into any program.

**Paste text.** A paste (`Event::Paste`) is read as the window's own copy while the system clipboard still holds exactly the links the window put there; once anything else was copied since, the text is parsed (`clip::parse`) for `open.spotify.com/track/<id>` links (any scheme, any `intl-xx/` part, any `?si=` query) and `spotify:track:<id>` uris, in order. *Why:* a stale internal copy must never be pasted over something newer the user copied elsewhere; and the window's own copy is exact for tracks that have no link.

**Where it acts.** Like Ctrl+A, only for the list the pointer is over, and never while a text field has the keyboard, a popup is open or a modal dialog is up (`clip::pressed`). egui turns Ctrl+C, Ctrl+X and Ctrl+V into `Event::Copy`, `Event::Cut` and `Event::Paste` (there is no key event with them), so those events are what is read, and they are taken out of the input so nothing else acts on them.

**Insert.** `table.rs:keyed` gives the place right after the last selected row, or none for Spotify's own end ([playlist-editing](playlist-editing.md), "Rows are not places"); one `Call::AddTracksAt` carries all uris, split into requests of 100 with advancing places (`link.rs:add_requests`, tested). The window echoes the insert at once (`edit::optimistic`).

**Local songs.** Copy takes what a playlist holds for each row (`CollectionView::playlist_uri`, `TrackRow::playlist_uri`): a Spotify track's uri, a song file's `spotify:local:...` entry built from its tags, a local row of a Spotify playlist's own entry, never a `file://` uri. The system clipboard text is the track link, or the entry itself for a local song (`clip.rs:links_of`, one per line); a paste reads `spotify:local:...` words back too (`clip.rs:parse`; a malformed entry is dropped). So Ctrl+C / Ctrl+X on the [Local files](local-files.md) page or a local queue row copies the entries (Cut only copies there: it is no playlist, so Delete, Cut's removal and Paste do nothing), and a local row of an own playlist copies, cuts (one `Call::RemoveAt` request for a selection holding a local row, see [local-files](local-files.md)) and pastes like any other. Delete and Cut on local rows: the removal is one request with every position.

## The cheat sheet

`keys::ENTRIES` has five rows without binds (`Delete`, `Ctrl+C`, `Ctrl+X`, `Ctrl+V` in a list, as cheat-sheet text only, like the "Middle click" row) because the lists read the events themselves; see [keys.md](../shell/keys.md).

## Tests

`clip.rs`: link and uri parsing, the link text, `delete_copy_cut_and_paste_are_read_only_over_the_list`. `table.rs`: Delete per page kind and ownership (own playlist, other playlist, Liked, album), cut that only copies, paste position and ownership. `now/lists.rs`: Delete and cut on queue entries (`keyed`). `link.rs`: `add_requests` chunking.

## Related

[selection.md](../shell/selection.md), [track-table.md](track-table.md), [playlist-editing.md](playlist-editing.md).
