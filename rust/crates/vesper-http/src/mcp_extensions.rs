//! Synchronizes runtime [`AppState`] overrides onto [`vesper_mcp::Deps`] and
//! its compile-time [`vesper_mcp::ApplicationServices`] container.
//!
//! All domain services are constructed once at startup on [`ApplicationServices`]
//! and shared between `vesper-http` and `vesper-mcp`. [`install_mcp_extensions`]
//! applies any runtime `AppState` overrides (such as the live design worker,
//! worker-owned stateful services, bundled PDF fonts, or the CodeGraph Explorer)
//! onto the typed [`Deps`] fields before mounting `/mcp`.

use std::sync::Arc;

use vesper_mcp::Deps;
use vesper_runner::localmodel::Service as LocalModelService;

use crate::AppState;
use crate::routes::{customapps, github_prs};

/// Applies runtime [`AppState`] overrides onto `deps` (sharing the compiled
/// [`vesper_mcp::ApplicationServices`] container) and ensures `local_models`
/// and `codegraph_provider` are wired.
pub(crate) fn install_mcp_extensions(state: &AppState, deps: Deps) -> Deps {
    let pool = &state.pool;
    let mut deps = deps;
    let mut services = (*deps.services).clone();

    // Always point MCP design tools at the state's design worker + blob store.
    services.designs = Arc::new(crate::chat_ports::designs_renderer(state));

    if let Some(semantic) = &state.semantic {
        services.semantic = Arc::clone(semantic);
    }
    if let Some(fs_svc) = &state.folder_sync {
        services.folder_sync = Arc::clone(fs_svc);
    }
    if let Some(mail) = &state.mail {
        services.mail = Arc::clone(mail);
    }
    if let Some(bridge) = &state.msg_bridge {
        services.msg_bridge = Arc::clone(bridge);
    }
    if let Some(sb) = &state.secret_box {
        services.secrets_key = Some(Arc::clone(sb));
        services.secrets = Arc::new(vesper_db::secrets::Service::new(
            pool.clone(),
            Some(Arc::clone(sb)),
        ));
    }
    if state.pdf_fonts_dir.is_some() || state.design_worker.is_some() {
        let mut pdf = (*services.pdf_renderer).clone();
        if let Some(dir) = &state.pdf_fonts_dir {
            pdf.fonts_dir = dir.to_string_lossy().into_owned();
        }
        if let Some((url, token)) = &state.design_worker {
            pdf.design_worker_url = url.to_string();
            pdf.design_worker_token = token.to_string();
        }
        services.pdf_renderer = Arc::new(pdf);
    }
    if state.custom_app_nix_scratch_dir.is_some()
        || state
            .custom_app_vm
            .try_read()
            .ok()
            .and_then(|g| g.as_ref().map(|_| ()))
            .is_some()
        || state.artifact_bucket.as_ref() != "artifacts"
    {
        services.custom_apps = customapps::custom_apps_service(state);
    }
    services.db_studio = customapps::db_studio_service(state);
    services.github_pr = github_prs::github_service();

    let shared_services = Arc::new(services);
    deps = deps
        .with_services(Arc::clone(&shared_services))
        .with_codegraph_provider(Arc::new(crate::ExplorerMcpAdapter {
            explorer: state.codegraph_explorer(),
        }));
    if let Some(caller) = crate::build_connector_caller(&shared_services) {
        deps = deps.with_connector_caller(caller);
    }

    if std::env::var("VESPER_MESH_INFERENCE").as_deref() == Ok("1") {
        deps.node_jobs = Some(Arc::clone(&state.node_jobs));
    }
    if deps.local_models.is_none() {
        let mut svc = LocalModelService::new(pool.clone());
        svc.secret_box = state
            .secret_box
            .clone()
            .or_else(|| deps.services.secrets_key.clone());
        deps = deps.with_local_models(Arc::new(svc));
    }
    deps
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use axum::body::{Body, to_bytes};
    use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
    use axum::http::{Method, Request, StatusCode};
    use serde_json::{Value, json};
    use tower::ServiceExt as _;
    use vesper_core::blob;
    use vesper_db::testdb;
    use vesper_realtime::hub::Hub;
    use vesper_runner::agents::tokens::{TOKEN_KIND_RUN, issue_token};
    use vesper_runner::runs::chat::{ChatInput, ChatMessageInput};

    use super::*;

    async fn state() -> Option<(testdb::TestDb, AppState, tempfile::TempDir)> {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return None,
            Err(e) => panic!("{e}"),
        };
        let dir = tempfile::tempdir().unwrap();
        let blobs = Arc::new(blob::Store::with_dir(dir.path(), vec!["artifacts".into()]));
        blobs.ensure_buckets().await.unwrap();
        let state = AppState::new(db.pool.clone(), Hub::new(), blobs, "test-version");
        Some((db, state, dir))
    }

    #[tokio::test]
    async fn registers_every_stateless_service() {
        let Some((_db, state, _dir)) = state().await else {
            return;
        };
        let deps = install_mcp_extensions(&state, state.mcp_deps.clone());
        // Every domain service is wired at compile time on `deps.services`.
        assert!(deps.local_models.is_some());
        assert!(deps.codegraph_provider.is_some());
        assert!(deps.services.connectors.is_some());
        assert_eq!(deps.services.artifacts.bucket, "artifacts");
    }

    #[tokio::test]
    async fn keeps_a_pre_registered_instance() {
        let Some((_db, mut state, _dir)) = state().await else {
            return;
        };
        let bridge = Arc::new(vesper_comms::msgbridge::Service::new(
            Some(state.pool.clone()),
            Vec::new(),
        ));
        let sync = Arc::new(vesper_knowledge::wiki::FolderSyncService::new(
            (*state.services.wiki).clone(),
        ));
        state.msg_bridge = Some(Arc::clone(&bridge));
        state.folder_sync = Some(Arc::clone(&sync));
        let deps = install_mcp_extensions(&state, state.mcp_deps.clone());
        assert!(Arc::ptr_eq(&deps.services.msg_bridge, &bridge));
        assert!(Arc::ptr_eq(&deps.services.folder_sync, &sync));
    }

    /// A tool that needs an extension answers through the real router instead
    /// of "not available".
    #[tokio::test]
    async fn mcp_tool_sees_installed_services() {
        let Some((db, state, _dir)) = state().await else {
            return;
        };
        vesper_db::seed::run(&db.pool, &vesper_db::seed::Options::default(), |p| {
            Ok::<_, std::convert::Infallible>(p.to_string())
        })
        .await
        .unwrap();
        let me = vesper_db::identity::get_local_user(&db.pool)
            .await
            .unwrap()
            .unwrap();
        let mut msg = ChatMessageInput::default();
        msg.body = "hello vesper".to_owned();
        let chat = state
            .runs
            .start_chat(
                me.workspace_id,
                me.id,
                ChatInput {
                    message: Some(msg),
                    ..ChatInput::default()
                },
            )
            .await
            .unwrap();
        let run_id = chat.current_run_id.expect("chat has a run");
        sqlx::query("UPDATE runs SET state = 'running' WHERE id = $1")
            .bind(run_id)
            .execute(&db.pool)
            .await
            .unwrap();
        let mut conn = db.pool.acquire().await.unwrap();
        let (tok, _) = issue_token(
            &mut conn,
            chat.agent_id,
            TOKEN_KIND_RUN,
            "ext-test",
            Some(run_id),
            None,
            None,
        )
        .await
        .unwrap();
        drop(conn);

        let app = crate::router(state);
        let req = Request::builder()
            .method(Method::POST)
            .uri("/mcp")
            .header(AUTHORIZATION, format!("Bearer {tok}"))
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": { "name": "list_custom_apps", "arguments": {} }
                })
                .to_string(),
            ))
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let text = body.to_string();
        assert!(!text.contains("isError"), "tool failed: {text}");
    }
}
