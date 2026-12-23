# Small layout — the "MP3 player" window

Below a size threshold the window swaps its three-region layout for one column with two screens: the Player screen and the Content screen, which has a now-playing strip at the bottom (not the page area's top [strip](../pages/strip.md), which is drawn above the pages). Code: `src/egui_ui/layout.rs`, `bar/small.rs`, and the screen logic in `shell.rs`.

## How it works

- **Switch.** `layout::next(current, w, h)`: Normal becomes Small when `w < 680` or `h < 440` (`SMALL_BELOW_WIDTH/HEIGHT`); Small becomes Normal only when `w >= 704` and `h >= 464` (`NORMAL_FROM_WIDTH/HEIGHT`, 24 points above the entering sizes). Between the two, whichever layout is on stays. *Why:* the gap keeps dragging an edge across a threshold from flickering (comment in `layout.rs`). The smallest window is `MIN_WINDOW` = 320 x 400.
- **Who calls it.** `shell::State::follow_size` each frame, with `ctx.content_rect().size()`. While the fullscreen view is on, or on the first frame after it ends while the window still has the fullscreen size, the layout is held (*why:* the size the view gives the window says nothing about the size the layout is for, comment on `follow_size`). A window the compositor made fullscreen follows its size like any other: a small window put on the whole screen gets the normal layout. Going small lands on the Player screen and closes the sheets, the cheat sheet and the omnibox dropdown (`close_overlays`). The page and its history are kept while small, so growing back shows the same page.
- **Screens.** `shell::Screen::{Player, Content}`. Player: `bar::small::show` fills the window (the pages, strip and sheets are not drawn and the visualizer is unwatched). Content: the pages as usual with `bar::small::strip` in a bottom panel (`STRIP_HEIGHT` = 52). With no player to show yet (the boot screen, `pages_showing` false) only the content area draws.

## The Player screen (`bar/small.rs:show`, `player`, `plan`)

Top to bottom, in a column at most 480 wide: the Search pill and Browse button (40 high, 8 apart), the cover, the title/artists block with the heart after it, the progress bar (16), the transport (48 play, 38 others, spread to the full width), the volume row (44: speaker, slider, device button, fullscreen), a one-line engine notice, and the Queue | History list when room is left. It is built from the bar's own parts (`transport_row`, `scrubber`, `heart`, `volume_slider`, `devices::button`), so the controls cannot differ from [player-bar.md](player-bar.md); the list is `now::queue_and_history` with `always_remove` true (remove buttons always visible, as in the mock).

`plan(width, height, notice)` shares the height: controls are 233 points (`CONTROLS`), plus a 12 gap and 20 for a notice. The cover is at most 200 with the list under it; it shrinks to 120 (`COVER_BEFORE_LIST`) before the list (min 110, `LIST_MIN`) is dropped, then the cover takes the room up to the width, and below 56 (`COVER_MIN`) it is hidden. The controls always stay.

`notice_of(status)`: the engine's message, else its error (red); Soloist's offer/pairing cards are not shown here, they stay on the Content screen.

The Player screen's tab switch has Playlists, Queue and History (`bar/small.rs`); the old notice line is gone, notices appear as the toast (`toast.rs`).

## Moving between screens (`shell.rs`)

- **A page changing under the player.** `State::follow_page` (each frame, before the player is drawn): when the open page differs from the one the last frame had and the small layout shows the Player screen, the window goes to the Content screen. *Why:* navigation reaches the page history by several roads (a menu's "Go to album", a key, the mouse's back button, a restored page); a page opened behind the player left the window showing the player over a page nobody could see (round 4, N2). The Playlists tab's click no longer navigates in this layout at all: it plays (see [now-column](now-column.md)). Test: `a_page_opened_while_the_player_shows_takes_the_window_to_the_content_screen`.

- Search pill: `Cmd::FocusSearch` into `bar.asked`, which takes the Content screen and focuses the omnibox. Browse: `Pick::Browse` -> Content.
- Now-playing strip: a click on it (not on its buttons) -> `Pick::Player`, back to the player (`go_to_player` also closes overlays). Its play/pause and next stay at the right edge whatever the title's length and send `TogglePlayback` / `NextTrack`.
- Keys on the Player screen (`player_rule`): Lyrics, Visualizer, Party, HostParty, JoinParty, Home, Library, LikedSongs take the Content screen and then run; Cheat, Preferences, FocusFilter, GoForward and Search-while-fullscreen are swallowed; Escape/GoBack are swallowed unless the fullscreen view is on. Playback keys work everywhere.
- Keys on the Content screen: `d`, `q` and `h` go to the Player first (`State::run`), because the device button and the lists are there.
- Back out of Content: Escape on a page other than Home goes back one page; Escape on Home (nothing left to go back to) returns to the Player. A menu's "Go to artist/album" from the queue list opens the page and switches to Content (`open_asked`).

## Tests that pin it

`layout.rs`: thresholds, hysteresis, per-axis, the 704 x 464 exit. `bar/small.rs`: the cover/list plan at tall, shorter, short and very short windows, cover never over column or room, the notice line, `notice_of`. `shell.rs`: small draws transport but no tabs/search and normal does, going small closes sheets, growing back keeps page and history, Browse/Search/strip clicks, keys on the Player screen, Escape walking back, fullscreen from small and the layout held after it, a paused small window asks for no repaint, no visualizer watching.

## Known limits

Pages at 360 px: the Library's section chips shrink their padding to fit and its card grid is sized from the width read before the bar is drawn ([library.md](../pages/library.md)); a collection hero stacks its picture above the title under about 480 px ([collection.md](../pages/collection.md)); a context-menu submenu replaces its parent list in place with a "‹ Back" row ([context-menu.md](../pages/context-menu.md)).

Mini mode of the mock has no target beyond this layout (`keys.rs` header). The 480 column cap means a wide-but-short window shows a centred narrow column.

## Related

[player-bar.md](player-bar.md), [now-column.md](now-column.md), [keys.md](keys.md), [../pages/README.md](../pages/README.md), [../../architecture/overview.md](../../architecture/overview.md)
