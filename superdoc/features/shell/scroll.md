# Wheel scroll ownership

`src/egui_ui/scroll.rs`, called once a frame from `shell::show` before anything draws.

egui smooths a mouse-wheel notch over several frames: the notch goes into a pool that drains into `InputState::smooth_scroll_delta`, and whichever scroll area the pointer is over when a share is released takes it. So a notch given in one list, followed by a move of the pointer onto another list, kept scrolling the other one (round 4, N3: "scrolling on one view and then moving the mouse to another scrollable area causes the other area to scroll").

## The rule

- A wheel event belongs to the *region* the pointer was in when it arrived: the left column, the content area, or a layer above the panels (a menu, the Preferences modal): `scroll::region_of(x, left_edge, over_panels)`. In the small layout there is no left column.
- While the pointer is in another region, the delta egui releases is zeroed (`ctx.input_mut(|i| i.smooth_scroll_delta = ZERO)`): the leftover is dropped, not handed on. The first refused frame (another region, or outside the window) kills that scroll: `Gate.dead` stays set, so every later frame of it is refused too, even back in the owner region. A new wheel event starts a new scroll with the region it arrives in (allowed, `dead` cleared); a frame with no scrolling forgets owner and `dead` (`Gate::allow`, the pure part).
- *Why dead and not "resume at home":* a scroll that resumes after the pointer wandered off and came back moves the list at a moment the user did not ask for (owner report: "when i go back, the scrolling continues on the first scrolled pane").
- *Why drop, not follow the original area:* that area is no longer under the pointer; a scroll that moves something the user is not looking at is worse than one that stops a few frames early. *Why zero the delta and not empty the pool:* the pool is egui's private state (`WheelState` is not reachable), and it drains harmlessly into nothing.
- Granularity is the region, not the individual `ScrollArea`: two scroll areas inside the content area (a page and a list in a card) still share a notch. Not needed for the reported case, which was the column against the content area.

## Page keys and row alignment (round 4, K1 and K3)

Code: `src/egui_ui/pagescroll.rs`. The wheel gate above is untouched; these ride beside it.

- **PageUp / PageDown / Home / End** scroll the area under the pointer: the content page (and the Library's grid) when the pointer is right of the page's left edge or outside the window, or a list of the left column (Queue / History / Playlists) when the pointer is over it. A page key moves `PAGE_FRACTION` = 90 % of the viewport, Home and End go to the ends, all animated by one exponential glide (`RATE`). `take_keys` runs once a frame before the pages draw, consumes the key only when no text field has the keyboard, no menu is open and no modal sits over the window (the guard of `widgets::clip::pressed`), and leaves a request that the owning area picks up (`owns_key`, `after`). No keys were bound to these before (`keys.rs` lists them in the cheat sheet without a `Bind`). A request no area owned is dropped at the next frame (`take_keys` clears it first), so it never moves a list the pointer reaches later. With Preferences open the keys are the sheet's, wherever the pointer is (`take_sheet_keys`, called by the sheet just before it draws; under a modal layer `after` takes any request).
- *Why an offset tween and not `scroll_with_delta`:* the table is virtualised inside the page's scroll area, so the page offset is the only truth; egui 0.37 has no offset setter after `show`, so a tween stores its offset and the next frame hands it to `ScrollArea::vertical_scroll_offset` (`pre`). Wheel input, the scroll bar or a click cancel a running glide.
- **Row grid.** A notch is 108 points (two rows), so wheel steps land on whole rows, but the clamped bottom has a remainder and every later step up kept it, cutting every row. An area with a grid (`Spec.grid`: row height and phase) settles onto it once it has been still for 0.18 s: `snap` takes the boundary in the direction of travel, and never moves the very top or the very bottom off (the last row stays fully reachable). Page keys land on the grid too. The track table's grid is read from the table itself (`note_table` in `table::show`, `page_grid`): aligned means the first visible row starts exactly under the sticky header. The now column's lists use their row height from 0. The Library's card grid and pages without a table have no grid (they only take the keys).
- The Lyrics page scrolls its own line list, not a `ScrollArea`, so it takes the keys itself: `pagescroll::take_move_for(ctx, area)` hands it the pending key (unless the pointer is left of or above the page, where the left column's lists own it) and `key_target` gives the same 90 % target; `lyrics::State::page_to` then pauses following exactly like a wheel turn (the "resume following" chip appears) and glides there when the lines are synced (a jump when they are plain). Test: `a_page_key_moves_the_view_nine_tenths_of_a_page_and_pauses_following_like_the_wheel`.

## Tests

`scroll.rs`: a scroll belongs to the region it started in, a new notch starts a new scroll in its region, an idle frame forgets the owner, a refused scroll stays refused on return (also after leaving the window) until a fresh notch or the end of the scroll, the regions split at the column's edge and a layer above is its own.

`pagescroll.rs`: one step up from a clamped bottom lands on a row boundary, an aligned offset stays aligned, the top and the bottom stay reachable; a grid with a phase; a page key is 90 % of the view and lands on the grid, Home and End; the guard (typing, menu, modal); which area owns a key; the table-aware grid.

## Related

[now-column.md](now-column.md), [preferences.md](preferences.md) (the "Scroll speed" row sets the notch size, `style::sync_scroll`), [../../architecture/overview.md](../../architecture/overview.md)
