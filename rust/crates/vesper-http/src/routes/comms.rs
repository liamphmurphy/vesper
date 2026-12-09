//! Phase 3b Comms domain HTTP routes (`vesper-comms`).

use axum::Router;

use crate::AppState;

pub const OPENAPI_ROUTES: &[(&str, &str)] = &[];

pub fn router() -> Router<AppState> {
    Router::new()
}
