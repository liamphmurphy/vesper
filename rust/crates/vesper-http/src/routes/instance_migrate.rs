//! Resumable, content-SHA-256 deduplicated HTTP instance cutover endpoints
//! (`/api/v1/instance/migrate/*`).

use axum::Router;

use crate::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
}
