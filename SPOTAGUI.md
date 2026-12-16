# spotagui

spotagui is a native window for Spotify, drawn with egui, running on spotatui's engine. It uses
spotatui's login and its config and state folders unchanged, and keeps its own settings in
`~/.config/spotagui/` and its own caches (pages, covers) in `~/.cache/spotagui/`, next to
spotatui's folders and never inside them. It takes the same single-instance lock as spotatui, so
only one of the two runs at a time.

## Install

With [ritz-get](https://github.com/Ritze03/ritz-get): `ritz-get install spotagui`. It clones this
repo, builds it and links `~/.local/bin/spotagui`; ask it for a shortcut to get a menu entry from
`spotagui.desktop`. Without ritz-get, from a clone of this repo:

```bash
./install.sh --install   # build from source, link ~/.local/bin/spotagui
./install.sh --remove    # remove the link (config and caches stay)
```

`install.sh` checks the build tools first (Rust via rustup, gcc, clang, and the ALSA, PipeWire and
OpenSSL development packages) and lists what is missing. It builds only the window, not the
console `spotatui`. The upstream `spotatui` installer, which downloads a prebuilt console
binary, is kept as `packaging/upstream-install.sh`.

## Build and run by hand

```bash
cargo build --release --no-default-features --features spotagui --bin spotagui
```

The feature `spotagui` carries `local-files`: the "Local files" list of music in a folder, set in Preferences.

The binary lands in `target/release/spotagui` (or in the `release/` folder of your
`CARGO_TARGET_DIR`). Put it on your `PATH`. To add it to the application list yourself, copy the
desktop entry into your applications folder:

```bash
install -Dm644 spotagui.desktop ~/.local/share/applications/spotagui.desktop
```

The window's app id is `spotagui`, which is what the entry's `StartupWMClass` matches.

**Icon.** The window shows the repository's `icon.png` (X11, Windows, macOS). On Wayland the
compositor takes the icon from the desktop entry, whose `Icon=spotagui` needs `icon.png` installed
as `spotagui` in an icon folder, for example
`install -Dm644 icon.png ~/.local/share/icons/hicolor/1024x1024/apps/spotagui.png`.

## Tests

```bash
cargo test --no-default-features --features spotagui,self-update
```

The test command carries `self-update` because two web-GUI tests inherited from upstream need that
feature. The built binary does not have it.

## Testing in a headless compositor

Never start the binary bare from a script or an agent: it opens a window with your real login and
starts the real player. How to run it safely (headless compositor, private folders, the
development flags) is in [superdoc/architecture/building-and-testing.md](superdoc/architecture/building-and-testing.md).
Measured startup, CPU and memory numbers are in [superdoc/architecture/performance.md](superdoc/architecture/performance.md).

## Keyboard shortcuts

Press `?` in the window for the help overlay; it lists every key.

## What is not there compared to Spotify

- Only line-synced lyrics move; plain-text lyrics are shown still, and episodes have no lyrics page.
- No multi-select and no drag reordering in track lists; sorting and filtering only see what is loaded.
- Home shelves hold six cards with no "show all"; search covers loaded items plus Spotify's top hits, with no "show more".
- Cards on Home and Library have no context menu; podcast pages have no Shuffle and no add-to-playlist.
- Only the page the engine holds (one album, artist, playlist or show) is live; other pages show their saved copy until reopened.
- The visualizer listens to the whole system's sound, not just spotagui, and only while it plays.
- No user-configurable key bindings and no remembered window position.
- Only Spotify: the local, Subsonic, radio, YouTube and Qobuz sources are not built into this window.

## Pulling upstream

```bash
git fetch upstream && git merge upstream/main
```

The fork's changes outside `src/egui_ui/` are kept small on purpose. The files that can conflict
are `Cargo.toml`, `Cargo.lock`, `src/lib.rs` and `src/runtime/` (including `src/runtime/egui.rs`,
which is the fork's own). `CLAUDE.md` also differs from upstream (the fork adds its docs block under
the one `@AGENTS.md` line), so it conflicts if upstream edits it. `src/tui/`, `src/gui/`, `gui/`
and `desktop/` are identical to upstream. At the last check upstream's main was already merged, so
the merge reported nothing to do ([superdoc/architecture/performance.md](superdoc/architecture/performance.md)).
After a merge, run the test command above.
