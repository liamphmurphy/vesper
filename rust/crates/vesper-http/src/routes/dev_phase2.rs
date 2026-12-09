//! Phase 3b Dev domain HTTP routes (`vesper-dev`).

use axum::Router;

use crate::AppState;

pub const OPENAPI_ROUTES: &[(&str, &str)] = &[];

pub fn router() -> Router<AppState> {
    Router::new()
}
