//! Phase 3b Custom Apps & DB Studio HTTP routes (`vesper-customapps`).

use axum::Router;

use crate::AppState;

pub const OPENAPI_ROUTES: &[(&str, &str)] = &[];

pub fn router() -> Router<AppState> {
    Router::new()
}
