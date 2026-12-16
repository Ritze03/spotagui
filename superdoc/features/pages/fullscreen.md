# Fullscreen — the ambient now-playing view

The Glow visualizer's scene over the whole window, the cover with title, artist and a thin progress bar at the bottom, a clock in the middle (it moves up and shrinks when the three-line lyric stack takes the middle), and a row of pills at the top right that fade away after 2.5 s of pointer rest. It is a mode of the window, not a page: the navigation history never sees it.

## How it works

- File: `src/egui_ui/pages/fullscreen.rs` (`Fullscreen`: `enter`, `leave`, `settle`, `show`, `clock_block`, `card`, `controls`; helpers `is_idle`, `clock_text`, `until_next_minute`, `CoverFade`). The shell owns the value (`State.fullscreen` in `src/egui_ui/shell.rs`) and draws it instead of the three regions while `is_on()`.
- Scene: it calls `visualizer::scene(..)` with `VizStyle::Glow` regardless of the setting, `area == host`, and a lyric font of `clamp(min(0.065 * height, 0.07 * width), 16, 64)`. So the audio feed, `VizSlot` watch flag and glow come from [visualizer](visualizer.md); the lyric stack and backdrop from [lyrics](lyrics.md). The view says the visualizer is watched while it draws, so the capture runs here too.
- Glow style: the view also passes the `glow_style` setting (`VizEnv.glow`), so Smooth, Reactive and Static apply here as on the page; Static does not watch the visualizer, so the capture closes and the view stops repainting for the glow (the clock minute and the pills still wake it). See [visualizer](visualizer.md#glow-styles).
- Smoothing: the view passes the same `viz_smoothing` setting as the Visualizer page into the shared `scene` (`VizEnv.smoothing`), so Preferences > Appearance > Visualizer > Visualizer smoothing applies here live; `the_fullscreen_view_follows_the_smoothing_setting` pins it (Off reaches the sound within three frames, High has hardly moved). In the Glow the effect is subtler than on the bars: the lights' intensity is `total^0.1` (the mock's curve), nearly flat, so smoothing shows mostly in the colour weights and the lights' drift speed.
- Window mode: `enter` asks the window for `ViewportCommand::Fullscreen(true)` unless it already is fullscreen (`was_fullscreen`); `leave` gives `Fullscreen(false)` back only when the view itself took the window there. `asked`/`settle` hold the last requested state until the window reports it, so a state the compositor has not applied yet is not mistaken for the window's own. If the window leaves fullscreen from outside (compositor, a window key) after having reported it, the view ends (the mock does the same on `fullscreenchange`).
- Layout shell: while fullscreen the window's size says nothing about which layout applies, so `shell.rs` remembers the pre-fullscreen size (`fullscreen_size`) and holds the layout (see [small-layout](../shell/small-layout.md)).
- Clock: `clock_text(now)` is `HH:MM` and the long date (`%A %-d %B`, the mock's en-GB form). The time is 140 px (at most 13% of the width) in the middle and glides over 0.9 s to 60 px (10% of the width) at 13% of the height when `stacked` (lyrics on and synced). *Why:* the stack takes the middle (module doc). The clock repaints once a minute: `request_repaint_after(until_next_minute(now) + 50 ms)`, not every frame.
- Injectable time: `Fullscreen::wall_now()` reads the local clock, but under `#[cfg(test)]` a test can pin `wall: Option<NaiveDateTime>`. *Why:* the minute wake-up must not depend on when the test runs (comment on the field).
- Card: 110 px cover with a shadow, title (27 px semibold) and artists (19 px) beside it, a 5 px progress bar from `view.position_now(at) / duration` in the track's highlight colour, centred, at most 640 px wide, 6% of the height above the bottom. A new cover fades in over the old in 0.8 s (`CoverFade`); the first cover of the view is there at once. The progress line is always visible (it no longer fades with the controls); the card moves up by the bar's height while the player bar is shown.
- Player bar: while the controls are shown (`controls_amount()` > 0) the shell draws the normal `bar::show` over the bottom of the scene in a foreground `Area` (`shell.rs:fullscreen_bar`: a dark fill under `palette.bar`, 24 points of rise and a fade with the controls' 0.5 s animation). It shows from the first frame and after any pointer movement, press or click, and goes `IDLE_SECS` after the pointer stops. It stays while the pointer is over it or the volume card above it (`FULLSCREEN_BAR_REACH` = 140), while any widget is being dragged (a slider, the cover), or while a popup is open (`Fullscreen::hold_controls`); when the hold ends the idle time starts over. Its buttons' commands (Lyrics, the fullscreen button) are run by `fullscreen_bar` since the view skips the normal drain. Keyboard shortcuts work throughout. *Why:* the user asked that the playback bar not be hidden in fullscreen and appear on hover; the always-visible progress line keeps the position readable while it is away. *Repaint:* a held bar schedules no wake-up (leaving it is a pointer move, which does), so a paused view with the bar hidden or held repaints only for the clock's minute tick.
- Idle: `IDLE_SECS = 2.5` after the last pointer move, press or click the pills and the pointer go away (`CursorIcon::None`, controls fade over 0.5 s). **Pointer left the window (K5):** once the pointer was seen inside and is gone (`Fullscreen.left`, set from `latest_pos` going `None`), `hidden(woke, now, left, hold)` is true in that very frame, so the fade-out starts at once with no wait; held controls still stay, and a pointer that was never seen (a fresh window) keeps the normal rule. The idle time while the pointer is inside is unchanged.
- **Bar colours (K4):** the player bar over the scene is drawn with `Theme.fullscreen`, the playing track's cover palette (`theme::Themer`'s own fader, so it eases like the others), whatever the Colouring source says; the Colorful / Subtle amount is applied as the setting says (`shell.rs`: `theme::subtle(&theme.fullscreen, subtle)`). The normal layout keeps following the setting. With no cover the palette is the neutral one.

## Using it

- Open with `a` or the command "Fullscreen view" ([omnibox](omnibox.md)); the shell enters it only while pages are showing (`Cmd::Fullscreen if pages`), closes the preferences sheet first, and the view runs over every region.
- Close: `a` again, Escape, the back key (`Cmd::GoBack`), the mouse's back button, or the "Close" pill. Back from the view only leaves it; forward does nothing. A page key (Lyrics, Visualizer, Home, Library, Liked Songs, Party and the party host/join commands) ends the view and then opens the page. Search focus, filter focus, queue/history tabs and devices do nothing while it is on (`shell.rs` `run`).
- Pills (top right): Clock and Lyrics toggle their parts (a highlight ring while on), Close leaves. The mock's "Fullscreen" pill has no job here: the view is the window's fullscreen already. The toggles reset to on each time the view is entered.
- No commands go to the engine from this view except through the shared keys (`Cmd`) the shell still runs.

## States

- Nothing playing: the scene and clock draw, no card.
- Paused and settled: the view asks for no repaint apart from the minute tick; a playing view repaints for the glow and stack.

## Invariants pinned by tests (`fullscreen.rs` `tests`, `shell.rs` `tests`)

`entering_takes_the_window_fullscreen_and_leaving_gives_it_back`, `a_window_that_was_fullscreen_stays_so_when_the_view_ends`, `entering_again_before_the_window_left_fullscreen_still_asks_and_leaves_it_again`, `the_controls_hide_after_the_mocks_idle_time_and_come_back_with_the_pointer`, `the_controls_hide_at_once_when_the_pointer_leaves_the_window_and_wait_while_it_is_inside`, `the_mouse_back_button_leaves_the_view`, `the_clock_reads_hours_and_minutes_with_the_long_date`, `the_clock_asks_to_be_redrawn_when_the_next_minute_begins`, `the_view_says_it_is_watched_while_it_draws`, `a_paused_settled_view_asks_for_no_repaint_but_the_clock_and_a_playing_one_does`, `the_first_cover_is_there_at_once_and_a_new_one_fades_in_over_it`, `the_controls_stay_while_the_player_bar_holds_them_and_the_idle_time_restarts_after`, `the_card_with_its_progress_line_is_drawn_while_the_controls_are_hidden`. In the shell: the fullscreen command toggles the mode, Escape leaves before anything else and does not go back, entering and leaving adds nothing to the history, back only leaves, a page key ends the view and opens the page.

## Known limits

- Always the Glow style; the Bars style has no fullscreen form.
- The clock uses the machine's local time and English weekday/month names.

## Related links

- `CoverFade::set` takes `snap` (`link::snapping`): a cover changed while the window was hidden replaces the old one with no fade. See [Track changes while the window is hidden](../shell/now-column.md#track-changes-while-the-window-is-hidden).

- [Visualizer](visualizer.md), [Lyrics](lyrics.md)
- [Small layout](../shell/small-layout.md), [Keys](../shell/keys.md), [Architecture overview](../../architecture/overview.md)
