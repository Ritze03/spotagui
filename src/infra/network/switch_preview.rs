//! `IoEvent::GetSwitchPreview`: the first songs of a playlist or album the user asked to move to
//! once the playing song and the queue are done, for a window that holds no page of it. Additive:
//! a plain read on a detached task that writes only `App::set_switch_preview`, which drops an
//! answer for a target that no longer waits.

use crate::core::app::{App, SORTED_PREVIEW_MAX};
use crate::core::plugin_api::TrackInfo;
use crate::infra::network::requests::spotify_get_typed_for;
use rspotify::model::{page::Page, playlist::PlaylistItem, track::SimplifiedTrack, PlayableItem};
use std::sync::Arc;
use tokio::sync::Mutex;

async fn read(uri: &str) -> anyhow::Result<Vec<TrackInfo>> {
  let id = uri.rsplit(':').next().unwrap_or_default();
  let query = vec![("limit", SORTED_PREVIEW_MAX.to_string())];
  if uri.starts_with("spotify:album:") {
    let path = format!("albums/{id}/tracks");
    let page = spotify_get_typed_for::<Page<SimplifiedTrack>>(&path, &query).await?;
    return Ok(page.items.iter().map(TrackInfo::from).collect());
  }
  let path = format!("playlists/{id}/items");
  let page = spotify_get_typed_for::<Page<PlaylistItem>>(&path, &query).await?;
  Ok(
    page
      .items
      .iter()
      .filter_map(|item| match item.item.as_ref()? {
        PlayableItem::Track(track) => Some(TrackInfo::from(track)),
        _ => None,
      })
      .collect(),
  )
}

pub(super) async fn fetch(app: Arc<Mutex<App>>, uri: String) {
  match read(&uri).await {
    Ok(tracks) => app.lock().await.set_switch_preview(&uri, tracks),
    // The heading stays without rows: nothing the user has to act on.
    Err(error) => log::warn!("the next list's songs could not be read: {error:#}"),
  }
}
