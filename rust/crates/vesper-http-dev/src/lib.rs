//! vesper-http-dev: Dev workbench, dev infra, GitHub PRs, desktops, desktop plugins and remote folder-sync routes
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
        .merge(routes::dev_infra::router())
        .merge(routes::desktop_plugins::router())
        .merge(routes::desktops::router())
        .merge(routes::dev_workbench::router())
        .merge(routes::github_prs::router())
        .merge(routes::folder_sync_remote::router())
}

/// OpenAPI-relative `(method, path)` entries registered by this group's
/// route modules (paths relative to `/api/v1`).
pub fn registered_openapi_routes() -> Vec<(&'static str, &'static str)> {
    let mut out = Vec::new();
    out.extend_from_slice(routes::dev_infra::OPENAPI_ROUTES);
    out.extend_from_slice(routes::desktop_plugins::OPENAPI_ROUTES);
    out.extend_from_slice(routes::dev_workbench::OPENAPI_ROUTES);
    out
}
