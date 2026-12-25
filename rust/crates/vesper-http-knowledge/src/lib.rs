//! vesper-http-knowledge: Knowledge, wiki, library/spaces, palette and memory search, and sheets routes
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
        .merge(routes::library_spaces::router())
        .merge(routes::learning_chat::router())
        .merge(routes::knowledge::router())
        .merge(routes::knowledge_wiki::router())
        .merge(routes::sheets_ext::router())
        .merge(routes::memory_search::router())
}

/// OpenAPI-relative `(method, path)` entries registered by this group's
/// route modules (paths relative to `/api/v1`).
pub fn registered_openapi_routes() -> Vec<(&'static str, &'static str)> {
    let mut out = Vec::new();
    out.extend_from_slice(routes::library_spaces::OPENAPI_ROUTES);
    out.extend_from_slice(routes::learning_chat::OPENAPI_ROUTES);
    out.extend_from_slice(routes::knowledge::OPENAPI_ROUTES);
    out
}
