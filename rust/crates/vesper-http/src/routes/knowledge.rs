//! Phase 3b Knowledge domain HTTP routes (`vesper-knowledge`).

use axum::Router;

use crate::AppState;

pub const OPENAPI_ROUTES: &[(&str, &str)] = &[];

pub fn router() -> Router<AppState> {
    Router::new()
}
