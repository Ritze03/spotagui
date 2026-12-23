//! The two on-demand per-track fetches a window asks for: the details of one track
//! (`IoEvent::GetTrackDetails`) and the sound features of many (`IoEvent::GetTrackFeatures`).
//! Both run as detached tasks beside the pump (like the audio analysis) and write only through
//! `App`'s generation-checked setters.

use crate::core::app::{App, FeatureEntry, PlaylistItemMeta};
use crate::core::smart_order::TrackFeatures;
use crate::core::track_details::{
  features_from_analysis, merge_audio_features, AudioStatus, AudioSummary, TrackDetails,
};
use crate::infra::network::requests::{
  is_not_found_error, shared_rate_gate, spotify_api_request_json_for,
};
use reqwest::Method;
use rspotify::prelude::Id;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, Semaphore};
use tokio::task::JoinSet;

/// Requests of one features run in flight at once. Why 6: an analysis answer is hundreds of
/// kilobytes, so one request alone is bound by the round trip and the download, not by the
/// service; six overlap those waits (about five times the speed of one at a time) while a run
/// still makes only about ten requests a second at the most, well inside what the shared rate
/// window has absorbed, and the HTTP/2 session multiplexes them over its one connection.
const FEATURES_IN_FLIGHT: usize = 6;
/// Pause between two starts, so six slots do not open in the same instant.
const FEATURES_STAGGER: Duration = Duration::from_millis(60);
/// Longest wait for a rate-limit window inside a run; a longer one ends the track as failed.
const FEATURES_MAX_RATE_WAIT: Duration = Duration::from_secs(30);

/// What the numbers of one track came to.
#[derive(Debug)]
pub(crate) enum FeatureFetch {
  Found(TrackFeatures, &'static str),
  /// Spotify has no analysis for the track.
  Missing,
  Failed,
}

fn track_id(uri: &str) -> Option<&str> {
  uri
    .strip_prefix("spotify:track:")
    .filter(|id| !id.is_empty())
}

/// Reads whether the audio-features endpoint is worth asking (it is switched off for the session
/// after Spotify said it is not there).
fn audio_features_worth_asking() -> bool {
  #[cfg(feature = "spotify-session")]
  return crate::infra::spotify::audio_features_available();
  #[cfg(not(feature = "spotify-session"))]
  false
}

/// The features of one track: an audio-features answer when the endpoint exists (UNVERIFIED, see
/// `infra/spotify/details.rs:audio_features`), completed from the audio analysis' `track` block
/// when the answer lacks tempo, key, mode or loudness.
pub(crate) async fn fetch_features(id: &str) -> FeatureFetch {
  let mut features = TrackFeatures::default();
  let mut source = "audio-analysis";
  if audio_features_worth_asking() {
    if let Ok(answer) =
      spotify_api_request_json_for(Method::GET, &format!("audio-features/{id}"), &[], None).await
    {
      merge_audio_features(&mut features, &answer);
      if features.energy.is_some() {
        source = "audio-features";
      }
    }
  }
  let complete = features.tempo.is_some()
    && features.key.is_some()
    && features.mode.is_some()
    && features.loudness.is_some();
  if !complete {
    match spotify_api_request_json_for(Method::GET, &format!("audio-analysis/{id}"), &[], None)
      .await
    {
      Ok(analysis) => {
        if let Some(from_analysis) = features_from_analysis(&analysis) {
          features.tempo = features.tempo.or(from_analysis.tempo);
          features.key = features.key.or(from_analysis.key);
          features.mode = features.mode.or(from_analysis.mode);
          features.loudness = features.loudness.or(from_analysis.loudness);
          features.time_signature = features.time_signature.or(from_analysis.time_signature);
        }
      }
      Err(e) if is_not_found_error(&e) => {
        return if features.is_usable() {
          FeatureFetch::Found(features, source)
        } else {
          FeatureFetch::Missing
        };
      }
      Err(e) => {
        log::debug!("audio analysis for {id} failed: {e:#}");
        return if features.is_usable() {
          FeatureFetch::Found(features, source)
        } else {
          FeatureFetch::Failed
        };
      }
    }
  }
  if features.is_usable() {
    FeatureFetch::Found(features, source)
  } else {
    // An answer that carries no usable number is "nothing to know", not a failure.
    FeatureFetch::Missing
  }
}

/// Stores the metadata answer for `uri`. Every answer ends the loading, an unreadable one as
/// failed: while a track is loading it is not asked for again.
fn settle_track_details(app: &mut App, uri: &str, answer: anyhow::Result<serde_json::Value>) {
  let status = match answer.map(serde_json::from_value::<TrackDetails>) {
    Ok(Ok(details)) => return app.set_track_details(details),
    Ok(Err(e)) => {
      log::warn!("unreadable track details for {uri}: {e}");
      AudioStatus::Failed
    }
    Err(e) => {
      log::debug!("track details for {uri} failed: {e:#}");
      if is_not_found_error(&e) {
        AudioStatus::Missing
      } else {
        AudioStatus::Failed
      }
    }
  };
  app.set_track_metadata_status(uri, status);
}

/// `IoEvent::GetTrackDetails`: the metadata first (shown at once), then the audio summary.
pub(super) async fn fetch_track_details(app: Arc<Mutex<App>>, uri: String) {
  let Some(id) = track_id(&uri).map(str::to_string) else {
    return;
  };
  let answer =
    spotify_api_request_json_for(Method::GET, &format!("tracks/{id}/details"), &[], None).await;
  settle_track_details(&mut *app.lock().await, &uri, answer);
  let (status, audio) = match fetch_features(&id).await {
    FeatureFetch::Found(features, source) => (
      AudioStatus::Ready,
      Some(AudioSummary {
        features,
        source: source.to_string(),
      }),
    ),
    FeatureFetch::Missing => (AudioStatus::Missing, None),
    FeatureFetch::Failed => (AudioStatus::Failed, None),
  };
  app.lock().await.set_track_audio(&uri, status, audio);
}

/// `IoEvent::GetTrackFeatures`: up to [`FEATURES_IN_FLIGHT`] requests at once, cancelled by the
/// run generation.
///
/// The first track goes alone: it settles whether the audio-features endpoint exists (the first
/// "not there" switches it off), so six tracks do not all probe a missing endpoint. After it each
/// track waits for a free slot and for a rate-limit window to pass before it starts; the
/// generation is checked after every await, so a cancelled run starts nothing more and its
/// in-flight answers are dropped by `set_track_feature`.
pub(super) async fn fetch_track_features(app: Arc<Mutex<App>>, uris: Vec<String>, generation: u64) {
  let slots = Arc::new(Semaphore::new(FEATURES_IN_FLIGHT));
  let mut tasks = JoinSet::new();
  for (n, uri) in uris.into_iter().enumerate() {
    let Some(id) = track_id(&uri).map(str::to_owned) else {
      continue;
    };
    if n == 1 {
      // The first one is done (its slot is free again only once it answered).
      while tasks.join_next().await.is_some() {}
    }
    // Politeness: a rate-limit window stops new starts until it is over. Why: the funnel shares
    // one window with everything the user does, so we leave it alone while it is open.
    while let Some(left) = shared_rate_gate().rate_limit_remaining() {
      tokio::time::sleep(left.min(FEATURES_MAX_RATE_WAIT)).await;
    }
    let Ok(permit) = Arc::clone(&slots).acquire_owned().await else {
      break;
    };
    {
      let app = app.lock().await;
      if !app.track_features_run_is_current(generation) {
        return;
      }
      if !app.track_features_needed(&uri) {
        continue;
      }
    }
    let app = Arc::clone(&app);
    tasks.spawn(async move {
      let mut outcome = fetch_features(&id).await;
      if matches!(outcome, FeatureFetch::Failed) {
        // One retry after a rate-limit window; any other failure is left for a later run.
        if let Some(left) = shared_rate_gate().rate_limit_remaining() {
          tokio::time::sleep(left.min(FEATURES_MAX_RATE_WAIT)).await;
          outcome = fetch_features(&id).await;
        }
      }
      let entry = match outcome {
        FeatureFetch::Found(features, _) => Some(FeatureEntry::Found(features)),
        FeatureFetch::Missing => Some(FeatureEntry::Missing),
        FeatureFetch::Failed => None,
      };
      app.lock().await.set_track_feature(generation, &uri, entry);
      drop(permit);
    });
    tokio::time::sleep(FEATURES_STAGGER).await;
  }
  while tasks.join_next().await.is_some() {}
  app.lock().await.finish_track_features_run(generation);
}

/// The `spotify:local:...` uri of a local-file row. The typed track has no field for it (its `id`
/// is null), so the router's `local_track` (`infra/spotify/playlists.rs`) puts it in the track's
/// `href`, which nothing else reads for a playlist row.
fn local_row_uri(item: &rspotify::model::playlist::PlaylistItem) -> Option<String> {
  match item.item.as_ref()? {
    rspotify::model::PlayableItem::Track(track) if track.is_local => track
      .href
      .as_deref()
      .filter(|uri| crate::core::local_entry::is_local_uri(uri))
      .map(str::to_string),
    _ => None,
  }
}

/// The added-at / added-by (and local uri) of each item of a raw playlist page (`(raw position, meta)`).
pub(crate) fn playlist_item_metas(
  page: &rspotify::model::page::Page<rspotify::model::playlist::PlaylistItem>,
) -> Vec<(u32, PlaylistItemMeta)> {
  page
    .items
    .iter()
    .enumerate()
    .filter_map(|(index, item)| {
      let meta = PlaylistItemMeta {
        added_at: item.added_at.map(|at| at.to_rfc3339()),
        added_by: item.added_by.as_ref().map(|user| user.id.id().to_string()),
        added_by_name: item
          .added_by
          .as_ref()
          .and_then(|user| user.display_name.clone())
          .filter(|name| Some(name.as_str()) != item.added_by.as_ref().map(|user| user.id.id())),
        local_uri: local_row_uri(item),
      };
      (meta.added_at.is_some() || meta.added_by.is_some() || meta.local_uri.is_some())
        .then_some((page.offset + index as u32, meta))
    })
    .collect()
}

#[cfg(test)]
mod tests {
  use super::*;
  use rspotify::model::{idtypes::UserId, page::Page, playlist::PlaylistItem, user::PublicUser};

  #[test]
  fn track_ids_come_from_spotify_track_uris_only() {
    assert_eq!(track_id("spotify:track:abc"), Some("abc"));
    assert_eq!(track_id("spotify:episode:abc"), None);
    assert_eq!(track_id("spotify:track:"), None);
  }

  #[test]
  fn an_unreadable_details_answer_is_a_failure_and_can_be_asked_for_again() {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut app = App::new(
      tx,
      crate::core::user_config::UserConfig::new(),
      Some(std::time::SystemTime::now()),
    );
    let uri = "spotify:track:abc";
    app.request_track_details(uri);
    assert_eq!(rx.try_iter().count(), 1);
    settle_track_details(&mut app, uri, Ok(serde_json::json!({ "uri": 7 })));
    app.request_track_details(uri);
    assert_eq!(rx.try_iter().count(), 1, "not stuck at loading");
  }

  #[allow(deprecated)]
  #[test]
  fn playlist_items_give_their_adder_and_date_by_raw_position() {
    let item = |by: Option<&str>, at: Option<&str>| PlaylistItem {
      added_at: at.map(|at| chrono::DateTime::parse_from_rfc3339(at).unwrap().into()),
      added_by: by.map(|by| PublicUser {
        display_name: Some(by.to_string()),
        external_urls: Default::default(),
        followers: None,
        href: String::new(),
        id: UserId::from_id(by).unwrap().into_static(),
        images: Vec::new(),
      }),
      is_local: false,
      track: None,
      item: None,
    };
    let page = Page {
      href: String::new(),
      items: vec![
        item(Some("u1"), Some("2024-05-06T07:08:09Z")),
        item(None, None),
        item(None, Some("2020-01-01T00:00:00Z")),
      ],
      limit: 3,
      next: None,
      offset: 10,
      previous: None,
      total: 13,
    };
    let metas = playlist_item_metas(&page);
    assert_eq!(metas.len(), 2, "an item with neither is left out");
    assert_eq!(metas[0].0, 10);
    assert_eq!(metas[0].1.added_by.as_deref(), Some("u1"));
    assert_eq!(
      metas[0].1.added_by_name, None,
      "a name equal to the id is no name"
    );
    assert_eq!(metas[1].0, 12);
    assert_eq!(
      metas[1].1.added_at.as_deref(),
      Some("2020-01-01T00:00:00+00:00")
    );
  }

  #[allow(deprecated)]
  #[test]
  fn a_playlist_page_with_local_rows_records_their_uris_by_position_and_not_as_track_uris() {
    use crate::core::test_helpers::full_track;
    use rspotify::model::PlayableItem;
    let local_uri = "spotify:local:Some+Artist:An+Album:A+Song:187";
    let spotify_row = |id: &str| PlaylistItem {
      item: Some(PlayableItem::Track(full_track(id, "S"))),
      ..Default::default()
    };
    let local_row = |uri: Option<&str>| {
      let mut track = full_track("0000000000000000000000", "A Song");
      track.id = None;
      track.is_local = true;
      track.href = uri.map(str::to_string);
      PlaylistItem {
        item: Some(PlayableItem::Track(track)),
        is_local: true,
        ..Default::default()
      }
    };
    let page = Page {
      href: String::new(),
      items: vec![
        spotify_row("0000000000000000000001"),
        local_row(Some(local_uri)),
        spotify_row("0000000000000000000002"),
        local_row(None),
      ],
      limit: 4,
      next: None,
      offset: 20,
      previous: None,
      total: 24,
    };
    let metas = playlist_item_metas(&page);
    assert_eq!(
      metas.len(),
      1,
      "a local row with no uri and a Spotify row are left out"
    );
    assert_eq!(metas[0].0, 21);
    assert_eq!(metas[0].1.local_uri.as_deref(), Some(local_uri));
    assert_eq!(metas[0].1.added_at, None);

    // The table's own row for it keeps no Spotify uri, so nothing plays it by mistake.
    let PlayableItem::Track(track) = page.items[1].item.as_ref().unwrap() else {
      panic!();
    };
    assert_eq!(crate::core::plugin_api::TrackInfo::from(track).uri, None);

    let (mut app, _rx) = {
      let (tx, rx) = std::sync::mpsc::channel();
      (
        App::new(tx, crate::core::user_config::UserConfig::new(), None),
        rx,
      )
    };
    app.record_playlist_page_meta("pl", 20, page.items.len(), page.total, metas);
    assert_eq!(app.playlist_item_local_uri("pl", 21), Some(local_uri));
    assert_eq!(app.playlist_item_local_uri("pl", 20), None);
    assert_eq!(app.playlist_item_local_uri("pl", 23), None);
  }
}
