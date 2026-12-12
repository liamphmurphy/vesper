//! Remote client-side 3-way Live Folder Sync manifest & batch apply endpoints
//! (`/api/v1/knowledge/folder-syncs/{id}/{manifest,batch}`).

use axum::Router;

use crate::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
}
