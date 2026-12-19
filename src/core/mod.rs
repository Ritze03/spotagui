// The `cfg_attr(not(feature = "tui"), allow(dead_code))` modules below are
// the core surface whose only callers today live in `tui/`, so a headless
// build counts much of them as dead. Allowed per module rather than per item:
// every tui-enabled CI leg still lints them in full (anything dead in *all*
// builds still warns there), and the shared action layer is what reclaims
// this surface for other frontends as the GUI substrate migration proceeds.
// `action` is allowed dead without `scripting` or without `tui`: until the
// handler conversion sub-PRs land, the scripting engine, the DJ tools and the
// TUI are its producers, so a leg missing either counts the un-adopted surface
// as dead. The `default` and `all-sources` legs still lint it in full.
#[cfg_attr(not(all(feature = "scripting", feature = "tui")), allow(dead_code))]
pub mod action;
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub mod app;
#[cfg(feature = "art-decode")]
pub mod art;
pub mod auth;
pub mod banner;
#[cfg_attr(not(any(feature = "tui", feature = "gui")), allow(dead_code))]
pub mod changelog;
#[cfg(feature = "art-decode")]
pub mod cover_theme;
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub mod driver;
pub mod first_run;
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub mod format;
pub mod geometry;
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub mod gui_layout;
// Headless builds still serialize the full table, including terminal-only formatters.
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub mod i18n;
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub mod input;
pub mod limits;
// Pure helpers for local-file playlist rows. Only the window (spotagui) calls them, and not
// every item (`find_match` is the one-off form of the index), so the allow stays in every build.
#[allow(dead_code)]
pub mod local_entry;
pub mod migrations;
pub mod mixed_plan;
pub mod onboarding;
pub mod pagination;
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub mod pane;
pub(crate) mod party_plan;
pub mod paths;
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub mod persisted_playback;
pub mod playlist_sync;
pub mod plugin_api;
pub mod queue;
pub mod queue_plan;
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub mod requirement;
// The window that calls `share_link` and `smart_order` arrives in a later change.
#[allow(dead_code)]
pub mod share_link;
pub mod skip_trace;
#[allow(dead_code)]
pub mod smart_order;
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub mod sort;
pub mod source;
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub mod state;
#[cfg(test)]
pub mod test_helpers;
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub mod theme;
#[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
pub mod track_details;
#[cfg(feature = "gui")]
pub mod update;
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub mod user_config;
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub mod visualizer_look;
