//! The live playtest: the scenarios of `tools/playtest.sh` against the user's own login, with no
//! window. A person starts it, or an agent with their yes for that run,
//! with `tools/playtest.sh --live` (see
//! `superdoc/architecture/playtest.md`). Requires the `playtest` cargo feature.

fn main() {
  std::process::exit(spotatui::run_playtest());
}
