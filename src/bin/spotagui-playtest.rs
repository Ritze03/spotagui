//! The live playtest: the scenarios of `tools/playtest.sh` against the user's own login, with no
//! window. Only a person starts it, with `tools/playtest.sh --live` (see
//! `superdoc/architecture/playtest.md`). Requires the `playtest` cargo feature.

fn main() {
  std::process::exit(spotatui::run_playtest());
}
