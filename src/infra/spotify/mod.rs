//! Spotify through the official client's internal API, over a librespot session.

mod browse;
mod cast;
mod catalog;
pub mod credentials;
mod details;
pub(crate) mod json;
mod lan;
mod library;
mod listening;
#[cfg(test)]
mod live_tests;
pub mod lyrics;
mod metadata;
pub(crate) mod player;
mod playlists;
mod router;
mod search;
pub mod session;
mod zeroconf;

pub use details::audio_features_available;
pub use router::route;
