//! The domain services MCP tools look up through `Deps::extension`.
//!
//! Go's `agentapi.Deps` is filled from the server's own services
//! (`Server.agentDeps` in `server/internal/httpapi/server.go`). The Rust MCP
//! crate keeps them in a type map instead, so something has to register them:
//! [`install_mcp_extensions`] does, building each stateless service exactly as
//! the HTTP routes of the same domain do.

use std::sync::Arc;

use vesper_mcp::Deps;
use vesper_runner::localmodel::Service as LocalModelService;

use crate::AppState;
use crate::error::ApiError;
use crate::routes::{comms, customapps, dev_phase2, github_prs, knowledge, media_voice};

/// Registers `svc` unless the caller already did.
fn add<T: Send + Sync + 'static>(deps: Deps, svc: impl FnOnce() -> Arc<T>) -> Deps {
    if deps.extension::<T>().is_some() {
        deps
    } else {
        deps.with_extension(svc())
    }
}

/// [`add`] for a constructor that can fail (e.g. a malformed `SECRETS_KEY`):
/// the service is skipped with a warning so startup and the other tools are
/// unaffected, and the tool reports its usual "unavailable" error.
fn add_fallible<T: Send + Sync + 'static>(
    deps: Deps,
    name: &str,
    svc: impl FnOnce() -> Result<T, ApiError>,
) -> Deps {
    if deps.extension::<T>().is_some() {
        return deps;
    }
    match svc() {
        Ok(svc) => deps.with_extension(Arc::new(svc)),
        Err(err) => {
            tracing::warn!(service = name, err = ?err.body.message, "MCP service unavailable");
            deps
        }
    }
}

/// Registers every stateless domain service the MCP tools use, each only when
/// `deps` doesn't already carry one, so a caller can pre-register shared
/// instances (the app's workers own the stateful ones: the semantic index,
/// the messaging bridge and folder sync).
///
/// Also fills `Deps::local_models` (Go `Server.localModelsService`). The
/// timing overrides (`DevToolsTiming`, `BrowserCoPilotTiming`) are test hooks
/// with defaults and `YouTubeTranscripts` falls back to the process-wide
/// `transcript::shared()` (Go `transcript.Shared`), so none of those register.
/// `Deps::sandbox_bin` stays unset: Go has no such wiring and Code Mode finds
/// `vesper-sandbox` itself (`VESPER_SANDBOX_BIN`, beside the executable).
pub(crate) fn install_mcp_extensions(state: &AppState, deps: Deps) -> Deps {
    let pool = &state.pool;
    let mut deps = deps;

    // Knowledge (Go `Wiki`, `Sheets`, `Home`, `Retention`, `Designs`).
    deps = add(deps, || Arc::new(knowledge::wiki_service(state)));
    deps = add(deps, || {
        let mut sheets = knowledge::sheets_service(state);
        sheets.wiki = Some(knowledge::wiki_service(state));
        Arc::new(sheets)
    });
    deps = add(deps, || Arc::new(knowledge::home_service(state)));
    deps = add_fallible(deps, "retention", || {
        let fetcher = vesper_knowledge::linkpreview::Fetcher::new()
            .map_err(|e| ApiError::internal("link preview fetcher", e))?;
        Ok(vesper_knowledge::retention::Service::new(
            pool.clone(),
            Arc::new(fetcher),
            None,
        ))
    });
    // Go's `s.designs()`: the design worker and the blob store attached.
    deps = add(deps, || {
        Arc::new(crate::chat_ports::designs_renderer(state))
    });
    if let Some(semantic) = &state.semantic {
        deps = add(deps, || Arc::clone(semantic));
    }
    if let Some(fs_svc) = &state.folder_sync {
        deps = add(deps, || Arc::clone(fs_svc));
    } else {
        deps = add(deps, || Arc::new(dev_phase2::folder_sync_service(state)));
    }

    // Secrets service (used by MCP secrets proxy & connectors).
    deps = add(deps, || {
        Arc::new(vesper_db::secrets::Service::new(
            pool.clone(),
            state.secret_box.clone(),
        ))
    });

    // Comms (Go `Mail`, `Calendar`, `Recordings`, `MsgBridge`, `Music`, `PDF`).
    if let Some(mail) = &state.mail {
        deps = add(deps, || Arc::clone(mail));
    } else {
        deps = add_fallible(deps, "mail", || comms::mail_service(state));
    }
    deps = add_fallible(deps, "calendar", || comms::calendar_service(state));
    deps = add_fallible(deps, "recordings", || comms::recordings_service(state));
    if let Some(bridge) = &state.msg_bridge {
        deps = add(deps, || Arc::clone(bridge));
    } else {
        deps = add(deps, || Arc::new(comms::msgbridge_service(state)));
    }
    deps = add_fallible(deps, "music", || media_voice::music_runner(state));
    // Go main.go's `&pdfrender.Native{}`; the app registers one with the
    // design worker's fonts directory first (Go app.go).
    deps = add(deps, || {
        let mut pdf = vesper_comms::pdfrender::Native::new();
        if let Some(dir) = &state.pdf_fonts_dir {
            pdf.fonts_dir = dir.to_string_lossy().into_owned();
        }
        Arc::new(pdf)
    });

    // Custom apps (Go `CustomApps`, `DBStudio`).
    deps = add(deps, || Arc::new(customapps::custom_apps_service(state)));
    deps = add(deps, || Arc::new(customapps::db_studio_service(state)));

    // Dev tools (Go `WarRoom`, `SkillProposals`, `GitHubPR`, `Evals`, `Checkpoints`).
    deps = add(deps, || {
        Arc::new(vesper_dev::warroom::Service::new(pool.clone()))
    });
    deps = add(deps, || {
        Arc::new(vesper_dev::skillproposals::Service::new(Some(pool.clone())))
    });
    deps = add(deps, github_prs::github_service);
    deps = add(deps, || {
        Arc::new(vesper_dev::evals::Service::new(pool.clone()))
    });
    deps = add(deps, || {
        Arc::new(vesper_dev::checkpoints::Service::new(
            Some(pool.clone()),
            "",
        ))
    });

    // CodeGraph MCP provider backed by `vesper_runner::codegraph::Explorer`.
    deps = deps.with_codegraph_provider(Arc::new(crate::ExplorerMcpAdapter {
        explorer: state.codegraph_explorer(),
    }));

    // Go `LocalModels: s.localModelsService()` (pool plus the secrets box).
    if deps.local_models.is_none() {
        let mut svc = LocalModelService::new(pool.clone());
        if let Some(sb) = &state.secret_box {
            svc.secret_box = Some(Arc::clone(sb));
        } else {
            match comms::secret_box_from_env() {
                Ok(b) => svc.secret_box = b.map(Arc::new),
                Err(err) => {
                    tracing::warn!(err = ?err.body.message, "local models: no secrets box");
                }
            }
        }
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
        macro_rules! has {
            ($($t:ty),+ $(,)?) => {$(
                assert!(
                    deps.extension::<$t>().is_some(),
                    "{} not registered",
                    stringify!($t)
                );
            )+};
        }
        has!(
            vesper_knowledge::wiki::Service,
            vesper_knowledge::sheets::Service,
            vesper_knowledge::home::Service,
            vesper_knowledge::retention::Service,
            vesper_knowledge::designs::Service,
            vesper_knowledge::wiki::FolderSyncService,
            vesper_comms::mail::service::Service,
            vesper_comms::calendar::Service,
            vesper_comms::recordings::Service,
            vesper_comms::msgbridge::Service,
            vesper_comms::media::MusicRunner,
            vesper_comms::pdfrender::Native,
            vesper_customapps::customapps::Service,
            vesper_customapps::dbstudio::Service,
            vesper_dev::warroom::Service,
            vesper_dev::skillproposals::Service,
            vesper_dev::githubpr::Service,
            vesper_dev::evals::Service,
            vesper_dev::checkpoints::Service,
        );
        assert!(deps.local_models.is_some());
        // Semantic search needs the app's embedder, so only the workers add it.
        assert!(
            deps.extension::<vesper_knowledge::semantic::Service>()
                .is_none()
        );
    }

    #[tokio::test]
    async fn keeps_a_pre_registered_instance() {
        let Some((_db, state, _dir)) = state().await else {
            return;
        };
        let bridge = Arc::new(vesper_comms::msgbridge::Service::new(
            Some(state.pool.clone()),
            Vec::new(),
        ));
        let sync = Arc::new(vesper_knowledge::wiki::FolderSyncService::new(
            knowledge::wiki_service(&state),
        ));
        let pre = state
            .mcp_deps
            .clone()
            .with_extension(Arc::clone(&bridge))
            .with_extension(Arc::clone(&sync));
        let deps = install_mcp_extensions(&state, pre);
        assert!(Arc::ptr_eq(
            &deps
                .extension::<vesper_comms::msgbridge::Service>()
                .unwrap(),
            &bridge
        ));
        assert!(Arc::ptr_eq(
            &deps
                .extension::<vesper_knowledge::wiki::FolderSyncService>()
                .unwrap(),
            &sync
        ));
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
