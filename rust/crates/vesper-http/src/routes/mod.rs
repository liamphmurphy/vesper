//! Domain route modules for Phase 3a of `vesper-http`.
//!
//! Each module owns a disjoint group of Go `server/internal/httpapi/*.go`
//! files so parallel helpers can implement them without merge conflicts.

pub mod chats_runs;
pub mod companion_auth;
pub mod dev_infra;
pub mod library_spaces;
pub mod local_runner;
pub mod personas_workflows;

use axum::Router;

use crate::AppState;

/// Composes all Phase 3a domain sub-routers.
pub fn router() -> Router<AppState> {
    Router::new()
        .merge(chats_runs::router())
        .merge(personas_workflows::router())
        .merge(companion_auth::router())
        .merge(dev_infra::router())
        .merge(library_spaces::router())
        .merge(local_runner::router())
}

/// OpenAPI-relative `(method, path)` entries registered across all Phase 3a
/// route modules (paths relative to `/api/v1`).
pub fn registered_openapi_routes() -> Vec<(&'static str, &'static str)> {
    let mut out = Vec::new();
    out.extend_from_slice(chats_runs::OPENAPI_ROUTES);
    out.extend_from_slice(personas_workflows::OPENAPI_ROUTES);
    out.extend_from_slice(companion_auth::OPENAPI_ROUTES);
    out.extend_from_slice(dev_infra::OPENAPI_ROUTES);
    out.extend_from_slice(library_spaces::OPENAPI_ROUTES);
    out
}
