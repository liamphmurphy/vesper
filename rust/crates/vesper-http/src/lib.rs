//! vesper-http: the axum HTTP surface of the Rust server.
//!
//! # Phase 0 + Phase 3a routes
//!
//! Phase 0 landed health, browser sign-in, owner setup/login/password, SSE
//! `/events`, and the middleware stack (`requestLog(signedIn(localUser(mux)))`).
//! Phase 3a mounts:
//! - `/mcp` and `/api/v1/agent/*` from `vesper-mcp`
//! - All Phase 0/1 domain routes (`chats_runs`, `personas_workflows`,
//!   `companion_auth`, `dev_infra`, `library_spaces`)
//! - [`router_with_domains`] so Phase 3b domain crates plug in cleanly.
//!
//! The shared core ([`AppState`], errors, sessions, middleware) lives in
//! `vesper-http-base` and the route modules in five route-group crates
//! (`vesper-http-knowledge`, `-comms`, `-runs`, `-dev`, `-platform`), so they
//! compile in parallel. This crate re-exports them under the paths they had
//! before the split and assembles the full router.

mod mcp_extensions;
pub mod routes;

use axum::Router;

pub use vesper_http_base::*;

/// The root handler.
pub fn router(state: AppState) -> Router {
    router_with_domains(state, Vec::new())
}

/// Root handler plus optional Phase 3b domain routers merged before the
/// middleware stack wraps the mux.
pub fn router_with_domains(state: AppState, extra_domains: Vec<Router>) -> Router {
    // Registered here, not in `AppState` setup, so builder settings such as
    // `with_design_worker` are already applied.
    let mcp = vesper_mcp::router(mcp_extensions::install_mcp_extensions(
        &state,
        state.mcp_deps.clone(),
    ));
    let mut extra = Vec::with_capacity(extra_domains.len() + 1);
    extra.push(mcp);
    extra.extend(extra_domains);
    vesper_http_base::assemble(state, routes::router(), extra)
}

/// OpenAPI-relative `(method, path)` entries mounted by Phase 0 + Phase 3a,
/// verified against `api/openapi.yaml` by `tests/openapi_contract.rs`.
pub fn registered_openapi_routes() -> Vec<(&'static str, &'static str)> {
    let mut out = vec![
        ("GET", "/health"),
        ("GET", "/auth/status"),
        ("POST", "/auth/setup"),
        ("POST", "/auth/login"),
        ("POST", "/auth/password"),
        ("POST", "/auth/device-token"),
        ("POST", "/auth/passkeys/enroll/start"),
        ("POST", "/auth/passkeys/enroll/finish"),
        ("POST", "/auth/passkeys/login/start"),
        ("POST", "/auth/passkeys/login/finish"),
    ];
    out.extend(routes::registered_openapi_routes());
    out
}
