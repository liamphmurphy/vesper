//! Control-plane background workers that drive DB-only sweeps (held runs,
//! nixpkgs pin refreshes) and dispatch host-side jobs (sign-ins, model
//! listings, usage checks, VM deps, cache/storage jobs, workspace cleanup,
//! and non-Gemini chat images) onto connected runner nodes via
//! [`NodeJobDispatcher`].

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use futures_util::future::BoxFuture;
use serde_json::json;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::secrets::SecretBox;
use vesper_proto::runner_node::{NodeJobKind, NodeJobRequest};
use vesper_realtime::node_jobs::{NodeJobDispatcher, NodeJobError};
use vesper_realtime::node_lease::NodeLeaseCoordinator;
use vesper_runner::engine::chat_image_worker::{NodeChatImageRunner, engine_unavailable_reason};
use vesper_runner::engine::chat_images::{DirectChatImage, IMAGE_FAIL_ERROR};
use vesper_runner::engine::hold::QUOTA_RESUME_MESSAGE;
use vesper_runner::store::models::ChatImageJob;
use vesper_runner::store::{runner as qr, runs as qs};

/// Dependencies required by the control-plane host job workers.
pub struct HostJobWorkerDeps {
    pub pool: PgPool,
    pub node_leases: Arc<NodeLeaseCoordinator>,
    pub node_jobs: Arc<NodeJobDispatcher>,
    pub secret_box: Option<Arc<SecretBox>>,
    pub usage: Option<Arc<vesper_runner::usage::Service>>,
    pub nixpkgs_resolver: Option<Arc<dyn vesper_runner::vmdeps::ChannelResolver>>,
    pub cancel: CancellationToken,
}

/// Spawns the control-plane background loop for held-run resumption, nixpkgs
/// pin broadcasts, and queued host-job dispatching over the Node Link.
pub fn spawn_host_job_workers(deps: HostJobWorkerDeps) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut fast = tokio::time::interval(Duration::from_secs(5));
        fast.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut slow = tokio::time::interval(Duration::from_secs(60));
        slow.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                () = deps.cancel.cancelled() => return,
                _ = fast.tick() => {
                    tick_resume_held_runs(&deps.pool, Duration::from_secs(6 * 3600)).await;
                    tick_vm_deps_via_node(&deps.pool, &deps.node_jobs).await;
                    tick_cache_jobs_via_node(&deps.pool, &deps.node_jobs).await;
                    tick_model_listings_via_node(
                        &deps.pool,
                        &deps.node_jobs,
                        deps.secret_box.as_ref(),
                    )
                    .await;
                    tick_usage_checks_via_node(
                        &deps.pool,
                        &deps.node_jobs,
                        deps.secret_box.as_ref(),
                        deps.usage.as_deref(),
                    )
                    .await;
                }
                _ = slow.tick() => {
                    tick_refresh_nixpkgs_pins(
                        &deps.pool,
                        deps.nixpkgs_resolver.as_deref(),
                        &deps.node_leases,
                    )
                    .await;
                    tick_workspace_cleanup_via_node(&deps.pool, &deps.node_jobs).await;
                }
            }
        }
    })
}

/// Pure-DB resumption of runs held in `waiting_for_quota` once their hold
/// deadline passes (or failing them when `max_hold` has elapsed).
pub async fn tick_resume_held_runs(pool: &PgPool, max_hold: Duration) {
    let before = Utc::now() - chrono::Duration::from_std(max_hold).unwrap_or_default();
    let ids = match qr::due_held_runs(pool, before).await {
        Ok(ids) => ids,
        Err(err) => {
            tracing::warn!(%err, "host_job_workers: list due held runs");
            return;
        }
    };
    for id in ids {
        if let Err(err) = resume_one_held_run(pool, id, max_hold).await {
            tracing::warn!(run = %id, %err, "host_job_workers: resume held run");
        }
    }
}

async fn resume_one_held_run(
    pool: &PgPool,
    id: Uuid,
    max_hold: Duration,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let Some(run) = qs::lock_run(&mut *tx, id).await? else {
        return Ok(());
    };
    if run.state != "waiting_for_quota" {
        return tx.commit().await;
    }
    if let Some(started) = run.hold_started_at
        && (Utc::now() - started).to_std().unwrap_or_default() >= max_hold
    {
        let outcome = "Provider usage exhausted: still limited after maximum hold window.";
        let _ = qs::set_run_state(&mut *tx, id, "failed", Some(outcome), None).await?;
        let _ = qs::add_run_event(
            &mut *tx,
            id,
            "lifecycle",
            &json!({"state": "failed", "reason": "quota_hold_expired"}),
        )
        .await;
        let _ = vesper_runner::runs::recompute_agent_status(&mut tx, run.agent_id).await;
        return tx.commit().await;
    }
    let mut msg = QUOTA_RESUME_MESSAGE.to_owned();
    if run.harness_session_id.is_none() {
        let turns = qs::list_turns(&mut *tx, id).await?;
        if let Some(last) = turns.last() {
            msg = last.input_message.clone();
        }
    }
    let _ = qs::set_run_state(&mut *tx, id, "running", None, None).await?;
    let _ = qs::start_turn(&mut *tx, id, "resume", &msg, None).await?;
    let _ = qs::add_run_event(
        &mut *tx,
        id,
        "lifecycle",
        &json!({"state": "quota_resumed", "harness": run.harness, "attempt": run.hold_attempts}),
    )
    .await;
    let _ = vesper_runner::runs::recompute_agent_status(&mut tx, run.agent_id).await;
    tx.commit().await
}

/// Resolves workspace nixpkgs pins via Hydra (when due) and broadcasts any
/// updated revision to all connected runner nodes over the Node Link.
async fn tick_refresh_nixpkgs_pins(
    pool: &PgPool,
    resolver: Option<&dyn vesper_runner::vmdeps::ChannelResolver>,
    node_leases: &NodeLeaseCoordinator,
) {
    let Some(resolver) = resolver else {
        return;
    };
    let rows: Vec<(Uuid, String, Option<String>)> = match sqlx::query_as(
        "SELECT workspace_id, channel, rev FROM vm_deps_config \
         WHERE auto_update = true AND (last_checked_at IS NULL OR last_checked_at < now() - interval '6 hours') \
         LIMIT 8",
    )
    .fetch_all(pool)
    .await
    {
        Ok(r) => r,
        Err(_) => return,
    };
    for (ws_id, channel, current_rev) in rows {
        let Ok(resolved) = resolver.resolve_channel(&channel).await else {
            continue;
        };
        let _ = sqlx::query(
            "UPDATE vm_deps_config SET rev = $2, last_checked_at = now(), updated_at = now() \
             WHERE workspace_id = $1",
        )
        .bind(ws_id)
        .bind(&resolved)
        .execute(pool)
        .await;
        if current_rev.as_deref() != Some(resolved.as_str()) {
            node_leases.broadcast_nixpkgs_rev(ws_id, resolved).await;
        }
    }
}

/// Dispatches queued `vm_dependency_requests` onto capable connected nodes.
async fn tick_vm_deps_via_node(pool: &PgPool, node_jobs: &NodeJobDispatcher) {
    let rows: Vec<(Uuid, Uuid, Uuid, String, Vec<String>)> = match sqlx::query_as(
        "SELECT id, workspace_id, run_id, kind, packages \
         FROM vm_dependency_requests \
         WHERE state = 'approved' \
         ORDER BY created_at ASC LIMIT 4",
    )
    .fetch_all(pool)
    .await
    {
        Ok(r) => r,
        Err(_) => return,
    };

    for (req_id, ws_id, run_id, kind, packages) in rows {
        let job_kind = if kind == "docker" {
            NodeJobKind::DockerProxyStart
        } else {
            NodeJobKind::VmDepsInstall
        };
        if node_jobs.pick_capable_node(ws_id, job_kind).is_none() {
            continue;
        }
        let claimed: bool = sqlx::query_scalar(
            "UPDATE vm_dependency_requests SET state = 'installing', updated_at = now() \
             WHERE id = $1 AND state = 'approved' RETURNING true",
        )
        .bind(req_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .unwrap_or(false);
        if !claimed {
            continue;
        }

        let flake_ref: String = sqlx::query_scalar(
            "SELECT COALESCE(NULLIF(rev, ''), 'nixpkgs') FROM vm_deps_config WHERE workspace_id = $1",
        )
        .bind(ws_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| "nixpkgs".to_owned());

        let req = NodeJobRequest {
            job_id: format!("vmdep-{req_id}"),
            workspace_id: ws_id.to_string(),
            kind: job_kind,
            payload: json!({
                "run_id": run_id.to_string(),
                "workspace_id": ws_id.to_string(),
                "flake_ref": flake_ref,
                "packages": packages,
                "allow_unfree": false,
            }),
            secrets: BTreeMap::new(),
        };
        match node_jobs
            .dispatch(ws_id, req, None, Duration::from_secs(300))
            .await
        {
            Ok(res) if res.ok => {
                let _ = sqlx::query(
                    "UPDATE vm_dependency_requests SET state = 'installed', error = NULL, updated_at = now() WHERE id = $1",
                )
                .bind(req_id)
                .execute(pool)
                .await;
            }
            Ok(res) => {
                let err_msg = res.error.unwrap_or_else(|| "install failed".to_owned());
                let _ = sqlx::query(
                    "UPDATE vm_dependency_requests SET state = 'failed', error = $2, updated_at = now() WHERE id = $1",
                )
                .bind(req_id)
                .bind(&err_msg)
                .execute(pool)
                .await;
            }
            Err(err) => {
                let _ = sqlx::query(
                    "UPDATE vm_dependency_requests SET state = 'failed', error = $2, updated_at = now() WHERE id = $1",
                )
                .bind(req_id)
                .bind(err.to_string())
                .execute(pool)
                .await;
            }
        }
    }
}

/// Dispatches queued `runner_cache_jobs` (`prewarm_package`, `prune_cache`,
/// `prune_storage`) onto capable connected nodes.
async fn tick_cache_jobs_via_node(pool: &PgPool, node_jobs: &NodeJobDispatcher) {
    let rows: Vec<(Uuid, Uuid, String, serde_json::Value)> = match sqlx::query_as(
        "SELECT id, workspace_id, kind, payload \
         FROM runner_cache_jobs \
         WHERE state = 'queued' \
         ORDER BY created_at ASC LIMIT 4",
    )
    .fetch_all(pool)
    .await
    {
        Ok(r) => r,
        Err(_) => return,
    };

    for (job_id, ws_id, kind, payload) in rows {
        let job_kind = match kind.as_str() {
            "prewarm_package" => NodeJobKind::CachePrewarm,
            "prune_storage" => NodeJobKind::StoragePrune,
            _ => NodeJobKind::CachePrune,
        };
        if node_jobs.pick_capable_node(ws_id, job_kind).is_none() {
            continue;
        }
        let claimed: bool = sqlx::query_scalar(
            "UPDATE runner_cache_jobs SET state = 'running', updated_at = now() \
             WHERE id = $1 AND state = 'queued' RETURNING true",
        )
        .bind(job_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .unwrap_or(false);
        if !claimed {
            continue;
        }

        let req = NodeJobRequest {
            job_id: format!("cache-{job_id}"),
            workspace_id: ws_id.to_string(),
            kind: job_kind,
            payload,
            secrets: BTreeMap::new(),
        };
        match node_jobs
            .dispatch(ws_id, req, None, Duration::from_secs(300))
            .await
        {
            Ok(res) if res.ok => {
                let _ = sqlx::query(
                    "UPDATE runner_cache_jobs SET state = 'done', error = NULL, updated_at = now() WHERE id = $1",
                )
                .bind(job_id)
                .execute(pool)
                .await;
            }
            Ok(res) => {
                let msg = res.error.unwrap_or_else(|| "cache job failed".to_owned());
                let _ = sqlx::query(
                    "UPDATE runner_cache_jobs SET state = 'failed', error = $2, updated_at = now() WHERE id = $1",
                )
                .bind(job_id)
                .bind(&msg)
                .execute(pool)
                .await;
            }
            Err(err) => {
                let _ = sqlx::query(
                    "UPDATE runner_cache_jobs SET state = 'failed', error = $2, updated_at = now() WHERE id = $1",
                )
                .bind(job_id)
                .bind(err.to_string())
                .execute(pool)
                .await;
            }
        }
    }
}

/// Dispatches queued `harness_model_listings` onto capable connected nodes.
async fn tick_model_listings_via_node(
    pool: &PgPool,
    node_jobs: &NodeJobDispatcher,
    secret_box: Option<&Arc<SecretBox>>,
) {
    let rows: Vec<(Uuid, Uuid, String)> = match sqlx::query_as(
        "SELECT id, workspace_id, harness \
         FROM harness_model_listings \
         WHERE state = 'queued' \
         ORDER BY created_at ASC LIMIT 4",
    )
    .fetch_all(pool)
    .await
    {
        Ok(r) => r,
        Err(_) => return,
    };

    for (listing_id, ws_id, harness) in rows {
        if node_jobs
            .pick_capable_node(ws_id, NodeJobKind::ModelList)
            .is_none()
        {
            continue;
        }
        let claimed: bool = sqlx::query_scalar(
            "UPDATE harness_model_listings SET state = 'running', updated_at = now() \
             WHERE id = $1 AND state = 'queued' RETURNING true",
        )
        .bind(listing_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .unwrap_or(false);
        if !claimed {
            continue;
        }

        let mut secrets = BTreeMap::new();
        if let Some(sb) = secret_box {
            let secret_svc = vesper_db::secrets::Service::new(pool.clone(), Some(Arc::clone(sb)));
            let secret_name = match harness.as_str() {
                "claude-code" => "CLAUDE_CODE_OAUTH_TOKEN",
                "codex" => "CODEX_AUTH_JSON",
                "antigravity" => "ANTIGRAVITY_AUTH_BUNDLE",
                _ => "",
            };
            if !secret_name.is_empty()
                && let Ok(val) = secret_svc.reveal(ws_id, secret_name).await
                && !val.is_empty()
            {
                secrets.insert("login".to_owned(), val);
            }
        }

        let req = NodeJobRequest {
            job_id: format!("models-{listing_id}"),
            workspace_id: ws_id.to_string(),
            kind: NodeJobKind::ModelList,
            payload: json!({
                "claim": listing_id.to_string(),
                "harness": harness,
                "codex_scope": "",
            }),
            secrets,
        };
        match node_jobs
            .dispatch(ws_id, req, None, Duration::from_secs(90))
            .await
        {
            Ok(res) if res.ok => {
                let models = res
                    .output
                    .get("models")
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                let _ = sqlx::query(
                    "UPDATE harness_model_listings SET state = 'done', models = $2, error = NULL, updated_at = now() WHERE id = $1",
                )
                .bind(listing_id)
                .bind(&models)
                .execute(pool)
                .await;
            }
            Ok(res) => {
                let msg = res
                    .error
                    .unwrap_or_else(|| "model listing failed".to_owned());
                let _ = sqlx::query(
                    "UPDATE harness_model_listings SET state = 'failed', error = $2, updated_at = now() WHERE id = $1",
                )
                .bind(listing_id)
                .bind(&msg)
                .execute(pool)
                .await;
            }
            Err(err) => {
                let _ = sqlx::query(
                    "UPDATE harness_model_listings SET state = 'failed', error = $2, updated_at = now() WHERE id = $1",
                )
                .bind(listing_id)
                .bind(err.to_string())
                .execute(pool)
                .await;
            }
        }
    }
}

/// Dispatches queued `provider_usage_checks` onto capable connected nodes.
async fn tick_usage_checks_via_node(
    pool: &PgPool,
    node_jobs: &NodeJobDispatcher,
    secret_box: Option<&Arc<SecretBox>>,
    _usage_svc: Option<&vesper_runner::usage::Service>,
) {
    let rows: Vec<(Uuid, Uuid, String)> = match sqlx::query_as(
        "SELECT id, workspace_id, harness \
         FROM provider_usage_checks \
         WHERE state = 'queued' \
         ORDER BY created_at ASC LIMIT 2",
    )
    .fetch_all(pool)
    .await
    {
        Ok(r) => r,
        Err(_) => return,
    };

    for (check_id, ws_id, harness) in rows {
        if node_jobs
            .pick_capable_node(ws_id, NodeJobKind::UsageCheck)
            .is_none()
        {
            continue;
        }
        let claimed: bool = sqlx::query_scalar(
            "UPDATE provider_usage_checks SET state = 'running', updated_at = now() \
             WHERE id = $1 AND state = 'queued' RETURNING true",
        )
        .bind(check_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .unwrap_or(false);
        if !claimed {
            continue;
        }

        let mut secrets = BTreeMap::new();
        if let Some(sb) = secret_box {
            let secret_svc = vesper_db::secrets::Service::new(pool.clone(), Some(Arc::clone(sb)));
            let secret_name = match harness.as_str() {
                "claude-code" => "CLAUDE_CODE_OAUTH_TOKEN",
                "codex" => "CODEX_AUTH_JSON",
                "antigravity" => "ANTIGRAVITY_AUTH_BUNDLE",
                _ => "",
            };
            if !secret_name.is_empty()
                && let Ok(val) = secret_svc.reveal(ws_id, secret_name).await
                && !val.is_empty()
            {
                secrets.insert("login".to_owned(), val);
            }
        }

        let req = NodeJobRequest {
            job_id: format!("usage-{check_id}"),
            workspace_id: ws_id.to_string(),
            kind: NodeJobKind::UsageCheck,
            payload: json!({
                "claim": check_id.to_string(),
                "harness": harness,
                "codex_scope": "",
            }),
            secrets,
        };
        match node_jobs
            .dispatch(ws_id, req, None, Duration::from_secs(90))
            .await
        {
            Ok(res) if res.ok => {
                let status = res
                    .output
                    .get("status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("ok");
                let new_state = if status == "ok" { "done" } else { "failed" };
                let msg = res.output.get("message").and_then(|v| v.as_str());
                let _ = sqlx::query(
                    "UPDATE provider_usage_checks SET state = $2, error = $3, updated_at = now() WHERE id = $1",
                )
                .bind(check_id)
                .bind(new_state)
                .bind(msg)
                .execute(pool)
                .await;
            }
            Ok(res) => {
                let msg = res.error.unwrap_or_else(|| "usage check failed".to_owned());
                let _ = sqlx::query(
                    "UPDATE provider_usage_checks SET state = 'failed', error = $2, updated_at = now() WHERE id = $1",
                )
                .bind(check_id)
                .bind(&msg)
                .execute(pool)
                .await;
            }
            Err(err) => {
                let _ = sqlx::query(
                    "UPDATE provider_usage_checks SET state = 'failed', error = $2, updated_at = now() WHERE id = $1",
                )
                .bind(check_id)
                .bind(err.to_string())
                .execute(pool)
                .await;
            }
        }
    }
}

/// Expires idle chats in DB and asks owning runner nodes to remove ended workspaces.
async fn tick_workspace_cleanup_via_node(pool: &PgPool, node_jobs: &NodeJobDispatcher) {
    let rows: Vec<(Uuid, Uuid, Option<String>)> = match sqlx::query_as(
        "SELECT id, workspace_id, assigned_node_id \
         FROM runs \
         WHERE state IN ('completed', 'failed', 'stopped') \
           AND workspace_cleaned_at IS NULL \
           AND ended_at < now() - interval '1 hour' \
         ORDER BY ended_at ASC LIMIT 8",
    )
    .fetch_all(pool)
    .await
    {
        Ok(r) => r,
        Err(_) => return,
    };

    for (run_id, ws_id, assigned_node) in rows {
        let req = NodeJobRequest {
            job_id: format!("cleanup-{run_id}"),
            workspace_id: ws_id.to_string(),
            kind: NodeJobKind::WorkspaceCleanup,
            payload: json!({ "run_id": run_id.to_string() }),
            secrets: BTreeMap::new(),
        };
        let res = match assigned_node.as_deref().filter(|s| !s.is_empty()) {
            Some(node_id) => {
                node_jobs
                    .dispatch_to_node(node_id, req, None, Duration::from_secs(30))
                    .await
            }
            None => {
                node_jobs
                    .dispatch(ws_id, req, None, Duration::from_secs(30))
                    .await
            }
        };
        if matches!(res, Ok(r) if r.ok) {
            let _ = sqlx::query(
                "UPDATE runs SET workspace_cleaned_at = now(), updated_at = now() WHERE id = $1",
            )
            .bind(run_id)
            .execute(pool)
            .await;
        }
    }
}

/// Dispatches non-Gemini (`codex`, `antigravity`) chat image jobs to a capable
/// runner node over the Node Link.
pub struct NodeLinkChatImageRunner {
    node_jobs: Arc<NodeJobDispatcher>,
}

impl NodeLinkChatImageRunner {
    #[must_use]
    pub fn new(node_jobs: Arc<NodeJobDispatcher>) -> Self {
        Self { node_jobs }
    }
}

impl NodeChatImageRunner for NodeLinkChatImageRunner {
    fn generate_image<'a>(
        &'a self,
        engine: &'a str,
        job: &'a ChatImageJob,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<DirectChatImage, (String, String)>> {
        Box::pin(async move {
            let req = NodeJobRequest {
                job_id: format!("img-{}", job.id),
                workspace_id: job.workspace_id.to_string(),
                kind: NodeJobKind::ChatImage,
                payload: json!({
                    "engine": engine,
                    "prompt": job.prompt,
                    "run_id": job.run_id.to_string(),
                    "chat_id": job.chat_id.to_string(),
                    "reference_roles": job.reference_roles,
                }),
                secrets: BTreeMap::new(),
            };
            match self
                .node_jobs
                .dispatch(job.workspace_id, req, None, timeout)
                .await
            {
                Ok(res) if res.ok => {
                    let name = res
                        .output
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("generated.png")
                        .to_owned();
                    let content_type = res
                        .output
                        .get("content_type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("image/png")
                        .to_owned();
                    let data_hex = res
                        .output
                        .get("data_hex")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let data = decode_hex_bytes(data_hex).ok_or_else(|| {
                        (
                            IMAGE_FAIL_ERROR.to_owned(),
                            "node returned invalid image bytes".to_owned(),
                        )
                    })?;
                    Ok(DirectChatImage {
                        name,
                        content_type,
                        data,
                    })
                }
                Ok(res) => Err((
                    IMAGE_FAIL_ERROR.to_owned(),
                    res.error
                        .unwrap_or_else(|| engine_unavailable_reason(engine)),
                )),
                Err(NodeJobError::NoCapableNode { .. }) => Err((
                    IMAGE_FAIL_ERROR.to_owned(),
                    engine_unavailable_reason(engine),
                )),
                Err(err) => Err((IMAGE_FAIL_ERROR.to_owned(), err.to_string())),
            }
        })
    }
}

fn decode_hex_bytes(hex: &str) -> Option<Vec<u8>> {
    if hex.is_empty() || !hex.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    let bytes = hex.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let hi = (bytes[i] as char).to_digit(16)?;
        let lo = (bytes[i + 1] as char).to_digit(16)?;
        out.push(u8::try_from((hi << 4) | lo).ok()?);
        i += 2;
    }
    Some(out)
}
