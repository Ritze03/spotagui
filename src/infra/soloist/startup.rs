//! The Soloist engine's bring-up: the session gate, the binary, the key, then the supervisor.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Mutex;

use super::{auth, supervisor, Notice};
use crate::core::app::{App, PlaybackOwner};
use crate::core::user_config::{BehaviorConfig, StartupBehavior};
use crate::infra::spotify::session::{self, Unavailable};

/// The pause between two looks for the Spotify session: the session's own.
const SPOTIFY_RETRY: Duration = Duration::from_secs(30);

/// Counts the bring-ups: one that waits for the network ends when a newer one began.
static BRING_UP: AtomicU64 = AtomicU64::new(0);

pub(crate) struct SoloistStart {
  pub soloist_path: Option<String>,
  pub device_name: String,
  pub quality: u8,
  pub normalize: bool,
  pub initial_volume: u8,
  pub startup_behavior: Option<StartupBehavior>,
  pub startup_shuffle: bool,
}

impl SoloistStart {
  pub(crate) fn from_behavior(
    behavior: &BehaviorConfig,
    initial_volume: u8,
    startup_behavior: Option<StartupBehavior>,
    startup_shuffle: bool,
  ) -> Self {
    Self {
      soloist_path: behavior.soloist_path.clone(),
      device_name: behavior.streaming_device_name.clone(),
      quality: behavior.soloist_audio_quality.enumeration(),
      normalize: behavior.normalize_volume,
      initial_volume,
      startup_behavior,
      startup_shuffle,
    }
  }
}

/// Stop a running Soloist, then start the engine the settings name, with the saved key.
pub(crate) async fn apply_engine(app: Arc<Mutex<App>>) {
  if !supervisor::stop_for_restart(Duration::from_secs(5)).await {
    log::warn!("soloist: the old engine did not stop; not switching");
    return;
  }
  let start = app.lock().await.apply_playback_engine();
  if let Some(start) = start {
    deferred_soloist_startup(app, start);
  }
}

/// Whether the session comes back by itself, so a wait for it makes sense.
fn may_return(unavailable: Unavailable) -> bool {
  matches!(unavailable, Unavailable::Offline | Unavailable::TimedOut)
}

/// Waits until Spotify can be reached. `Ok(true)` when the start had to wait for it, `Err(true)`
/// when there is nothing to wait for (no login), `Err(false)` when Soloist is no longer wanted.
///
/// Why: the session was asked once, so a spotagui started before the network was up never started
/// Soloist in that run, and said nothing.
async fn spotify_answers(app: &Arc<Mutex<App>>) -> Result<bool, bool> {
  let mine = BRING_UP.fetch_add(1, Ordering::SeqCst) + 1;
  let mut waited = false;
  loop {
    let unavailable = match session::current().await {
      Ok(_) => return Ok(waited),
      Err(unavailable) => unavailable,
    };
    log::info!("soloist: not started: {}", unavailable.message());
    if !may_return(unavailable) {
      return Err(true);
    }
    if !std::mem::replace(&mut waited, true) {
      app.lock().await.soloist_notice(Notice::Offline);
    }
    tokio::time::sleep(SPOTIFY_RETRY).await;
    let wanted = {
      let app = app.lock().await;
      app.soloist_engine_selected() && app.user_config.behavior.enable_streaming
    };
    if !wanted || BRING_UP.load(Ordering::SeqCst) != mine || supervisor::stopping() {
      return Err(false);
    }
  }
}

/// Soloist gave up while Spotify cannot be reached, which may be why it did: one more try when the
/// session is back. Does nothing when the session is fine.
pub(super) fn start_when_spotify_returns(app: Arc<Mutex<App>>) {
  tokio::spawn(async move {
    if !matches!(spotify_answers(&app).await, Ok(true)) {
      return;
    }
    let start = app.lock().await.soloist_asked_start();
    if let Some(start) = start {
      deferred_soloist_startup(app, start);
    }
  });
}

/// Runs after the first frame, like librespot's deferred start.
pub(crate) fn deferred_soloist_startup(app: Arc<Mutex<App>>, mut start: SoloistStart) {
  tokio::spawn(async move {
    match spotify_answers(&app).await {
      Ok(false) => {}
      Ok(true) => {
        // Something else may play by now: the startup's play or pause is not meant for it.
        let owner = app.lock().await.playback_owner();
        if !matches!(owner, PlaybackOwner::Spotify | PlaybackOwner::None) {
          start.startup_behavior = None;
        }
      }
      Err(gives_up) => {
        if gives_up {
          app.lock().await.soloist_failed(None);
        }
        return;
      }
    }
    let Some(path) = start.soloist_path else {
      app.lock().await.soloist_failed(Some(Notice::PathUnset));
      return;
    };
    let Some(key) = auth::current_key() else {
      let file = crate::core::paths::soloist_credentials_path().unwrap_or_default();
      app
        .lock()
        .await
        .soloist_failed(Some(Notice::KeyMissing(file)));
      return;
    };
    let (Some(data_dir), Some(cache_dir)) = (
      crate::core::paths::soloist_data_dir(),
      crate::core::paths::soloist_cache_dir(),
    ) else {
      app
        .lock()
        .await
        .soloist_failed(Some(Notice::StartFailed("no state directory".to_string())));
      return;
    };
    supervisor::start(
      app,
      supervisor::Config {
        path: path.into(),
        device_name: start.device_name,
        key,
        data_dir,
        cache_dir,
        quality: start.quality,
        normalize: start.normalize,
        initial_volume: start.initial_volume,
        startup_behavior: start.startup_behavior,
        startup_shuffle: start.startup_shuffle,
      },
    );
  });
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn only_a_missing_network_is_waited_for() {
    assert!(may_return(Unavailable::Offline));
    assert!(may_return(Unavailable::TimedOut));
    assert!(!may_return(Unavailable::NoLogin));
    assert!(!may_return(Unavailable::NotPremium));
  }
}
