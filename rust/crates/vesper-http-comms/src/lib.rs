//! vesper-http-comms: Comms (mail, calendar, connectors, messaging), custom apps, media/voice and local-model routes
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
        .merge(routes::comms::router())
        .merge(routes::customapps::router())
        .merge(routes::media_voice::router())
        .merge(routes::local_models::router())
}

/// OpenAPI-relative `(method, path)` entries registered by this group's
/// route modules (paths relative to `/api/v1`).
pub fn registered_openapi_routes() -> Vec<(&'static str, &'static str)> {
    let mut out = Vec::new();
    out.extend_from_slice(routes::comms::OPENAPI_ROUTES);
    out.extend_from_slice(routes::customapps::OPENAPI_ROUTES);
    out.extend_from_slice(routes::media_voice::OPENAPI_ROUTES);
    out
}
