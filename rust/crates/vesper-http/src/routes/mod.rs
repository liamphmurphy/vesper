//! Domain route modules for Phase 3a of `vesper-http`.
//!
//! Each module owns a disjoint group of
//! routes so parallel helpers can implement them without merge conflicts.

pub mod auth_profiles;
pub mod canvas_actions;
pub mod chats_runs;
pub mod comms;
pub mod companion_auth;
pub mod customapps;
pub mod desktop_plugins;
pub mod desktops;
pub mod dev_infra;
pub mod dev_workbench;
pub mod execution;
pub mod folder_sync_remote;
pub mod github_prs;
pub mod instance_migrate;
pub mod knowledge;
pub mod knowledge_wiki;
pub mod library_spaces;
pub mod local_models;
pub mod media_voice;
pub mod memory_search;
pub mod multipart_form;
pub mod mux_extras;
pub mod palette_search;
pub mod personas_workflows;
pub mod runner_blobs;
pub mod runner_nodes;
pub mod secrets_backup;
pub mod sessions_research;
pub mod sheets_ext;

use axum::Router;

use crate::AppState;

/// Composes all Phase 3a domain sub-routers.
pub fn router() -> Router<AppState> {
    Router::new()
        .merge(chats_runs::router())
        .merge(auth_profiles::router())
        .merge(personas_workflows::router())
        .merge(companion_auth::router())
        .merge(dev_infra::router())
        .merge(execution::router())
        .merge(library_spaces::router())
        .merge(knowledge::router())
        .merge(comms::router())
        .merge(customapps::router())
        .merge(desktop_plugins::router())
        .merge(desktops::router())
        .merge(dev_workbench::router())
        .merge(secrets_backup::router())
        .merge(media_voice::router())
        .merge(sessions_research::router())
        .merge(local_models::router())
        .merge(canvas_actions::router())
        .merge(knowledge_wiki::router())
        .merge(sheets_ext::router())
        .merge(memory_search::router())
        .merge(github_prs::router())
        .merge(mux_extras::router())
        .merge(runner_blobs::router())
        .merge(runner_nodes::router())
        .merge(folder_sync_remote::router())
        .merge(instance_migrate::router())
}

/// OpenAPI-relative `(method, path)` entries registered across all Phase 3a
/// route modules (paths relative to `/api/v1`).
pub fn registered_openapi_routes() -> Vec<(&'static str, &'static str)> {
    let mut out = Vec::new();
    out.extend_from_slice(chats_runs::OPENAPI_ROUTES);
    out.extend_from_slice(auth_profiles::OPENAPI_ROUTES);
    out.extend_from_slice(personas_workflows::OPENAPI_ROUTES);
    out.extend_from_slice(companion_auth::OPENAPI_ROUTES);
    out.extend_from_slice(dev_infra::OPENAPI_ROUTES);
    out.extend_from_slice(execution::OPENAPI_ROUTES);
    out.extend_from_slice(library_spaces::OPENAPI_ROUTES);
    out.extend_from_slice(knowledge::OPENAPI_ROUTES);
    out.extend_from_slice(comms::OPENAPI_ROUTES);
    out.extend_from_slice(customapps::OPENAPI_ROUTES);
    out.extend_from_slice(desktop_plugins::OPENAPI_ROUTES);
    out.extend_from_slice(dev_workbench::OPENAPI_ROUTES);
    out.extend_from_slice(secrets_backup::OPENAPI_ROUTES);
    out.extend_from_slice(media_voice::OPENAPI_ROUTES);
    out.extend_from_slice(sessions_research::OPENAPI_ROUTES);
    out
}
