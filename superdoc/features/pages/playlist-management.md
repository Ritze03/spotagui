# Playlist management — rename, description, delete

Rename a playlist, edit its description, delete it (or remove a followed one from the library) from three places that share one menu and one set of dialogs (round 4, N15). Code: `src/egui_ui/pages/playlist_manage.rs` (`Item`, `items`, `context_menu`, `Dialogs`, `playlist_of`, `ask`), `pages/name_dialog.rs` (the text dialogs), `widgets/prefs.rs:Pill::Danger` (the red Delete pill).

## Where it is offered

- The **three-dot menu** of a playlist page (`collection.rs`, "More"): after "Add all to queue" come Rename, Edit description, Delete playlist, then Copy link.
- The **right-click menu of a playlist** in the Library (`card::tile`), the Home tiles that are library playlists, and the rows of the now column's Playlists tab (`now/rail.rs`): the same entries, with "Open image" kept where the tile has a cover (one merged menu, so it does not clash with `widgets::image_menu`).
- Home's made-for-you cards (`wide`) and cards that are not in the user's library have no such menu: `playlist_of` finds the playlist in the published library (or the open page) and returns nothing otherwise.

## What an entry is, by ownership

`playlist_manage::items(owned)`: an own playlist offers Rename, Edit description and Delete playlist; one the user only follows offers one entry, "Remove from library" (the same engine call, `Item::Leave`). *Why a new `LibraryView.owned` list:* `LibraryView.editable` is the engine's `playlist_is_editable` (owner **or** collaborative), and renaming a collaborative playlist someone else owns fails on Spotify; `owned` (filled in `catalogue.rs`) is the owner check alone.

## Dialogs

- **Rename** opens `NameDialog` prefilled with the name (Enter or Rename confirms; Escape or Cancel closes); an unchanged name sends nothing. It sends `Call::RenamePlaylist`, which changes the name alone.
- **Edit description** is the same dialog, prefilled with what Spotify holds. The engine keeps no description of a user's own playlist, so opening it sends `Call::ReadDescription` (`GET playlists/{id}`) and the dialog says "Reading the description" with no field and a dead Save until the answer comes (`link::Answer::Description` → `Dialogs::description_read`); a failed read says why and never offers a Save. *Why:* it used to open empty for every own playlist, and Save then wiped the real text. Saving an unchanged text sends nothing; a text the user empties is sent as empty (`Call::DescribePlaylist`, the description alone). What was read or saved is kept for the session (`Shared::description`) and shown under the page's title, which the engine's own view leaves blank.
- **Delete** asks first, in a small modal: "Delete <name>?" with Cancel and a red Delete. *Why:* it is the one action here that is hard to undo (Spotify keeps a deleted playlist for a while). **Enter does not confirm it** (a reflex Enter after opening the menu must not delete a playlist); Escape or Cancel closes it, only a click on Delete goes on. A followed playlist's dialog says "Remove <name> from your library?" with a Remove pill.
- Escape over a dialog closes the dialog only; `shell.rs:State::run` counts `Dialogs::is_open` as taking the Escape, so the page behind it is not also left.

## After a delete

Confirming sends `Call::DeletePlaylist` (Spotify's one call for both delete and leave). Nothing changes on screen until Spotify has done it; a refusal says "Could not remove <name>: ..." and the playlist, its page and the window's records of it stay. *Why:* the window used to forget the playlist at the click, so a failed delete looked done until the next start. On success `runtime/playlist_edits.rs:settle` drops the pin and the playlist from the engine's lists, asks for the list again, and the window forgets it everywhere:

- `pages::Pages::forget_playlist` → `nav.rs:History::forget_playlist`: (`link::Answer::Deleted`, taken by `Window::take_answers`) every history entry for that playlist is dropped and the open page steps back to the page before it (to Home when nothing is left); a page of another kind is untouched. Two equal steps (page and Library folders) left side by side become one. *Why:* Back must always change the page.
- `Publisher::forget_playlist`: the recents time, the mosaic and the page-cache snapshot of that playlist, and `Membership::forget`; `edit::forget_playlist` takes it out of the window's snapshot at once (Library tree, `editable`, `owned`, `played`, Home's shelf, the open page, `cached`), so nothing flashes before the engine's refreshed list arrives (and the offline demo behaves the same).

## Icons

The window has no pencil or bin glyph and icons are never drawn here: Rename uses `Icon::Lyrics`, Edit description `Icon::Prompt`, Delete and Remove `Icon::Close`, the closest existing glyphs. A real pair of glyphs would be added to `widgets/icons.rs` by the owner of the icon set.

## Tests

`playlist_manage.rs`: the entries of an own and of a followed playlist, a card's ownership lookup (`a_card_knows_whether_the_user_owns_it_and_what_the_open_page_says_about_it`), the description editor (nothing to type or save before the read or after a failed one, the real text, unchanged sends nothing, emptied sends empty), Enter does not confirm and Escape closes. `runtime/playlist_edits.rs`: a refused delete forgets nothing, a refused rename puts the old name back. `nav.rs`: forgetting a playlist drops its entries and the open page steps back. `edit.rs`: `a_forgotten_playlist_leaves_the_library_the_shelf_and_the_open_page`. `cache/recents.rs`: a forgotten playlist has no time. `shell.rs`: `escape_over_a_playlist_dialog_does_not_also_leave_the_page`.

## Not verified on the real engine

The window was only run against the offline echo; the requests are the ones the engine already made. Clearing a description relies on Spotify taking an empty text as "none".

## Related

[collection.md](collection.md), [library.md](library.md), [context-menu.md](context-menu.md), [playlist-editing.md](playlist-editing.md).
