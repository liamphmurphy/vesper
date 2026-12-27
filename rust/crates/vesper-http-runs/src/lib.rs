//! vesper-http-runs: Chats and runs, runner nodes and blobs, sessions/research, personas/workflows and canvas-action routes
//! of the axum HTTP surface, merged into the full API by `vesper-http`.
//!
//! Re-exports `vesper-http-base` so the route modules' `crate::` paths
//! (`crate::AppState`, `crate::error`, `crate::session`, …) resolve as they
//! did when they lived in `vesper-http`.

pub mod routes;

use axum::Router;
pub use vesper_http_base::*;

/// Composes this group's route modules.
pub fn router() -> Router<AppState> {
    Router::new()
        .merge(routes::chats_runs::router())
        .merge(routes::execution::router())
        .merge(routes::features::router())
        .merge(routes::goals::router())
        .merge(routes::k8s::router())
        .merge(routes::personas_workflows::router())
        .merge(routes::sessions_research::router())
        .merge(routes::canvas_actions::router())
        .merge(routes::runner_blobs::router())
        .merge(routes::runner_nodes::router())
        .merge(routes::timings::router())
}

/// OpenAPI-relative `(method, path)` entries registered by this group's
/// route modules (paths relative to `/api/v1`).
pub fn registered_openapi_routes() -> Vec<(&'static str, &'static str)> {
    let mut out = Vec::new();
    out.extend_from_slice(routes::chats_runs::OPENAPI_ROUTES);
    out.extend_from_slice(routes::execution::OPENAPI_ROUTES);
    out.extend_from_slice(routes::features::OPENAPI_ROUTES);
    out.extend_from_slice(routes::goals::OPENAPI_ROUTES);
    out.extend_from_slice(routes::runner_nodes::OPENAPI_ROUTES);
    out.extend_from_slice(routes::k8s::OPENAPI_ROUTES);
    out.extend_from_slice(routes::personas_workflows::OPENAPI_ROUTES);
    out.extend_from_slice(routes::sessions_research::OPENAPI_ROUTES);
    out.extend_from_slice(routes::timings::OPENAPI_ROUTES);
    out
}
