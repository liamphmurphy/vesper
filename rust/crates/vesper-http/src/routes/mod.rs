//! Domain route modules of `vesper-http`, re-exported from the route-group
//! crates under the paths they had before the split.

pub use vesper_http_comms::routes::{comms, customapps, local_models, media_voice};
pub use vesper_http_dev::routes::{
    desktop_plugins, desktops, dev_infra, dev_workbench, folder_sync_remote, github_prs,
};
pub use vesper_http_knowledge::routes::{
    knowledge, knowledge_wiki, library_spaces, memory_search, multipart_form, palette_search,
    sheets_ext,
};
pub use vesper_http_platform::routes::{
    auth_profiles, companion_auth, instance_migrate, mux_extras, secrets_backup,
};
pub use vesper_http_runs::routes::{
    canvas_actions, chats_runs, execution, k8s, personas_workflows, runner_blobs, runner_nodes,
    sessions_research,
};

use axum::Router;

use crate::AppState;

/// Composes all Phase 3a domain sub-routers.
pub fn router() -> Router<AppState> {
    Router::new()
        .merge(vesper_http_knowledge::router())
        .merge(vesper_http_comms::router())
        .merge(vesper_http_runs::router())
        .merge(vesper_http_dev::router())
        .merge(vesper_http_platform::router())
}

/// OpenAPI-relative `(method, path)` entries registered across all Phase 3a
/// route modules (paths relative to `/api/v1`).
pub fn registered_openapi_routes() -> Vec<(&'static str, &'static str)> {
    let mut out = Vec::new();
    out.extend(vesper_http_knowledge::registered_openapi_routes());
    out.extend(vesper_http_comms::registered_openapi_routes());
    out.extend(vesper_http_runs::registered_openapi_routes());
    out.extend(vesper_http_dev::registered_openapi_routes());
    out.extend(vesper_http_platform::registered_openapi_routes());
    out
}
