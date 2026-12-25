//! Node-side [`NodeJobHandler`] implementations backed by [`MicroVm`] for
//! executing non-turn host jobs over the Node Link (`SignIn`, `ModelList`,
//! `UsageCheck`, `VmDepsInstall`, `DockerProxyStart`, `CachePrewarm`,
//! `CachePrune`, `StoragePrune`, `WorkspaceCleanup`, `ChatImage`).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use uuid::Uuid;
use vesper_node::{BoxNodeFuture, NodeJobContext, NodeJobHandler, NodeJobRegistry};
use vesper_node_proto::{NodeJobKind, NodeJobRequest, NodeJobResult};
use vesper_runner::engine::microvm_backend::MicroVm;
use vesper_runner::engine::microvm_utility::LoginSpec;
use vesper_runner::engine::signin::{build_antigravity_auth_bundle, is_antigravity_login_file};
use vesper_runner::engine::storage::RunnerStorageBackend as _;
use vesper_runner::engine::usage_checks::node_usage_output;

pub mod process_utility;

/// Builds a [`NodeJobRegistry`] with all 10 host job handlers backed by `mv`.
#[must_use]
pub fn build_microvm_job_registry(mv: Arc<MicroVm>) -> NodeJobRegistry {
    let mut reg = NodeJobRegistry::new();
    reg.register(
        NodeJobKind::SignIn,
        Arc::new(SignInJobHandler(Arc::clone(&mv))),
    );
    reg.register(
        NodeJobKind::ModelList,
        Arc::new(ModelListJobHandler(Arc::clone(&mv))),
    );
    reg.register(
        NodeJobKind::UsageCheck,
        Arc::new(UsageCheckJobHandler(Arc::clone(&mv))),
    );
    reg.register(
        NodeJobKind::VmDepsInstall,
        Arc::new(VmDepsInstallJobHandler(Arc::clone(&mv))),
    );
    reg.register(
        NodeJobKind::DockerProxyStart,
        Arc::new(DockerProxyStartJobHandler(Arc::clone(&mv))),
    );
    reg.register(
        NodeJobKind::CachePrewarm,
        Arc::new(CachePrewarmJobHandler(Arc::clone(&mv))),
    );
    reg.register(
        NodeJobKind::CachePrune,
        Arc::new(CachePruneJobHandler(Arc::clone(&mv))),
    );
    reg.register(
        NodeJobKind::StoragePrune,
        Arc::new(StoragePruneJobHandler(Arc::clone(&mv))),
    );
    reg.register(
        NodeJobKind::WorkspaceCleanup,
        Arc::new(WorkspaceCleanupJobHandler(Arc::clone(&mv))),
    );
    reg.register(
        NodeJobKind::ChatImage,
        Arc::new(ChatImageJobHandler(Arc::clone(&mv))),
    );
    reg.register(
        NodeJobKind::ReadWorkspaceFile,
        Arc::new(ReadWorkspaceFileJobHandler(mv)),
    );
    reg
}

pub(crate) fn ok_result(req: &NodeJobRequest, output: Value) -> NodeJobResult {
    NodeJobResult {
        job_id: req.job_id.clone(),
        kind: req.kind,
        ok: true,
        output,
        error: None,
    }
}

pub(crate) fn err_result(req: &NodeJobRequest, msg: impl Into<String>) -> NodeJobResult {
    NodeJobResult {
        job_id: req.job_id.clone(),
        kind: req.kind,
        ok: false,
        output: Value::Null,
        error: Some(msg.into()),
    }
}

struct SignInJobHandler(Arc<MicroVm>);

impl NodeJobHandler for SignInJobHandler {
    fn handle(&self, mut ctx: NodeJobContext, req: NodeJobRequest) -> BoxNodeFuture<NodeJobResult> {
        let mv = Arc::clone(&self.0);
        Box::pin(async move {
            let argv: Vec<String> = req
                .payload
                .get("argv")
                .or_else(|| req.payload.get("cmd"))
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            if argv.is_empty() {
                return err_result(&req, "sign_in job missing argv");
            }
            let label = req
                .payload
                .get("label")
                .and_then(|v| v.as_str())
                .unwrap_or("sign-in")
                .to_owned();
            let env: HashMap<String, String> = req
                .payload
                .get("env")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let tty = req
                .payload
                .get("tty")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let cred_path = req
                .payload
                .get("cred_path")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned();

            let spec = LoginSpec {
                name: format!("node-signin-{}", req.job_id),
                label,
                argv,
                env,
                tty,
            };

            let proc = match mv.start_login(&ctx.cancel, spec).await {
                Ok(p) => p,
                Err(err) => return err_result(&req, format!("start login: {err}")),
            };

            let mut reader = proc.take_output();
            let mut writer = proc.take_input();
            let mut buf = [0u8; 4096];

            while let Some(r) = reader.as_mut() {
                tokio::select! {
                    () = ctx.cancel.cancelled() => {
                        let _ = proc.kill();
                        proc.close().await;
                        return err_result(&req, "cancelled");
                    }
                    maybe_input = ctx.input_rx.recv() => {
                        if let Some(input) = maybe_input
                            && let Some(text) = input.get("text").and_then(|v| v.as_str())
                            && let Some(w) = writer.as_mut()
                        {
                            let _ = w.write_all(text.as_bytes()).await;
                            let _ = w.flush().await;
                        }
                    }
                    read_res = r.read(&mut buf) => {
                        match read_res {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                // Raw: the control plane cleans the joined output, so an
                                // escape sequence split across chunks still parses.
                                let chunk = String::from_utf8_lossy(&buf[..n]);
                                if !chunk.is_empty() {
                                    ctx.emit("output", json!({ "text": chunk }));
                                }
                            }
                        }
                    }
                }
            }

            let exit_code = proc.wait().await.ok();
            let bundle = req
                .payload
                .get("antigravity_bundle")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut credentials: Option<String> = None;
            let mut credentials_error: Option<String> = None;
            if bundle {
                match proc.home_files_reader() {
                    Some(hr) => match hr
                        .read_home_files(&ctx.cancel, &is_antigravity_login_file)
                        .await
                    {
                        Ok(files) => match build_antigravity_auth_bundle(&files) {
                            Ok(b) => credentials = Some(b),
                            Err(e) => credentials_error = Some(e),
                        },
                        Err(e) => credentials_error = Some(format!("read home files: {e}")),
                    },
                    None => {
                        credentials_error =
                            Some("sign-in backend can't capture container home files".into());
                    }
                }
            } else if !cred_path.is_empty() {
                match proc.read_file(&ctx.cancel, &cred_path).await {
                    Ok(b) if !b.is_empty() => {
                        credentials = Some(String::from_utf8_lossy(&b).into_owned());
                    }
                    Ok(_) => credentials_error = Some("login file is empty".into()),
                    Err(e) => credentials_error = Some(format!("read login file: {e}")),
                }
            }
            proc.close().await;

            // The control plane validates the exit code and the login.
            let mut out = json!({
                "exit_code": exit_code.unwrap_or(-1),
                "credentials": credentials,
            });
            if let Some(e) = credentials_error {
                out["credentials_error"] = json!(e);
            }
            ok_result(&req, out)
        })
    }
}

struct ModelListJobHandler(Arc<MicroVm>);

impl NodeJobHandler for ModelListJobHandler {
    fn handle(&self, ctx: NodeJobContext, req: NodeJobRequest) -> BoxNodeFuture<NodeJobResult> {
        let mv = Arc::clone(&self.0);
        Box::pin(async move {
            let harness = req
                .payload
                .get("harness")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let codex_scope = req
                .payload
                .get("codex_scope")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let login = req.secrets.get("login").map(String::as_str).unwrap_or("");
            match mv
                .list_models(&ctx.cancel, harness, login, codex_scope)
                .await
            {
                Ok(models) => ok_result(&req, json!({ "models": models })),
                Err(err) => err_result(&req, err),
            }
        })
    }
}

struct UsageCheckJobHandler(Arc<MicroVm>);

impl NodeJobHandler for UsageCheckJobHandler {
    fn handle(&self, ctx: NodeJobContext, req: NodeJobRequest) -> BoxNodeFuture<NodeJobResult> {
        let mv = Arc::clone(&self.0);
        Box::pin(async move {
            let harness = req
                .payload
                .get("harness")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let codex_scope = req
                .payload
                .get("codex_scope")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let login = req.secrets.get("login").map(String::as_str).unwrap_or("");
            let result = mv
                .probe_usage(&ctx.cancel, harness, login, codex_scope)
                .await;
            match node_usage_output(result) {
                Ok(output) => ok_result(&req, output),
                Err(msg) => err_result(&req, msg),
            }
        })
    }
}

struct VmDepsInstallJobHandler(Arc<MicroVm>);

impl NodeJobHandler for VmDepsInstallJobHandler {
    fn handle(&self, ctx: NodeJobContext, req: NodeJobRequest) -> BoxNodeFuture<NodeJobResult> {
        let mv = Arc::clone(&self.0);
        Box::pin(async move {
            let run_id = req
                .payload
                .get("run_id")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let flake_ref = req
                .payload
                .get("flake_ref")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let pkgs: Vec<String> = req
                .payload
                .get("packages")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let allow_unfree = req
                .payload
                .get("allow_unfree")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            match mv
                .install_nix_packages(&ctx.cancel, run_id, flake_ref, &pkgs, allow_unfree)
                .await
            {
                Ok(progress) => ok_result(
                    &req,
                    json!({
                        "packages": progress.packages,
                        "duration_ms": progress.duration_ms,
                        "cache_hits": progress.cache_hits,
                        "cache_misses": progress.cache_misses,
                    }),
                ),
                Err(err) => err_result(&req, err.to_string()),
            }
        })
    }
}

struct DockerProxyStartJobHandler(Arc<MicroVm>);

impl NodeJobHandler for DockerProxyStartJobHandler {
    fn handle(&self, ctx: NodeJobContext, req: NodeJobRequest) -> BoxNodeFuture<NodeJobResult> {
        let mv = Arc::clone(&self.0);
        Box::pin(async move {
            let run_id = req
                .payload
                .get("run_id")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let key = req
                .payload
                .get("key")
                .and_then(|v| v.as_str())
                .unwrap_or(run_id);
            match mv.start_docker_proxy(&ctx.cancel, run_id, key).await {
                Ok(td) => ok_result(
                    &req,
                    json!({
                        "network": td.network,
                        "env": td.env,
                    }),
                ),
                Err(err) => err_result(&req, err.to_string()),
            }
        })
    }
}

struct CachePrewarmJobHandler(Arc<MicroVm>);

impl NodeJobHandler for CachePrewarmJobHandler {
    fn handle(&self, ctx: NodeJobContext, req: NodeJobRequest) -> BoxNodeFuture<NodeJobResult> {
        let mv = Arc::clone(&self.0);
        Box::pin(async move {
            let flake_ref = req
                .payload
                .get("flake_ref")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let pkgs: Vec<String> = req
                .payload
                .get("packages")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            match mv.prewarm_nix_packages(&ctx.cancel, flake_ref, &pkgs).await {
                Ok(progress) => ok_result(
                    &req,
                    json!({
                        "packages": progress.packages,
                        "duration_ms": progress.duration_ms,
                        "cache_hits": progress.cache_hits,
                        "cache_misses": progress.cache_misses,
                    }),
                ),
                Err(err) => err_result(&req, err.to_string()),
            }
        })
    }
}

struct CachePruneJobHandler(Arc<MicroVm>);

impl NodeJobHandler for CachePruneJobHandler {
    fn handle(&self, _ctx: NodeJobContext, req: NodeJobRequest) -> BoxNodeFuture<NodeJobResult> {
        let mv = Arc::clone(&self.0);
        Box::pin(async move {
            let kind = req
                .payload
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("crates");
            let max_age_secs = req
                .payload
                .get("max_age_secs")
                .and_then(|v| v.as_u64())
                .unwrap_or(7 * 24 * 3600);
            let max_bytes = req
                .payload
                .get("max_bytes")
                .and_then(|v| v.as_u64())
                .unwrap_or(10 * 1024 * 1024 * 1024);
            let res = if kind == "build" {
                let max_per_repo = req
                    .payload
                    .get("max_per_repo_bytes")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(max_bytes);
                mv.prune_build_cache_lru(Duration::from_secs(max_age_secs), max_bytes, max_per_repo)
            } else {
                mv.prune_cache_lru(kind, Duration::from_secs(max_age_secs), max_bytes)
            };
            match res {
                Ok((freed_bytes, evicted)) => ok_result(
                    &req,
                    json!({
                        "freed_bytes": freed_bytes,
                        "evicted": evicted,
                    }),
                ),
                Err(err) => err_result(&req, err.to_string()),
            }
        })
    }
}

struct StoragePruneJobHandler(Arc<MicroVm>);

impl NodeJobHandler for StoragePruneJobHandler {
    fn handle(&self, _ctx: NodeJobContext, req: NodeJobRequest) -> BoxNodeFuture<NodeJobResult> {
        let mv = Arc::clone(&self.0);
        Box::pin(async move {
            let active_run_ids: Vec<String> = req
                .payload
                .get("active_run_ids")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            // A directory this new may belong to a run whose row the
            // `active_run_ids` snapshot predates.
            let min_age = Duration::from_secs(
                req.payload
                    .get(vesper_node_proto::STORAGE_PRUNE_MIN_AGE_SECS)
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            );
            let mut freed_bytes: u64 = 0;
            let mut removed: usize = 0;
            match mv.list_run_dirs() {
                Ok(entries) => {
                    for entry in entries {
                        let fresh = !min_age.is_zero()
                            && entry.modified.elapsed().map_or(true, |age| age < min_age);
                        if !entry.active
                            && !fresh
                            && !active_run_ids.iter().any(|id| id == &entry.name)
                            && let Ok(freed) = mv.remove_orphan_run_dir(&entry.name)
                        {
                            freed_bytes = freed_bytes.saturating_add(freed);
                            removed += 1;
                        }
                    }
                    ok_result(
                        &req,
                        json!({
                            "freed_bytes": freed_bytes,
                            "removed": removed,
                        }),
                    )
                }
                Err(err) => err_result(&req, err.to_string()),
            }
        })
    }
}

struct WorkspaceCleanupJobHandler(Arc<MicroVm>);

impl NodeJobHandler for WorkspaceCleanupJobHandler {
    fn handle(&self, ctx: NodeJobContext, req: NodeJobRequest) -> BoxNodeFuture<NodeJobResult> {
        let mv = Arc::clone(&self.0);
        Box::pin(async move {
            let Some(run_id_str) = req.payload.get("run_id").and_then(|v| v.as_str()) else {
                return err_result(&req, "workspace_cleanup job missing run_id");
            };
            if Uuid::parse_str(run_id_str).is_err() {
                return err_result(&req, "invalid run_id");
            }
            match mv.remove_workspace(&ctx.cancel, run_id_str).await {
                Ok(()) => ok_result(&req, json!({ "removed": run_id_str })),
                Err(err) => err_result(&req, err.to_string()),
            }
        })
    }
}

/// Registers the [`NodeJobKind::WorkspaceRelease`] handler on a microVM
/// node that answers to a remote control plane (`vesper runner connect`).
/// `vesper app`'s own microVM node doesn't take release jobs: its runner's
/// host sweeps checkpoint, keep or remove ended runs' workspaces themselves.
pub fn register_microvm_workspace_release(reg: &mut NodeJobRegistry, mv: Arc<MicroVm>) {
    reg.register(
        NodeJobKind::WorkspaceRelease,
        Arc::new(WorkspaceReleaseJobHandler(mv)),
    );
}

/// Frees an ended run's VM disks once a check inside its workspace finds no
/// unsaved work; a workspace holding some is kept, and the places reported.
struct WorkspaceReleaseJobHandler(Arc<MicroVm>);

impl WorkspaceReleaseJobHandler {
    async fn release(
        mv: &MicroVm,
        cancel: &tokio_util::sync::CancellationToken,
        req: &vesper_node_proto::WorkspaceReleaseRequest,
    ) -> Result<vesper_node_proto::WorkspaceReleaseOutcome, String> {
        use vesper_node_proto::WorkspaceReleaseOutcome;
        use vesper_runner::engine::workspace_release as wr;
        let run_id = Uuid::parse_str(req.run_id.trim())
            .map_err(|_| "workspace_release: invalid run_id".to_string())?
            .to_string();
        let dirs = mv.list_run_dirs().map_err(|e| e.to_string())?;
        let Some(entry) = dirs.iter().find(|e| e.name == run_id) else {
            return Ok(WorkspaceReleaseOutcome {
                missing: true,
                ..WorkspaceReleaseOutcome::default()
            });
        };
        if entry.active {
            return Err("workspace_release: the run's VM is in use".to_string());
        }
        let out = wr::run_in_workspace(
            mv,
            cancel,
            &run_id,
            "vesper-release-check",
            wr::release_check_script(&req.trusted_commits),
        )
        .await
        .map_err(|e| e.to_string())?;
        let kept = wr::parse_unsaved(&out);
        if !kept.is_empty() {
            // The VM the check booted stops on its idle timers.
            return Ok(WorkspaceReleaseOutcome {
                kept,
                ..WorkspaceReleaseOutcome::default()
            });
        }
        mv.remove_workspace(cancel, &run_id)
            .await
            .map_err(|e| e.to_string())?;
        Ok(WorkspaceReleaseOutcome {
            removed: true,
            ..WorkspaceReleaseOutcome::default()
        })
    }
}

impl NodeJobHandler for WorkspaceReleaseJobHandler {
    fn handle(&self, ctx: NodeJobContext, req: NodeJobRequest) -> BoxNodeFuture<NodeJobResult> {
        let mv = Arc::clone(&self.0);
        Box::pin(async move {
            let payload: vesper_node_proto::WorkspaceReleaseRequest =
                match serde_json::from_value(req.payload.clone()) {
                    Ok(p) => p,
                    Err(err) => {
                        return err_result(&req, format!("workspace_release: bad payload: {err}"));
                    }
                };
            match Self::release(&mv, &ctx.cancel, &payload).await {
                Ok(outcome) => ok_result(&req, serde_json::to_value(&outcome).unwrap_or_default()),
                Err(msg) => err_result(&req, msg),
            }
        })
    }
}

struct ChatImageJobHandler(Arc<MicroVm>);

impl NodeJobHandler for ChatImageJobHandler {
    fn handle(&self, ctx: NodeJobContext, req: NodeJobRequest) -> BoxNodeFuture<NodeJobResult> {
        let mv = Arc::clone(&self.0);
        Box::pin(async move {
            let engine = req
                .payload
                .get("engine")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let prompt = req
                .payload
                .get("prompt")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let run_id = req
                .payload
                .get("run_id")
                .and_then(|v| v.as_str())
                .and_then(|s| Uuid::parse_str(s).ok())
                .unwrap_or_else(Uuid::now_v7);
            if engine.is_empty() || prompt.is_empty() {
                return err_result(&req, "chat_image job missing engine or prompt");
            }
            let mut env: BTreeMap<String, String> = BTreeMap::new();
            for (k, v) in &req.secrets {
                env.insert(k.clone(), v.clone());
            }
            let _ = (&mv, &ctx, run_id, env);
            err_result(
                &req,
                format!(
                    "node chat image execution for engine '{engine}' requires a configured harness container"
                ),
            )
        })
    }
}

struct ReadWorkspaceFileJobHandler(Arc<MicroVm>);

impl NodeJobHandler for ReadWorkspaceFileJobHandler {
    fn handle(&self, ctx: NodeJobContext, req: NodeJobRequest) -> BoxNodeFuture<NodeJobResult> {
        let mv = Arc::clone(&self.0);
        Box::pin(async move {
            use base64::Engine as _;
            use vesper_node_proto::{MAX_WORKSPACE_FILE_READ_BYTES, validate_workspace_read_path};
            use vesper_runner::engine::backend::Backend as _;

            let Some(run_id) = req.payload.get("run_id").and_then(|v| v.as_str()) else {
                return err_result(&req, "read_workspace_file missing run_id");
            };
            if Uuid::parse_str(run_id).is_err() {
                return err_result(&req, "read_workspace_file invalid run_id");
            }
            let Some(raw_path) = req.payload.get("path").and_then(|v| v.as_str()) else {
                return err_result(&req, "read_workspace_file missing path");
            };
            let rel = match validate_workspace_read_path(raw_path) {
                Ok(p) => p,
                Err(msg) => return err_result(&req, msg),
            };
            let requested_max = req
                .payload
                .get("max_bytes")
                .and_then(|v| v.as_u64())
                .and_then(|n| usize::try_from(n).ok())
                .filter(|&n| n > 0)
                .unwrap_or(MAX_WORKSPACE_FILE_READ_BYTES);
            let max_bytes = requested_max.min(MAX_WORKSPACE_FILE_READ_BYTES);
            let (reader, _size) = match mv
                .open_workspace_file(&ctx.cancel, run_id, &rel, max_bytes as u64)
                .await
            {
                Ok(v) => v,
                Err(err) => return err_result(&req, err.to_string()),
            };
            let mut buf = Vec::new();
            let mut limited = reader.take(max_bytes as u64 + 1);
            if let Err(err) = limited.read_to_end(&mut buf).await {
                return err_result(&req, err.to_string());
            }
            if buf.len() > max_bytes {
                return err_result(
                    &req,
                    format!("workspace file exceeds the {max_bytes} byte limit"),
                );
            }
            let size_bytes = buf.len();
            let data_base64 = base64::engine::general_purpose::STANDARD.encode(&buf);
            ok_result(
                &req,
                json!({
                    "data_base64": data_base64,
                    "size_bytes": size_bytes,
                }),
            )
        })
    }
}
