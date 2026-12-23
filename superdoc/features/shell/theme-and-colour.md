# Theme and colour — palettes from covers

The window's colours come from cover art. `src/egui_ui/theme.rs` extracts a palette from a cover, decides which cover colours the window and the open page take, and fades between palettes; `style.rs` holds the neutral palette, the fonts and the shared frames.

## How it works

- **Per frame** (`mod.rs:Window::ui`): `Themer::frame(ctx, covers, Sources, now)` -> `Theme { app, page, track, resolved, amount }`. `Sources` = the mode (`settings.colouring`) plus three cover URLs: `opened` (the open album/artist/playlist page's cover, `Page::cover_url`; Home and Library have none), `context` (`playback.context_image_url`, the playing playlist or album) and `track` (the playing item's cover).
- **The rule** (`theme::choose(mode, opened, context, track) -> (app Source, page Source option)`; `decide` applies it to palettes). A source with no palette is neutral.

| Mode (`Colouring`) | Window (`app`) | Open page (`page`) |
| --- | --- | --- |
| `PlaylistFirst` (default) | opened page, else playing context, else track | the app's |
| `PlaylistAndTrack` | track | the opened page's own |
| `Track` | track | the app's |
| `Off` | neutral | the app's |

- **Who draws with what.** `shell::show` draws the bar, left column and chrome with `theme.app`; the content area with `theme.page`, painting the page's own gradient over the content when `page != app`, ending short of the bar's gradient bottom as in the mock. `theme.track` (the playing track's palette whatever the mode but Off, not faded) is what the lyrics page, visualizer and fullscreen view use for their backdrops. The shell also writes `highlight_text` and `accent` into egui's link and selection colours when they move, because popups take the context style.
- **Palette from a cover** (`Covers::palette(url)`, see [cover-cache.md](cover-cache.md)): a worker fetches the cover, resizes it to 72 x 72 (`SAMPLE`), and `palette_of` = `derive(extract(rgba))`. Results are cached by URL (64 at most, `PALETTE_CAP`). `Themer` keeps each source's previous palette while the next is extracted (`Held`), so a new track does not flash neutral. The hold ends after `widgets::PATIENCE` = 2 s, or at once when the cover failed: then the colours are the neutral ones of the placeholder. *Why:* another song's colours must not stay beside a new title for as long as its cover cannot load; a palette that comes later still fades in.
- **`extract`** (the mock's `extractPalette`): pixels with alpha >= 128; skip saturation < 0.18, lightness < 0.08 or > 0.92; 12 hue bins of 30 degrees keeping the most saturated pixel per bin; most frequent bins first, hues at least 45 degrees apart (`MIN_HUE_GAP`), the rest appended. A cover with no colour gives one grey: dark (0.08) for a light cover, light (0.92) for a dark one.
- **`derive`** (the mock's `derive`): colours clamped to lightness 0.4 to 0.72; the window gradient from dim versions of colours 1 and 0 (lightness 0.17 and 0.11); highlight at 0.6, raised until 5:1 against the top; text tones raised by `legible` to `MIN_TEXT_CONTRAST` = 4.5 on the lightest surface they sit on; `on_accent` is black or white by contrast.
- **Fades** (`Themer::fade`): 0.6 s for navigation (`NAVIGATION_FADE`: the mode, the opened page's cover URL or its palette changed), 2 s for playback (`PLAYBACK_FADE`: a new track or context), eased like CSS `ease`; the first cover palette ever shown snaps instead of fading from neutral. The window repaints only while a fade runs. *Why* a late page palette counts as navigation: the palette arrives a frame or more after the page opens (comment on `Nav`).

## The amount: Colorful or Subtle (`settings.rs:ColourAmount`, `theme.rs:subtle`)

A second setting next to the colour source (round 4, N11), saved as `colour_amount`, default Subtle (a file without the key reads Subtle, a file that says `colorful` keeps it), set in Preferences > Appearance > Colours ("Colour amount", `Command::ColourAmount`). **Colorful** is the full recolour: the window and every page as above, and the Lyrics page too (it no longer tones the surround). **Subtle** is the toned-down recolour the Lyrics page used to have to itself, on every page: `subtle(palette, weight)` moves the palette's surfaces (window gradient, header, cards) toward the cover's gradient under the Lyrics page's black veil (`Tone::of_lyrics`), keeping the accent, text and glyph colours; `shell::show` applies it to `theme.app` and `theme.page` each by their own palette, with `weight` eased over `AMOUNT_FADE` = 0.35 s when the setting changes. On the Lyrics page under Subtle the backdrop-mean tone below still applies on top. `Theme.amount` is set by `Themer::frame` from `Sources.amount`. *Why per palette:* a playlist page's palette differs from the app's, so toning the page with the app's tone would repaint it with the wrong colours. Tests: `subtle_tones_any_palettes_surfaces_down_by_its_weight_and_keeps_accent_and_legibility`, the settings and Preferences tests.

## The Lyrics page tones the surround (`theme.rs`: `Tone`, `Surround`, `choose_surround`) (`theme.rs`: `Tone`, `Surround`, `choose_surround`)

Only under the Subtle amount (under Colorful the Lyrics page is recoloured like the others). While the Lyrics tab is the visible page (pages showing, not the small layout's player screen, not fullscreen) and the playing track has a palette, the surfaces round it take the lyrics backdrop's own dark tone, so the window reads as one dark surface. `shell::show` asks `Surround::frame` each frame and draws everything with `Tone::apply(theme.app)` and `Tone::apply(theme.page)`; the lyrics page itself still gets the unchanged `theme.track`.

- **Rule.** `choose_surround(app, lyrics_visible, has_backdrop)` is one more source (`Source::Lyrics`) on top of `choose`: Lyrics when visible and a backdrop exists, else the source `choose` gave. Colouring Off or a cover-less track has no backdrop, so nothing changes there.
- **Where the tone comes from.** Once the page's blurred backdrop image exists, `Tone::of_backdrop(mean)`: the image's *mean colour* under the page's veil (`LYRICS_VEIL`: alpha 0xa6 for the strip, 0xb3 for the cards, 0xcc for the bar and header), so a bright cover gives the lighter surround its backdrop really shows and a dark one an almost black. The mean is computed once per cover on the worker that makes the backdrop (`textures::mean_colour`, stored with it; `Covers::backdrop_mean(url)` is a lookup, never a job), not per frame, and it is the image's overall mean, not the drifting visible part. Until it is there (the first frames of a cover), `Tone::of_lyrics(track)`, the palette's tone: the track palette's `window_top`, `window_bottom`, `header`, `card_left`, `card_right` under the same black veil the page lays over its backdrop (`backdrop::Look::LYRICS`: alpha 0xa6 at the top, 0xb3 in the middle, 0xcc at the bottom), so a green cover gives an almost black with a faint green tint, a red one a faint red. Only these surfaces change: the accent, highlight, text, hairline and bars colours stay the app palette's (looked at in screenshots: the accent does not glare on the dark surround, so it is not toned down), and `assert_legible` holds on the result.
- **Fade.** When the mean arrives while on Lyrics the target moves from the palette tone to the mean tone with the 2 s playback fade, then settles. The same `Fader` (now generic over `Blend`) that fades the palettes: 0.6 s (`NAVIGATION_FADE`) when entering or leaving Lyrics, 2 s (`PLAYBACK_FADE`) when the track changes while on it, with a `weight` that is 1 on Lyrics and 0 elsewhere. Leaving keeps the tone's colours and only lets go of the weight, so they do not move on the way out; the first entry fades only the weight. `Fader::shown` returns the target itself once the time is up, so the fade ends exactly (leaving restores the previous palette bit for bit) and the window asks for no frame after it (`Surround::frame` requests a repaint only while `running`).
- **Visualizer.** Not toned: the Bars page sits on the app gradient (no clash) and the Glow page's scrim is the lighter `Look::GLOW`; looked at in screenshots, the surround does not clash there.
- **Known limit.** The mean is of the whole backdrop image, so a cover that is bright on one side while the page shows the other differs a little from the surround; the drift is not chased. The surround is one tone, not a per-edge gradient.

## style.rs

- Fonts embedded from `assets/fonts` (Inter Regular, Medium, SemiBold, Bold, Instrument Serif), each family leading with its own font and keeping egui's as fallback; `regular/medium/semibold/bold/serif(size)` return the `FontId`.
- `install(ctx)`: dark theme, base visuals from `Palette::NEUTRAL`, text styles, item spacing (8, 6). `Palette` holds every colour the regions use; regions take it as a parameter and own no colour literal. `NEUTRAL` follows the mock's neutral palette.
- Frames: `bar_frame`, `side_frame` (16/16/18/0), `small_frame` (16/16/12/12), `content_frame` (16 above). Helpers: `mix`, `over`, `gradient`, `contrast_ratio`.

## The page gradient reaches the top edge (`shell.rs:page_gradient_area`)

The content panel's frame has a 16 px margin; the page gradient used to fill only inside it, so
the window's top strip showed another tone (visible in "Track + Playlist"). The gradient now fills
the panel rect expanded by the margin. Test:
`the_pages_gradient_reaches_the_window_top_edge_over_the_frames_margin`.

An artist page, and an artist as the playing context, tint the dynamic colour from the artist picture (`mod.rs` opened/context cover sources).

## Tests that pin it

`theme.rs`: grey covers give a grey palette with readable text; bright yellow stays readable; every hue at every lightness is legible on every surface (`assert_legible`); transparent pixels do not count; every mode picks the right palette for every combination of inputs; Playlist first order; the default mode; fades start and end exactly and move steadily; the ease matches CSS; the first palette snaps; a late page palette fades with the navigation length but a new track does not; the neutral palette equals the mock's; the surround: the Lyrics source only while visible with a backdrop, the surfaces become the dark tint with the accent unchanged and legible text, a brighter palette gives a brighter tone, the backdrop's mean under the veil is the tone and a brighter cover gives a brighter one, the palette tone is used until the mean arrives and then fades to it and settles, the fade in and out ends exactly and asks for no repaint afterwards, a new track fades with the playback length and settles, no backdrop changes nothing. `style.rs`: the quiet tone stays dimmer than the secondary one, every font family leads with its own embedded font.

A playback fade (`PLAYBACK_FADE`, the `Themer` and the `Surround`) has length zero when the track change happened while the window was hidden, however late the palette arrives; navigation fades are unchanged. See [Track changes while the window is hidden](now-column.md#track-changes-while-the-window-is-hidden).

## Related

[preferences.md](preferences.md) (the colouring dropdown and its status line), [cover-cache.md](cover-cache.md), [settings-and-remembered-state.md](settings-and-remembered-state.md), [widgets.md](widgets.md), [../pages/README.md](../pages/README.md)
