//! Edits of the user's library list (the rootlist): move an entry, create a folder.
//! The route work is `infra/spotify/playlists.rs:move_library_item` / `create_library_folder`.

use super::requests::spotify_api_request_json_for;
use super::{IoEvent, Network};
use anyhow::anyhow;
use reqwest::Method;
use serde_json::json;

impl Network {
  /// Moves one library entry (see `IoEvent::MoveLibraryItem`), then fetches the list again so the
  /// sidebar and the window follow the new order.
  pub(super) async fn move_library_item(
    &mut self,
    item_uri: String,
    before_uri: Option<String>,
    into_folder: Option<String>,
  ) {
    let asked = (item_uri.clone(), before_uri.clone(), into_folder.clone());
    let mut body = json!({ "item_uri": item_uri });
    if let Some(before) = before_uri {
      body["before_uri"] = json!(before);
    }
    if let Some(folder) = into_folder {
      body["into_folder"] = json!(folder);
    }
    match spotify_api_request_json_for(Method::PUT, "me/playlists/order", &[], Some(body)).await {
      Ok(_) => {
        // The answer is noted first: only a refresh that begins after it can cover the move.
        let mut app = self.app.lock().await;
        app.note_library_move_answered(Some(asked));
        app.dispatch(IoEvent::GetPlaylists);
      }
      Err(e) => {
        // The list may have changed under the window: show the truth either way.
        {
          let mut app = self.app.lock().await;
          app.note_library_move_answered(None);
          app.dispatch(IoEvent::GetPlaylists);
        }
        self.handle_error(anyhow!(e)).await;
      }
    }
  }

  /// Creates an empty folder at the top of the library list, then fetches the list again.
  pub(super) async fn create_library_folder(&mut self, name: String) {
    let body = json!({ "name": name });
    match spotify_api_request_json_for(Method::POST, "me/playlists/folders", &[], Some(body)).await
    {
      Ok(_) => self.app.lock().await.dispatch(IoEvent::GetPlaylists),
      Err(e) => self.handle_error(anyhow!(e)).await,
    }
  }
}
