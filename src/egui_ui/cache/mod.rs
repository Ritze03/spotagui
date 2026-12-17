//! spotagui's caches: cover bytes and decoded cover textures ([`Covers`]), and one JSON
//! snapshot per page ([`Pages`]). Everything takes its folder as an argument; [`Services::open`]
//! wires them to the folders from `dirs` and the sizes from the settings.

mod backfill;
mod covers;
mod disk;
pub mod djorders;
mod download;
pub mod features;
pub mod folder_art;
pub mod folder_mosaic;
mod local_art;
mod membership;
mod mosaic;
mod pages;
mod recents;
mod textures;

use super::dirs::Dirs;
use super::settings::Settings;
use eframe::egui;
use std::sync::Arc;

#[cfg(test)]
pub use backfill::EVERY as BACKFILL_EVERY;
pub use backfill::{Backfill, Outcome};
pub use download::{largest_url, save_unique};
#[allow(unused_imports)]
pub(crate) use local_art::PREFIX as LOCAL_COVER_PREFIX;
pub use membership::{of as membership_of, share_membership, Mark, Membership};
#[cfg(test)]
pub use mosaic::key as mosaic_key;
#[cfg(test)]
pub use mosaic::sources as mosaic_sources;
pub use mosaic::{has_picture, pick, pick_partial, Mosaics};
pub use pages::{PageKey, Pages};
pub use recents::Recents;
pub use textures::{Covers, Size};

/// A tiny stable hash (FNV-1a, 64 bit) for file names and keys. `std::hash` is not stable
/// across Rust versions and `sha2` is not in the `spotagui` feature set.
// ponytail: a cache key needs no cryptographic hash; a collision only shows the wrong cover.
pub(super) fn fnv1a(bytes: &[u8]) -> u64 {
  bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
    (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
  })
}

const MB: u64 = 1024 * 1024;

/// What the window and the engine share.
#[derive(Clone)]
pub struct Services {
  pub covers: Covers,
  pub pages: Arc<Pages>,
}

impl Services {
  /// Cover loading and page writing both start at once; the folder scans run on their own
  /// threads, so nothing here waits for the disk beyond creating the folders.
  /// `with_covers` is false for the first-frame probe, which must not fetch anything.
  pub fn open(
    dirs: Option<&Dirs>,
    settings: &Settings,
    ctx: &egui::Context,
    with_covers: bool,
  ) -> Services {
    let Some(dirs) = dirs else {
      return Services {
        covers: Covers::off(),
        pages: Arc::new(Pages::disabled()),
      };
    };
    if let Err(e) = dirs.create() {
      log::warn!("[cache] {e:#}");
    }
    let pages = Pages::open(
      dirs.cache.join("pages"),
      settings.page_cache_mb * MB,
      pages::DEBOUNCE,
    );
    let covers = if with_covers {
      let disk = Arc::new(disk::DiskLru::new(
        dirs.cache.join("covers"),
        settings.cover_cache_mb * MB,
      ));
      let scanned = Arc::clone(&disk);
      let _ = std::thread::Builder::new()
        .name("spotagui-cover-scan".into())
        .spawn(move || scanned.scan());
      Covers::start(
        ctx.clone(),
        covers::Fetcher::new(disk),
        (settings.texture_cache_mb * MB) as usize,
      )
    } else {
      Covers::off()
    };
    Services {
      covers,
      pages: Arc::new(pages),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_hash_is_the_published_fnv1a_64() {
    assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
    assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
  }
}
