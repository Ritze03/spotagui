@AGENTS.md

<!-- superdoc:start v4 -->
## Docs: read before you touch, update after you change

spotagui's own docs (the egui window, `src/egui_ui/`) are in `superdoc/`; the engine's docs are the
root `AGENTS.md` and the per-folder `AGENTS.md` files, not `superdoc/`.

Full discipline — what to read, when to update, how to record the *why* — lives in the
always-loaded `superdoc/claude-instructions/documentation.md` below; this is a pointer, not
a restatement.

Reference docs — plain links, read the one relevant to your task on demand:

- **[superdoc/architecture/overview.md](superdoc/architecture/overview.md)** — codebase
  navigation map (module map, data flow, "where to look for X"). **Start here to navigate
  the code.**
- Engine seam rules — [superdoc/architecture/engine-seam-rules.md](superdoc/architecture/engine-seam-rules.md)
- Building, testing and running safely — [superdoc/architecture/building-and-testing.md](superdoc/architecture/building-and-testing.md)
- **Changed playback, the queue, skips or the now-playing display? Run `tools/playtest.sh`** — how an
  agent runs it (muted, in a headless sway if available; `--live` only after the user's yes):
  [superdoc/architecture/playtest.md](superdoc/architecture/playtest.md#running-it-from-an-agent-session)
- Per-feature behaviour — [pages](superdoc/features/pages/README.md) (home, library, collection,
  artist, track table, ...) and [shell](superdoc/features/shell/README.md)
- [superdoc/README.md](superdoc/README.md) — the docs table of contents. Engine topics live in
  the `AGENTS.md` files, not in superdoc.

## Always in context (force-loaded, mandatory)

`@` is reserved for the must-always-know set. Everything above is a plain link: an
optional, on-demand read.

- **Terminology** — @superdoc/meta/TERMINOLOGY.md — project vocabulary; use these meanings,
  ask before acting on an undefined term, and keep it current.
- **Documentation discipline** — @superdoc/claude-instructions/documentation.md — read
  before you touch, update after you change, record design rationale (the *why*).
- **Version policy** — @superdoc/claude-instructions/documentation-version-policy.md — how
  this project bumps doc/version markers.

Path base: `CLAUDE.md` uses repo-root-relative paths (`@superdoc/...` and the link targets
above); links *inside* docs are docs-relative. Precedence: `CLAUDE.md` is authoritative for
rules, docs are the reference — reconcile to `CLAUDE.md` on conflict. `@`-budget:
force-load a file only if its absence would let the agent do the wrong thing on *any*
task.
<!-- superdoc:end -->
