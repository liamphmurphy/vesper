//! Shared service adapters and wiring helpers for `vesper app`, `vesper serve`,
//! `vesper runner`, and `vesper doctor`.

use std::collections::HashMap;
use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use sqlx::PgPool;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_comms::media::{
    self, ErrorKind as CommsMediaErrorKind, ImageReference as CommsImageRef,
    ImageRequest as CommsImageRequest, ResolveError,
};
use vesper_core::config::{MacOsGuests as ConfigMacOsGuests, ModelPrice};
use vesper_core::error::AppError;
use vesper_customapps::customapps::{
    AppRpcBroker, VmAppSpec as CaVmAppSpec, VmBackend as CaVmBackend,
    VmExecRequest as CaVmExecRequest, VmProcess as CaVmProcess, VmState as CaVmState,
    VmStatus as CaVmStatus,
};
use vesper_harness::core::{Price, PriceTable};
use vesper_runner::chatmodels::{
    Catalog, QueuedListings, SECRET_CLAUDE_AUTH, SECRET_CODEX_AUTH, SecretReader,
    claude_auth_refreshed, codex_auth_refreshed, local_models_from_pool,
};
use vesper_runner::doctor::{BridgeConfigSummary, BridgeInspector, BridgeTransportHealth};
use vesper_runner::engine::autorag::{MemoryOwner, Recall, RecallQuery, TurnRecall};
use vesper_runner::engine::backend::{ProcessReader, ProcessWriter};
use vesper_runner::engine::chat::DesignDraftPublisher;
use vesper_runner::engine::chat_images::{
    ImageGenerator as RunnerImageGenerator, ImageMedia, MediaError, MediaErrorKind, MediaImage,
    MediaImageRequest,
};
use vesper_runner::engine::dev_workspace::TerminalAuth;
use vesper_runner::engine::microvm_backend::{MicroVm, SaveAuthFn};
use vesper_runner::engine::microvm_customapp::{
    VmAppSpec as RunnerVmAppSpec, VmExecRequest as RunnerVmExecRequest,
    VmFileWrite as RunnerVmFileWrite, VmProcess as RunnerVmProcess, VmState as RunnerVmState,
    VmStatus as RunnerVmStatus,
};
use vesper_runner::engine::microvm_macos::{MacOsGuests, MacOsGuestsConfig};
use vesper_runner::engine::microvm_trust::load_extra_ca_certs;
use vesper_runner::engine::playgrounds::PlaygroundAuth;
use vesper_runner::engine::prepare::parse_codex_auth_scope;
use vesper_runner::engine::signin::SecretStorer;
use vesper_runner::heartbeat::Notifier as HeartbeatNotifier;
use vesper_runner::microvm::{Driver, is_macos_image_missing, load_macos_image};
use vesper_runner::runs::image_engine::GeminiImageStatusFn;
use vesper_runner::runs::workflow::{WorkflowEngine, WorkflowSeams};

/// Default golden image subdirectory inside `vm_dir` when
/// `RUNNER_MACOS_IMAGE_DIR` is unset (Go `macOSGoldenDir`).
const MACOS_GOLDEN_DIR: &str = "macos-golden";

// ---------------------------------------------------------------------------
// Secrets & OAuth refresh adapters
// ---------------------------------------------------------------------------

/// Adapts [`vesper_db::secrets::Service`] to `vesper-runner`'s [`SecretReader`]
/// and [`SecretStorer`] seams.
#[derive(Clone)]
pub struct SecretsAdapter(pub vesper_db::secrets::Service);

impl SecretReader for SecretsAdapter {
    fn reveal<'a>(&'a self, ws: Uuid, name: &'a str) -> BoxFuture<'a, Result<String, AppError>> {
        Box::pin(async move { self.0.reveal(ws, name).await })
    }
}

impl SecretStorer for SecretsAdapter {
    fn store<'a>(
        &'a self,
        ws: Uuid,
        by: Uuid,
        name: &'a str,
        value: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        let name = name.to_string();
        let value = value.to_string();
        Box::pin(async move {
            self.0
                .set(
                    ws,
                    by,
                    vesper_db::secrets::SetInput {
                        name,
                        value,
                        grants_scope: String::new(),
                    },
                )
                .await
                .map(|_| ())
        })
    }
}

/// Builds the `(save_claude_auth, save_codex_auth)` callbacks for `MicroVmConfig`,
/// mirroring `buildAuthSavers` in `server/cmd/vesper/main.go`.
pub fn build_auth_savers(secrets: vesper_db::secrets::Service) -> (SaveAuthFn, SaveAuthFn) {
    fn save_scoped(
        secrets: vesper_db::secrets::Service,
        secret_name: &'static str,
        valid: fn(&str, &str) -> bool,
    ) -> SaveAuthFn {
        Arc::new(move |scope: String, auth: String| {
            let secrets = secrets.clone();
            Box::pin(async move {
                let (ws, _) = parse_codex_auth_scope(&scope)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
                secrets
                    .replace(ws, secret_name, |current| {
                        if valid(current, &auth) {
                            Some(auth.clone())
                        } else {
                            None
                        }
                    })
                    .await
                    .map_err(|e| io::Error::other(e.to_string()))
            })
        })
    }

    (
        save_scoped(secrets.clone(), SECRET_CLAUDE_AUTH, claude_auth_refreshed),
        save_scoped(secrets, SECRET_CODEX_AUTH, codex_auth_refreshed),
    )
}

// ---------------------------------------------------------------------------
// Doctor / Heartbeat <-> Messaging Bridge adapter
// ---------------------------------------------------------------------------

/// Adapts [`vesper_comms::msgbridge::Service`] to both `vesper-runner`'s
/// [`BridgeInspector`] (for `vesper doctor`) and [`HeartbeatNotifier`] (for
/// `heartbeat::Service`).
pub struct BridgeDoctorAdapter(pub Arc<vesper_comms::msgbridge::Service>);

impl BridgeInspector for BridgeDoctorAdapter {
    fn get_config(&self, ws_id: Uuid) -> BoxFuture<'_, Result<BridgeConfigSummary, String>> {
        Box::pin(async move {
            let cfg = self.0.get_config(ws_id).await.map_err(|e| e.to_string())?;
            Ok(BridgeConfigSummary {
                enabled: cfg.enabled,
                transport: cfg.transport,
                allowlisted_count: cfg.allowlisted_senders.len(),
            })
        })
    }

    fn health(&self) -> BoxFuture<'_, Vec<BridgeTransportHealth>> {
        Box::pin(async move {
            self.0
                .health()
                .into_iter()
                .map(|h| BridgeTransportHealth {
                    name: h.name,
                    available: h.available,
                    detail: h.detail,
                })
                .collect()
        })
    }

    fn sync_needs_you(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move { self.0.sync_needs_you().await.map_err(|e| e.to_string()) })
    }
}

impl HeartbeatNotifier for BridgeDoctorAdapter {
    fn send_notification<'a>(
        &'a self,
        workspace_id: Uuid,
        title: &'a str,
        body: &'a str,
        bypass_quiet_hours: bool,
    ) -> BoxFuture<'a, Result<String, AppError>> {
        Box::pin(async move {
            self.0
                .send_notification(workspace_id, title, body, bypass_quiet_hours)
                .await
        })
    }
}

// ---------------------------------------------------------------------------
// Media / Gemini image generation adapters
// ---------------------------------------------------------------------------

/// Constructs a [`vesper_comms::media::Service`] with the default provider
/// registry (Gemini + local MLX placeholder), matching Go `main.go:444-447`.
pub fn build_media_service(
    pool: PgPool,
    secrets: vesper_db::secrets::Service,
) -> Arc<media::Service> {
    let registry = Arc::new(media::Registry::new());
    media::providers::gemini::register(&registry, media::providers::gemini::Options::default());
    media::register_local_mlx_placeholder(&registry);
    Arc::new(media::Service::new(pool, Some(secrets), Some(registry)))
}

/// Builds the `GeminiImageStatusFn` callback for `runs::Service` and
/// `WorkflowEngine`.
pub fn gemini_image_status_fn(media_svc: Arc<media::Service>) -> GeminiImageStatusFn {
    Arc::new(move |ws: Uuid| {
        let media_svc = Arc::clone(&media_svc);
        Box::pin(async move {
            let st = media_svc
                .image_provider_status(ws, media::providers::gemini::PROVIDER_ID)
                .await;
            (st.model, st.available, st.reason)
        })
    })
}

fn map_media_error_kind(kind: CommsMediaErrorKind) -> MediaErrorKind {
    match kind {
        CommsMediaErrorKind::Filtered => MediaErrorKind::Filtered,
        CommsMediaErrorKind::Quota => MediaErrorKind::Quota,
        CommsMediaErrorKind::RateLimit => MediaErrorKind::RateLimit,
        CommsMediaErrorKind::Auth
        | CommsMediaErrorKind::Unavailable
        | CommsMediaErrorKind::Unknown => MediaErrorKind::Other,
    }
}

fn map_resolve_error(err: ResolveError) -> MediaError {
    match err {
        ResolveError::Provider(pe) => MediaError {
            kind: map_media_error_kind(pe.kind),
            message: pe.to_string(),
        },
        ResolveError::App(ae) => MediaError {
            kind: MediaErrorKind::Other,
            message: ae.to_string(),
        },
    }
}

struct ImageGeneratorAdapter(Arc<dyn media::ImageGenerator>);

impl RunnerImageGenerator for ImageGeneratorAdapter {
    fn generate_image<'a>(
        &'a self,
        req: MediaImageRequest,
    ) -> BoxFuture<'a, Result<MediaImage, MediaError>> {
        Box::pin(async move {
            let comms_req = CommsImageRequest {
                prompt: req.prompt,
                references: req
                    .references
                    .into_iter()
                    .map(|r| CommsImageRef {
                        role: r.role,
                        data: r.data,
                        content_type: r.content_type,
                    })
                    .collect(),
                model: req.model,
                ..CommsImageRequest::default()
            };
            let img = self
                .0
                .generate_image(comms_req)
                .await
                .map_err(|pe| MediaError {
                    kind: map_media_error_kind(pe.kind),
                    message: pe.to_string(),
                })?;
            Ok(MediaImage {
                data: img.data,
                filename_ext: img.filename_ext,
                model: img.model,
            })
        })
    }
}

/// Adapts [`vesper_comms::media::Service`] to `vesper-runner`'s [`ImageMedia`].
pub struct MediaAdapter(pub Arc<media::Service>);

impl ImageMedia for MediaAdapter {
    fn resolve_image<'a>(
        &'a self,
        workspace_id: Uuid,
        engine: &'a str,
    ) -> BoxFuture<'a, Result<Arc<dyn RunnerImageGenerator>, MediaError>> {
        Box::pin(async move {
            let (generator, _desc) = self
                .0
                .resolve_image(workspace_id, engine)
                .await
                .map_err(map_resolve_error)?;
            Ok(Arc::new(ImageGeneratorAdapter(generator)) as Arc<dyn RunnerImageGenerator>)
        })
    }
}

// ---------------------------------------------------------------------------
// Auto-RAG / Semantic recall adapter
// ---------------------------------------------------------------------------

/// Adapts [`vesper_knowledge::semantic::Service`] and
/// [`vesper_knowledge::memory::Service`] to `vesper-runner`'s [`TurnRecall`].
pub struct RecallAdapter {
    pub pool: PgPool,
    pub semantic: Arc<vesper_knowledge::semantic::Service>,
}

impl TurnRecall for RecallAdapter {
    fn indexed_memory_ids<'a>(
        &'a self,
        owner: MemoryOwner,
    ) -> BoxFuture<'a, Result<Vec<Uuid>, AppError>> {
        Box::pin(async move {
            let mem = vesper_knowledge::memory::Service::new(self.pool.clone());
            let (entries, _) = mem
                .index(&vesper_knowledge::memory::Owner {
                    workspace_id: owner.workspace_id,
                    user_id: owner.user_id,
                    persona_id: None,
                    scope: vesper_knowledge::memory::Scope::Own,
                    space_id: owner.space_id,
                })
                .await?;
            Ok(entries.into_iter().map(|e| e.id).collect())
        })
    }

    fn recall_for_turn<'a>(&'a self, q: RecallQuery) -> BoxFuture<'a, Result<Recall, AppError>> {
        Box::pin(async move {
            let res = self
                .semantic
                .recall_for_turn(vesper_knowledge::semantic::RecallQuery {
                    workspace_id: q.workspace_id,
                    user_id: q.user_id,
                    chat_id: q.chat_id,
                    persona_id: q.persona_id,
                    space_id: q.space_id,
                    prompt: q.prompt,
                    already_indexed_memory_ids: q.already_indexed_memory_ids,
                    is_local_model: q.is_local_model,
                    ..vesper_knowledge::semantic::RecallQuery::default()
                })
                .await?;
            let prompt = vesper_knowledge::semantic::format_auto_rag_prompt(&res);
            let items = res
                .items
                .iter()
                .filter_map(|item| serde_json::to_value(item).ok())
                .collect();
            Ok(Recall {
                items,
                elapsed_ms: res.elapsed_ms,
                model: res.model,
                prompt,
            })
        })
    }
}

// ---------------------------------------------------------------------------
// Design drafts & session auth adapters
// ---------------------------------------------------------------------------

/// Adapts [`vesper_knowledge::designs::Service`] to `vesper-runner`'s
/// [`DesignDraftPublisher`].
pub struct DesignDraftsAdapter(pub Arc<vesper_knowledge::designs::Service>);

impl DesignDraftPublisher for DesignDraftsAdapter {
    fn publish_settled<'a>(&'a self, turn_id: Uuid) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move { self.0.publish_settled(None, Some(turn_id)).await })
    }
}

/// Validates browser session cookies for playground gateways and dev-workspace
/// terminals via [`vesper_http::session::valid_session`].
pub struct SessionAuthAdapter(pub PgPool);

impl PlaygroundAuth for SessionAuthAdapter {
    fn valid_session<'a>(&'a self, token: &'a str) -> BoxFuture<'a, Result<bool, AppError>> {
        Box::pin(async move {
            vesper_http::session::valid_session(&self.0, token)
                .await
                .map_err(AppError::internal)
        })
    }
}

impl TerminalAuth for SessionAuthAdapter {
    fn valid_session<'a>(&'a self, token: &'a str) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            vesper_http::session::valid_session(&self.0, token)
                .await
                .unwrap_or(false)
        })
    }
}

// ---------------------------------------------------------------------------
// Custom App MicroVm adapter (`vesper_runner::MicroVm` -> `vesper_customapps::VmBackend`)
// ---------------------------------------------------------------------------

fn to_runner_app_spec(spec: CaVmAppSpec) -> RunnerVmAppSpec {
    RunnerVmAppSpec {
        app_id: spec.app_id,
        slug: spec.slug,
        mounts: spec.mounts,
        allow_public: spec.allow_public,
        allow_cache_upstream: spec.allow_cache_upstream,
    }
}

fn to_ca_vm_status(st: RunnerVmStatus) -> CaVmStatus {
    CaVmStatus {
        available: st.available,
        state: match st.state {
            RunnerVmState::Stopped => CaVmState::Stopped,
            RunnerVmState::Running => CaVmState::Running,
            RunnerVmState::Paused => CaVmState::Paused,
        },
        active_calls: i32::try_from(st.active_calls).unwrap_or(i32::MAX),
        mount_count: i32::try_from(st.mount_count).unwrap_or(i32::MAX),
        allow_public: st.allow_public,
        booted_at: st.booted_at.map(DateTime::<Utc>::from),
        last_used_at: st.last_used_at.map(DateTime::<Utc>::from),
        paused_at: st.paused_at.map(DateTime::<Utc>::from),
    }
}

fn app_rpc_router(broker: Arc<AppRpcBroker>) -> axum::Router {
    axum::Router::new().fallback(move |req: axum::extract::Request| {
        let broker = Arc::clone(&broker);
        async move {
            let path = req.uri().path().to_string();
            let method = req.method().as_str().to_string();
            let auth = req
                .headers()
                .get(axum::http::header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .map(ToOwned::to_owned);
            let body = axum::body::to_bytes(req.into_body(), 4 * 1024 * 1024)
                .await
                .unwrap_or_default();
            let (status, resp) = broker
                .handle_request(&path, &method, auth.as_deref(), &body)
                .await;
            let code = axum::http::StatusCode::from_u16(status)
                .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR);
            (code, axum::Json(resp))
        }
    })
}

struct MicroVmCustomAppProcess {
    inner: Box<dyn RunnerVmProcess>,
    stdin: tokio::sync::Mutex<Option<ProcessWriter>>,
    stdout: tokio::sync::Mutex<Option<ProcessReader>>,
    stderr: tokio::sync::Mutex<Option<ProcessReader>>,
}

impl MicroVmCustomAppProcess {
    fn new(inner: Box<dyn RunnerVmProcess>) -> Self {
        let stdin = inner.take_stdin();
        let stdout = inner.take_stdout();
        let stderr = inner.take_stderr();
        Self {
            inner,
            stdin: tokio::sync::Mutex::new(stdin),
            stdout: tokio::sync::Mutex::new(stdout),
            stderr: tokio::sync::Mutex::new(stderr),
        }
    }
}

impl CaVmProcess for MicroVmCustomAppProcess {
    fn write_stdin(&self, data: Vec<u8>) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let mut guard = self.stdin.lock().await;
            let Some(writer) = guard.as_mut() else {
                return Err("stdin closed".to_string());
            };
            writer.write_all(&data).await.map_err(|e| e.to_string())?;
            writer.flush().await.map_err(|e| e.to_string())
        })
    }

    fn close_stdin(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let mut guard = self.stdin.lock().await;
            if let Some(mut writer) = guard.take() {
                let _ = writer.shutdown().await;
            }
            Ok(())
        })
    }

    fn read_stdout(&self) -> BoxFuture<'_, Result<Vec<u8>, String>> {
        Box::pin(async move {
            let mut guard = self.stdout.lock().await;
            let Some(reader) = guard.as_mut() else {
                return Ok(Vec::new());
            };
            let mut buf = Vec::new();
            reader
                .read_to_end(&mut buf)
                .await
                .map_err(|e| e.to_string())?;
            Ok(buf)
        })
    }

    fn read_stderr(&self) -> BoxFuture<'_, Result<Vec<u8>, String>> {
        Box::pin(async move {
            let mut guard = self.stderr.lock().await;
            let Some(reader) = guard.as_mut() else {
                return Ok(Vec::new());
            };
            let mut buf = Vec::new();
            reader
                .read_to_end(&mut buf)
                .await
                .map_err(|e| e.to_string())?;
            Ok(buf)
        })
    }

    fn kill(&self, grace: Duration) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move { self.inner.kill(grace).await.map_err(|e| e.to_string()) })
    }

    fn wait(&self) -> BoxFuture<'_, Result<i32, String>> {
        Box::pin(async move {
            let (code, res) = self.inner.wait().await;
            res.map(|()| code).map_err(|e| e.to_string())
        })
    }

    fn close(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move { self.inner.close().await.map_err(|e| e.to_string()) })
    }
}

/// Adapts `Arc<MicroVm>` to [`vesper_customapps::customapps::VmBackend`] so
/// `AppState::custom_app_vm` can hot-swap the live desktop microVM backend.
pub struct MicroVmCustomAppAdapter(pub Arc<MicroVm>);

impl CaVmBackend for MicroVmCustomAppAdapter {
    fn start_app_vm_process(
        &self,
        req: CaVmExecRequest,
    ) -> BoxFuture<'_, Result<Arc<dyn CaVmProcess>, String>> {
        Box::pin(async move {
            let ctx = CancellationToken::new();
            let runner_req = RunnerVmExecRequest {
                app: to_runner_app_spec(req.app),
                argv: req.argv,
                env: req.env,
                dir: req.dir,
                files: req
                    .files
                    .into_iter()
                    .map(|f| RunnerVmFileWrite {
                        path: f.path,
                        data: f.data,
                        mode: f.mode,
                    })
                    .collect(),
            };
            let proc = self
                .0
                .start_app_vm_process(&ctx, runner_req)
                .await
                .map_err(|e| e.to_string())?;
            Ok(Arc::new(MicroVmCustomAppProcess::new(proc)) as Arc<dyn CaVmProcess>)
        })
    }

    fn read_app_vm_file(
        &self,
        app: CaVmAppSpec,
        guest_path: String,
        limit: i64,
    ) -> BoxFuture<'_, Result<Vec<u8>, String>> {
        Box::pin(async move {
            let ctx = CancellationToken::new();
            let spec = to_runner_app_spec(app);
            self.0
                .read_app_vm_file(&ctx, &spec, &guest_path, limit)
                .await
                .map_err(|e| e.to_string())
        })
    }

    fn unlink_app_vm_paths(
        &self,
        app: CaVmAppSpec,
        paths: Vec<String>,
        recursive: bool,
    ) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let ctx = CancellationToken::new();
            let spec = to_runner_app_spec(app);
            self.0
                .unlink_app_vm_paths(&ctx, &spec, &paths, recursive)
                .await
                .map_err(|e| e.to_string())
        })
    }

    fn sync_app_vm_policy(&self, app: CaVmAppSpec) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let ctx = CancellationToken::new();
            let spec = to_runner_app_spec(app);
            self.0
                .sync_app_vm_policy(&ctx, &spec)
                .await
                .map_err(|e| e.to_string())
        })
    }

    fn app_vm_status(&self, app_id: Uuid) -> CaVmStatus {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return CaVmStatus::default();
        };
        if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread {
            let mv = Arc::clone(&self.0);
            tokio::task::block_in_place(move || {
                to_ca_vm_status(handle.block_on(mv.app_vm_status(app_id)))
            })
        } else {
            CaVmStatus {
                available: true,
                state: CaVmState::Stopped,
                ..CaVmStatus::default()
            }
        }
    }

    fn stop_app_vm(&self, app_id: Uuid) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let ctx = CancellationToken::new();
            self.0
                .stop_app_vm(&ctx, app_id)
                .await
                .map_err(|e| e.to_string())
        })
    }

    fn restart_app_vm(&self, app: CaVmAppSpec) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let ctx = CancellationToken::new();
            let spec = to_runner_app_spec(app);
            self.0
                .restart_app_vm(&ctx, &spec)
                .await
                .map_err(|e| e.to_string())
        })
    }

    fn delete_app_vm(&self, app_id: Uuid) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let ctx = CancellationToken::new();
            self.0
                .delete_app_vm(&ctx, app_id)
                .await
                .map_err(|e| e.to_string())
        })
    }

    fn notify_app_window_closed(&self, app_id: Uuid) {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let mv = Arc::clone(&self.0);
            handle.spawn(async move {
                mv.notify_app_window_closed(app_id).await;
            });
        }
    }

    fn set_app_rpc_handler(&self, broker: Arc<AppRpcBroker>) {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let mv = Arc::clone(&self.0);
            handle.spawn(async move {
                mv.set_app_rpc_handler(Some(app_rpc_router(broker))).await;
            });
        }
    }
}

// ---------------------------------------------------------------------------
// Service builders & config helpers
// ---------------------------------------------------------------------------

/// Builds a wired [`vesper_runner::runs::Service`] matching Go's `app.go` and
/// `main.go` wiring.
pub fn build_runs_service(
    pool: PgPool,
    secrets: vesper_db::secrets::Service,
    require_harness_key: bool,
    rollover_context_tokens: i64,
    media_svc: Option<Arc<media::Service>>,
) -> vesper_runner::runs::Service {
    let mut svc = vesper_runner::runs::Service::new(pool.clone());
    svc.secrets = Some(Arc::new(SecretsAdapter(secrets)));
    svc.require_harness_key = require_harness_key;
    if require_harness_key {
        svc.plan_models = Some(Arc::new(QueuedListings::new(pool)).plan_models_fn());
    }
    svc.rollover_context_tokens = rollover_context_tokens;
    svc.gemini_image_status = media_svc.map(gemini_image_status_fn);
    svc
}

/// Builds a wired [`WorkflowEngine`] matching Go's `app.go:564-574` and
/// `main.go:451-453`.
pub fn build_workflow_engine(
    pool: PgPool,
    secrets: vesper_db::secrets::Service,
    require_harness_key: bool,
    media_svc: Option<Arc<media::Service>>,
) -> Arc<WorkflowEngine> {
    let plan_models = if require_harness_key {
        Some(Arc::new(QueuedListings::new(pool.clone())).plan_models_fn())
    } else {
        None
    };
    let catalog = Catalog {
        require_key: require_harness_key,
        secrets: Some(Arc::new(SecretsAdapter(secrets))),
        plan_models,
        local_models: Some(local_models_from_pool(pool.clone())),
        ..Catalog::default()
    };
    let seams = WorkflowSeams {
        gemini_image_status: media_svc.map(gemini_image_status_fn),
        ..WorkflowSeams::default()
    };
    Arc::new(WorkflowEngine::new(pool, catalog, seams))
}

/// Builds a [`vesper_runner::usage::Service`] configured for either isolated
/// (runner-queued) or host-probed (fake) mode.
pub fn build_usage_service(
    pool: PgPool,
    isolated_backend: bool,
) -> Arc<vesper_runner::usage::Service> {
    let mut svc = vesper_runner::usage::Service::new(pool);
    if isolated_backend {
        svc.queued = true;
    } else {
        svc.probe = Some(vesper_runner::usage::Service::host_probe());
    }
    Arc::new(svc)
}

/// Builds the macOS guest broker behind `mac`, or returns `None` when macOS
/// guests are disabled (`RUNNER_MACOS_VMS=0`) or no usable golden image exists,
/// mirroring `server/cmd/vesper/macos_guests.go`.
pub fn build_macos_guests(
    cfg: &ConfigMacOsGuests,
    vm_dir: &Path,
    driver: Arc<dyn Driver>,
) -> Option<Arc<MacOsGuests>> {
    let max_vms = usize::try_from(cfg.max_vms).unwrap_or(0);
    if max_vms == 0 {
        return None;
    }
    let dir = if cfg.image_dir.trim().is_empty() {
        vm_dir.join(MACOS_GOLDEN_DIR)
    } else {
        PathBuf::from(cfg.image_dir.trim())
    };
    let image = match load_macos_image(&dir) {
        Ok(img) => img,
        Err(err) => {
            if is_macos_image_missing(&err) {
                tracing::info!(dir = %dir.display(), "macOS guests off: no golden image");
            } else {
                tracing::warn!(dir = %dir.display(), err = %err, "macOS guests off: golden image unusable");
            }
            return None;
        }
    };
    tracing::info!(image = %dir.display(), max_vms, "macOS guests on");
    Some(MacOsGuests::new(MacOsGuestsConfig {
        driver: Some(driver),
        image: Some(image),
        state_dir: vm_dir.to_path_buf(),
        max_vms,
        idle_ttl: cfg.idle_ttl,
        cpus: cfg.cpus,
        memory_mb: cfg.memory_mb,
        user: cfg.user.clone(),
        ..MacOsGuestsConfig::default()
    }))
}

/// Loads extra CA root PEM files for TLS-inspecting corporate proxies.
/// When `ignore_errors` is true (desktop `vesper app`), a bad file is logged
/// and skipped so the embedded runner still boots.
pub fn load_extra_ca_certs_list(files: &[String], ignore_errors: bool) -> anyhow::Result<Vec<u8>> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let paths: Vec<&Path> = files.iter().map(Path::new).collect();
    match load_extra_ca_certs(&paths) {
        Ok(Some(bytes)) => {
            tracing::info!(
                files = files.len(),
                bytes = bytes.len(),
                "extra CA certificates loaded"
            );
            Ok(bytes)
        }
        Ok(None) => Ok(Vec::new()),
        Err(err) if ignore_errors => {
            tracing::error!(err = %err, "extra CA certificates ignored");
            Ok(Vec::new())
        }
        Err(err) => Err(err).context("load extra CA certificates"),
    }
}

/// Converts [`vesper_core::config::ModelPrice`] entries to `vesper-harness`'s
/// [`PriceTable`].
pub fn to_price_table(src: &HashMap<String, ModelPrice>) -> PriceTable {
    src.iter()
        .map(|(k, v)| {
            (
                k.clone(),
                Price {
                    input: v.input,
                    cached_input: v.cached_input,
                    output: v.output,
                },
            )
        })
        .collect()
}

/// Gateway ports for playgrounds and the dev workspace terminal in `vesper app`:
/// `RUNNER_PLAYGROUND_PORTS` if configured, otherwise `8090..=8094`
/// (mirroring `appPlaygroundPorts` in `server/cmd/vesper/app.go`).
pub fn app_playground_ports(configured: &[u16]) -> Vec<u16> {
    if !configured.is_empty() {
        return configured.to_vec();
    }
    vec![8090, 8091, 8092, 8093, 8094]
}

/// Returns `base_url` with its loopback IP spelled `localhost` (matching Go's
/// `localhostURL` in `server/cmd/vesper/app.go`), or empty when `base_url` is
/// not a loopback IP URL.
pub fn localhost_url(base_url: &str) -> String {
    let Ok(mut u) = reqwest::Url::parse(base_url) else {
        return String::new();
    };
    let Some(host_str) = u.host_str() else {
        return String::new();
    };
    let host_unbracketed = host_str.trim_start_matches('[').trim_end_matches(']');
    let Ok(ip) = host_unbracketed.parse::<IpAddr>() else {
        return String::new();
    };
    if !ip.is_loopback() {
        return String::new();
    }
    if u.set_host(Some("localhost")).is_err() {
        return String::new();
    }
    u.to_string()
}

/// Returns deduplicated `scheme://host[:port]` browser origins from `urls`
/// (mirroring `origins` in `server/cmd/vesper/main.go`).
pub fn origins(urls: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for raw in urls {
        let Ok(u) = reqwest::Url::parse(raw) else {
            continue;
        };
        let Some(host) = u.host_str() else {
            continue;
        };
        let origin = match u.port() {
            Some(port) => format!("{}://{host}:{port}", u.scheme()),
            None => format!("{}://{host}", u.scheme()),
        };
        if !out.contains(&origin) {
            out.push(origin);
        }
    }
    out
}

/// Returns the bundled fonts directory inside `design-worker` (`<worker_dir>/fonts`),
/// matching `pdfFontsDir` in `server/cmd/vesper/app.go`.
pub fn pdf_fonts_dir(worker_dir: Option<&Path>) -> Option<PathBuf> {
    worker_dir.map(|dir| dir.join("fonts"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_playground_ports_defaults_and_overrides() {
        assert_eq!(
            app_playground_ports(&[]),
            vec![8090, 8091, 8092, 8093, 8094]
        );
        assert_eq!(app_playground_ports(&[9100, 9101]), vec![9100, 9101]);
    }

    #[test]
    fn localhost_url_rewrites_loopback_ip_only() {
        assert_eq!(
            localhost_url("http://127.0.0.1:8080"),
            "http://localhost:8080/"
        );
        assert_eq!(localhost_url("http://[::1]:8080"), "http://localhost:8080/");
        assert_eq!(localhost_url("http://localhost:8080"), "");
        assert_eq!(localhost_url("https://example.com:8080"), "");
        assert_eq!(localhost_url("not a url"), "");
    }

    #[test]
    fn origins_deduplicates_and_normalizes() {
        let base = "http://127.0.0.1:8080";
        let local = localhost_url(base);
        assert_eq!(
            origins(&[base, &local, "http://127.0.0.1:8080/api/v1/health", ""]),
            vec![
                "http://127.0.0.1:8080".to_string(),
                "http://localhost:8080".to_string()
            ]
        );
    }

    #[test]
    fn to_price_table_copies_rates() {
        let mut src = HashMap::new();
        src.insert(
            "gpt-5".to_string(),
            ModelPrice {
                input: 1.5,
                cached_input: 0.3,
                output: 6.0,
            },
        );
        let table = to_price_table(&src);
        let p = table.get("gpt-5").expect("gpt-5 price");
        assert_eq!(p.input, 1.5);
        assert_eq!(p.cached_input, 0.3);
        assert_eq!(p.output, 6.0);
    }

    #[test]
    fn pdf_fonts_dir_appends_fonts() {
        assert_eq!(pdf_fonts_dir(None), None);
        assert_eq!(
            pdf_fonts_dir(Some(Path::new("/app/design-worker"))),
            Some(PathBuf::from("/app/design-worker/fonts"))
        );
    }
}
