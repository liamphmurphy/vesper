//! vesper-http-platform: Companion/CLI auth and profile, secrets/backup, instance migration, auth profiles and mux-extra routes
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
        .merge(routes::auth_profiles::router())
        .merge(routes::companion_auth::router())
        .merge(routes::secrets_backup::router())
        .merge(routes::mux_extras::router())
        .merge(routes::instance_migrate::router())
}

/// OpenAPI-relative `(method, path)` entries registered by this group's
/// route modules (paths relative to `/api/v1`).
pub fn registered_openapi_routes() -> Vec<(&'static str, &'static str)> {
    let mut out = Vec::new();
    out.extend_from_slice(routes::auth_profiles::OPENAPI_ROUTES);
    out.extend_from_slice(routes::companion_auth::OPENAPI_ROUTES);
    out.extend_from_slice(routes::secrets_backup::OPENAPI_ROUTES);
    out
}
