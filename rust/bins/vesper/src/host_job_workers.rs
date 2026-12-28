//! Control-plane background workers that drive DB-only sweeps (held runs,
//! idle chat segment expiry, nixpkgs pin refreshes) and dispatch host-side jobs
//! (model listings, usage checks, sign-ins, VM deps, cache/storage jobs, ended
//! run workspace cleanup, and non-Gemini chat images) onto connected runner
//! nodes via [`NodeJobDispatcher`].
//!
//! `WorkspaceCleanup` is dispatched only for ended runs whose final checkpoint
//! succeeded (or that carried no repository), so unsaved work on a node is
//! never discarded here.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use futures_util::future::BoxFuture;
use serde_json::json;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::secrets::SecretBox;
use vesper_node_proto::{NodeJobKind, NodeJobRequest};
use vesper_realtime::node_jobs::{NodeJobDispatcher, NodeJobError};
use vesper_realtime::node_lease::NodeLeaseCoordinator;
use vesper_runner::chatmodels::store as qcm;
use vesper_runner::engine::chat_image_worker::{NodeChatImageRunner, engine_unavailable_reason};
use vesper_runner::engine::chat_images::{DirectChatImage, IMAGE_FAIL_ERROR};
use vesper_runner::engine::hold::QUOTA_RESUME_MESSAGE;
use vesper_runner::engine::prepare::codex_auth_scope;
use vesper_runner::engine::signin::{SecretStorer, SignInJobs, tick_node_sign_ins};
use vesper_runner::engine::usage_checks::{node_usage_result, settle_usage_check, usage_precheck};
use vesper_runner::store::models::ChatImageJob;
use vesper_runner::store::{runner as qr, runs as qs, vm_deps as qvd};
use vesper_runner::usage::ProbeError;
use vesper_runner::usage::store as qu;

/// Dependencies required by the control-plane host job workers.
pub struct HostJobWorkerDeps {
    pub pool: PgPool,
    pub node_leases: Arc<NodeLeaseCoordinator>,
    pub node_jobs: Arc<NodeJobDispatcher>,
    pub secret_box: Option<Arc<SecretBox>>,
    pub nixpkgs_resolver: Option<Arc<dyn vesper_runner::vmdeps::ChannelResolver>>,
    pub cancel: CancellationToken,
}

/// Spawns the control-plane background loop for held-run resumption, nixpkgs
/// pin broadcasts, and queued host-job dispatching over the Node Link.
pub fn spawn_host_job_workers(deps: HostJobWorkerDeps) -> tokio::task::JoinHandle<()> {
    // Ends with `deps.cancel`, like this loop.
    drop(spawn_node_storage_worker(
        deps.pool.clone(),
        Arc::clone(&deps.node_leases),
        Arc::clone(&deps.node_jobs),
        deps.cancel.clone(),
    ));
    tokio::spawn(async move {
        let mut fast = tokio::time::interval(Duration::from_secs(5));
        fast.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut slow = tokio::time::interval(Duration::from_secs(60));
        slow.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Sign-ins have a person waiting on them, so they poll faster.
        let mut sign_ins = tokio::time::interval(Duration::from_secs(1));
        sign_ins.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let sign_in_deps: Option<(Arc<dyn SignInJobs>, Arc<dyn SecretStorer>)> =
            deps.secret_box.as_ref().map(|sb| {
                (
                    Arc::clone(&deps.node_jobs) as Arc<dyn SignInJobs>,
                    crate::harness_creds::WorkspaceSecrets::new(
                        deps.pool.clone(),
                        Some(Arc::clone(sb)),
                    ) as Arc<dyn SecretStorer>,
                )
            });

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
                    )
                    .await;
                }
                _ = sign_ins.tick() => {
                    if let Some((jobs, store)) = &sign_in_deps {
                        tick_node_sign_ins(&deps.pool, jobs, store).await;
                    }
                }
                _ = slow.tick() => {
                    vesper_runner::engine::chat::expire_idle_chats_in_pool(
                        &deps.pool,
                        vesper_runner::engine::chat::DEFAULT_CHAT_IDLE_TTL,
                    )
                    .await;
                    tick_workspace_cleanup_via_node(
                        &deps.pool,
                        &deps.node_leases,
                        &deps.node_jobs,
                        vesper_runner::engine::storage::DEFAULT_FAILED_WORKSPACE_TTL,
                    )
                    .await;
                    tick_refresh_nixpkgs_pins(
                        &deps.pool,
                        deps.nixpkgs_resolver.as_deref(),
                        &deps.node_leases,
                    )
                    .await;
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
    let Ok(rows) = qvd::list_workspaces_vm_deps_config(pool).await else {
        return;
    };
    for row in rows {
        let mut cfg = row.vm_deps_config.clone();
        let auto_update = cfg
            .get("auto_update")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !auto_update {
            continue;
        }
        let channel = cfg
            .get("channel")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("nixos-unstable")
            .to_owned();
        let current_rev = cfg
            .get("nixpkgs_rev")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        let Ok(resolved) = resolver.resolve_channel(&channel).await else {
            continue;
        };
        if current_rev.as_deref() == Some(resolved.as_str()) {
            continue;
        }
        if let Some(obj) = cfg.as_object_mut() {
            obj.insert("nixpkgs_rev".to_owned(), json!(resolved));
        }
        let _ = qvd::set_workspace_vm_deps_config(pool, row.id, &cfg).await;
        node_leases.broadcast_nixpkgs_rev(row.id, resolved).await;
    }
}

/// Reclaims ended runs' workspaces on connected runner nodes advertising
/// `job:workspace_cleanup` once their work is safely checkpointed.
pub async fn tick_workspace_cleanup_via_node(
    pool: &PgPool,
    node_leases: &NodeLeaseCoordinator,
    node_jobs: &NodeJobDispatcher,
    failed_retention: Duration,
) {
    let cap = NodeJobKind::WorkspaceCleanup.capability();
    let capable_node_ids: Vec<String> = node_leases
        .all_connected_nodes()
        .into_iter()
        .filter(|n| {
            n.pinned_chat_id.is_none() && n.capabilities.iter().any(|c| c == cap || c == "job:*")
        })
        .map(|n| n.node_id)
        .collect();
    if capable_node_ids.is_empty() {
        return;
    }
    let failed_before = (!failed_retention.is_zero())
        .then(|| Utc::now() - chrono::Duration::from_std(failed_retention).unwrap_or_default());
    let rows = match qr::ended_node_runs_for_workspace_cleanup(
        pool,
        &capable_node_ids,
        failed_before,
    )
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(%err, "host_job_workers: list ended node runs for workspace cleanup");
            return;
        }
    };
    for row in rows {
        let run_id_str = row.run_id.to_string();
        if node_leases.node_holds_run(&row.node_id, &run_id_str) {
            continue;
        }
        let req = NodeJobRequest {
            job_id: format!("wsclean-{}-{}", row.run_id, Uuid::now_v7()),
            workspace_id: row.workspace_id.to_string(),
            kind: NodeJobKind::WorkspaceCleanup,
            payload: json!({ "run_id": run_id_str }),
            secrets: BTreeMap::new(),
        };
        match node_jobs
            .dispatch_to_node(&row.node_id, req, None, Duration::from_secs(60))
            .await
        {
            Ok(res) if res.ok => {
                let _ = qr::set_run_workspace_host_path(pool, row.run_id, None).await;
                let _ = qs::add_run_event(
                    pool,
                    row.run_id,
                    "lifecycle",
                    &json!({
                        "state": "workspace_cleaned",
                        "node_id": row.node_id,
                    }),
                )
                .await;
            }
            Ok(res) => {
                tracing::debug!(
                    run = %row.run_id,
                    node_id = %row.node_id,
                    error = ?res.error,
                    "workspace cleanup refused or failed; will retry"
                );
            }
            Err(err) => {
                tracing::debug!(
                    run = %row.run_id,
                    node_id = %row.node_id,
                    %err,
                    "dispatch workspace cleanup failed; will retry"
                );
            }
        }
    }
}

/// How long a workspace a node kept for unsaved work waits before it is
/// checked again: by then its commits may have been pushed.
pub const KEPT_WORKSPACE_RECHECK: Duration = Duration::from_secs(12 * 3600);

/// How old an unknown run directory must be before the scheduled orphan
/// prune removes it, as the host sweeps' `ORPHAN_DIR_GRACE`.
pub const SCHEDULED_PRUNE_MIN_AGE: Duration = vesper_runner::engine::storage::ORPHAN_DIR_GRACE;

/// Release checks per pass: each may boot a microVM, so a pass stays short.
const RELEASES_PER_PASS: i64 = 8;

/// Nodes the storage loop serves: connected, not pinned to one chat, and
/// advertising `job:workspace_release`. `vesper app`'s own nodes don't: its
/// runner's host sweeps look after their storage.
fn release_capable_nodes(node_leases: &NodeLeaseCoordinator) -> Vec<(String, Uuid)> {
    let cap = NodeJobKind::WorkspaceRelease.capability();
    node_leases
        .all_connected_nodes()
        .into_iter()
        .filter(|n| {
            n.pinned_chat_id.is_none() && n.capabilities.iter().any(|c| c == cap || c == "job:*")
        })
        .map(|n| (n.node_id, n.workspace_id))
        .collect()
}

/// Frees ended runs' workspaces that [`tick_workspace_cleanup_via_node`]
/// leaves because no checkpoint vouches for them, on nodes that check for
/// unsaved work first (`job:workspace_release`). A removed or missing
/// workspace is recorded as `workspace_cleaned`; one holding unsaved work as
/// `workspace_kept` with the places, rechecked after
/// [`KEPT_WORKSPACE_RECHECK`] or the run's next turn.
pub async fn tick_workspace_release_via_node(
    pool: &PgPool,
    node_leases: &NodeLeaseCoordinator,
    node_jobs: &NodeJobDispatcher,
    failed_retention: Duration,
) {
    let node_ids: Vec<String> = release_capable_nodes(node_leases)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    if node_ids.is_empty() {
        return;
    }
    let ago = |d: Duration| Utc::now() - chrono::Duration::from_std(d).unwrap_or_default();
    let failed_before = (!failed_retention.is_zero()).then(|| ago(failed_retention));
    let rows = match qr::ended_node_runs_for_workspace_release(
        pool,
        &node_ids,
        failed_before,
        ago(KEPT_WORKSPACE_RECHECK),
        RELEASES_PER_PASS,
    )
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(%err, "host_job_workers: list ended node runs for workspace release");
            return;
        }
    };
    for row in rows {
        let run_id = row.run_id.to_string();
        if node_leases.node_holds_run(&row.node_id, &run_id) {
            continue;
        }
        let trusted_commits = match qr::chat_pushed_commits(pool, row.run_id).await {
            Ok(shas) => shas,
            Err(err) => {
                tracing::warn!(run = %row.run_id, %err, "host_job_workers: load pushed commits");
                continue;
            }
        };
        let payload = vesper_node_proto::WorkspaceReleaseRequest {
            run_id: run_id.clone(),
            trusted_commits,
        };
        let req = NodeJobRequest {
            job_id: format!("wsrelease-{}-{}", row.run_id, Uuid::now_v7()),
            workspace_id: row.workspace_id.to_string(),
            kind: NodeJobKind::WorkspaceRelease,
            payload: serde_json::to_value(&payload).unwrap_or_default(),
            secrets: BTreeMap::new(),
        };
        // Booting a stopped microVM for the check takes a while.
        let res = node_jobs
            .dispatch_to_node(&row.node_id, req, None, Duration::from_secs(300))
            .await;
        let outcome = match res {
            Ok(res) if res.ok => {
                serde_json::from_value::<vesper_node_proto::WorkspaceReleaseOutcome>(res.output)
            }
            Ok(res) => {
                tracing::debug!(
                    run = %row.run_id,
                    node_id = %row.node_id,
                    error = ?res.error,
                    "workspace release refused or failed; will retry"
                );
                continue;
            }
            Err(err) => {
                tracing::debug!(
                    run = %row.run_id,
                    node_id = %row.node_id,
                    %err,
                    "dispatch workspace release failed; will retry"
                );
                continue;
            }
        };
        let (removed, event) = match outcome {
            Ok(o) if o.removed || o.missing => (
                true,
                json!({
                    "state": "workspace_cleaned",
                    "node_id": row.node_id,
                    "via": "release",
                }),
            ),
            Ok(o) if !o.kept.is_empty() => (
                false,
                json!({
                    "state": "workspace_kept",
                    "node_id": row.node_id,
                    "files": o.kept,
                }),
            ),
            // Neither removed nor kept: nothing to record, try again later.
            Ok(_) => continue,
            Err(err) => {
                tracing::warn!(run = %row.run_id, %err, "workspace release: bad outcome");
                continue;
            }
        };
        if removed {
            let _ = qr::set_run_workspace_host_path(pool, row.run_id, None).await;
        }
        if let Err(err) = qs::add_run_event(pool, row.run_id, "lifecycle", &event).await {
            tracing::warn!(run = %row.run_id, %err, "host_job_workers: record workspace release");
        }
    }
}

/// Removes run directories no run accounts for (rows gone, or ended and
/// cleaned on every node that held them) from each node the storage loop
/// serves, skipping ones younger than [`SCHEDULED_PRUNE_MIN_AGE`]. Nothing
/// else reaps those on a node that answers to a remote control plane.
pub async fn tick_orphan_prune_via_node(
    pool: &PgPool,
    node_leases: &NodeLeaseCoordinator,
    node_jobs: &NodeJobDispatcher,
) {
    let prune_cap = NodeJobKind::StoragePrune.capability();
    let nodes = release_capable_nodes(node_leases);
    for (node_id, workspace_id) in nodes {
        let can_prune = node_leases.connected_node(&node_id).is_some_and(|n| {
            n.capabilities
                .iter()
                .any(|c| c == prune_cap || c == "job:*")
        });
        if !can_prune {
            continue;
        }
        // Read right before dispatch, so a run created since is either in
        // it or too new to prune.
        let active_run_ids = match qr::non_orphan_run_ids_for_workspace(pool, workspace_id).await {
            Ok(ids) => ids,
            Err(err) => {
                tracing::warn!(%err, %node_id, "host_job_workers: load runs for orphan prune");
                continue;
            }
        };
        let req = NodeJobRequest {
            job_id: format!("orphanprune-{node_id}-{}", Uuid::now_v7()),
            workspace_id: workspace_id.to_string(),
            kind: NodeJobKind::StoragePrune,
            payload: json!({
                "target": "orphans",
                "active_run_ids": active_run_ids,
                vesper_node_proto::STORAGE_PRUNE_MIN_AGE_SECS: SCHEDULED_PRUNE_MIN_AGE.as_secs(),
            }),
            secrets: BTreeMap::new(),
        };
        match node_jobs
            .dispatch_to_node(&node_id, req, None, Duration::from_secs(300))
            .await
        {
            Ok(res) if res.ok => {
                let removed = res
                    .output
                    .get("removed")
                    .and_then(serde_json::Value::as_u64);
                if removed.is_some_and(|n| n > 0) {
                    tracing::info!(
                        %node_id,
                        removed,
                        freed_bytes = res.output.get("freed_bytes").and_then(serde_json::Value::as_u64),
                        "pruned orphaned run directories"
                    );
                }
            }
            Ok(res) => {
                tracing::debug!(%node_id, error = ?res.error, "orphan prune failed; will retry");
            }
            Err(err) => {
                tracing::debug!(%node_id, %err, "dispatch orphan prune failed; will retry");
            }
        }
    }
}

/// Runs [`tick_workspace_release_via_node`] every minute and
/// [`tick_orphan_prune_via_node`] every ten, apart from the other host job
/// loops: a release check may boot a microVM and take minutes.
fn spawn_node_storage_worker(
    pool: PgPool,
    node_leases: Arc<NodeLeaseCoordinator>,
    node_jobs: Arc<NodeJobDispatcher>,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut release = tokio::time::interval(Duration::from_secs(60));
        release.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut prune = tokio::time::interval(Duration::from_secs(10 * 60));
        prune.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                () = cancel.cancelled() => return,
                _ = release.tick() => {
                    tick_workspace_release_via_node(
                        &pool,
                        &node_leases,
                        &node_jobs,
                        vesper_runner::engine::storage::DEFAULT_FAILED_WORKSPACE_TTL,
                    )
                    .await;
                }
                _ = prune.tick() => {
                    tick_orphan_prune_via_node(&pool, &node_leases, &node_jobs).await;
                }
            }
        }
    })
}

/// Dispatches approved `vm_dependency_requests` onto capable connected nodes.
async fn tick_vm_deps_via_node(pool: &PgPool, node_jobs: &NodeJobDispatcher) {
    for _ in 0..4 {
        let Ok(Some(req_row)) = qvd::claim_approved_vm_dependency_request(pool).await else {
            break;
        };
        let ws_id = req_row.workspace_id;
        let job_kind = if req_row.kind == "docker" || req_row.capability == "vm:docker" {
            NodeJobKind::DockerProxyStart
        } else {
            NodeJobKind::VmDepsInstall
        };
        let run_id_str = req_row
            .run_id
            .map(|r| r.to_string())
            .unwrap_or_else(|| req_row.chat_id.to_string());
        let flake_ref = if req_row.flake_ref.trim().is_empty() {
            "nixpkgs".to_owned()
        } else {
            req_row.flake_ref.clone()
        };

        let req = NodeJobRequest {
            job_id: format!("vmdep-{}", req_row.id),
            workspace_id: ws_id.to_string(),
            kind: job_kind,
            payload: json!({
                "run_id": run_id_str,
                "workspace_id": ws_id.to_string(),
                "flake_ref": flake_ref,
                "packages": req_row.packages,
                "allow_unfree": req_row.capability == "vm:unfree",
            }),
            secrets: BTreeMap::new(),
        };
        match node_jobs
            .dispatch(ws_id, req, None, Duration::from_secs(300))
            .await
        {
            Ok(res) if res.ok => {
                let _ =
                    qvd::finish_vm_dependency_request(pool, req_row.id, "installed", &res.output)
                        .await;
            }
            Ok(res) => {
                let err_msg = res.error.unwrap_or_else(|| "install failed".to_owned());
                let _ = qvd::finish_vm_dependency_request(
                    pool,
                    req_row.id,
                    "failed",
                    &json!({ "error": err_msg }),
                )
                .await;
            }
            Err(err) => {
                let _ = qvd::finish_vm_dependency_request(
                    pool,
                    req_row.id,
                    "failed",
                    &json!({ "error": err.to_string() }),
                )
                .await;
            }
        }
    }
}

/// Dispatches queued `runner_cache_jobs` (`prewarm_package`, `prune_cache`,
/// `prune_storage`) onto capable connected nodes.
async fn tick_cache_jobs_via_node(pool: &PgPool, node_jobs: &NodeJobDispatcher) {
    for _ in 0..4 {
        let Ok(Some(job_row)) = qvd::claim_runner_cache_job(pool).await else {
            break;
        };
        let ws_id = job_row.workspace_id;
        let job_kind = match job_row.op.as_str() {
            "prewarm_package" => NodeJobKind::CachePrewarm,
            "prune_storage" => NodeJobKind::StoragePrune,
            _ => NodeJobKind::CachePrune,
        };
        let packages: Vec<String> = if job_row.target.trim().is_empty() {
            Vec::new()
        } else {
            vec![job_row.target.clone()]
        };
        let active_run_ids = if job_kind == NodeJobKind::StoragePrune {
            match qr::non_orphan_run_ids_for_workspace(pool, ws_id).await {
                Ok(ids) => ids,
                Err(err) => {
                    let _ = qvd::finish_runner_cache_job(
                        pool,
                        job_row.id,
                        "failed",
                        &json!({}),
                        &format!("load active run ids for storage prune: {err}"),
                    )
                    .await;
                    continue;
                }
            }
        } else {
            Vec::new()
        };
        let req = NodeJobRequest {
            job_id: format!("cache-{}", job_row.id),
            workspace_id: ws_id.to_string(),
            kind: job_kind,
            payload: json!({
                "op": job_row.op,
                "kind": job_row.target,
                "target": job_row.target,
                "flake_ref": job_row.flake_ref,
                "packages": packages,
                "active_run_ids": active_run_ids,
            }),
            secrets: BTreeMap::new(),
        };
        match node_jobs
            .dispatch(ws_id, req, None, Duration::from_secs(300))
            .await
        {
            Ok(res) if res.ok => {
                let _ =
                    qvd::finish_runner_cache_job(pool, job_row.id, "done", &res.output, "").await;
            }
            Ok(res) => {
                let msg = res.error.unwrap_or_else(|| "cache job failed".to_owned());
                let _ = qvd::finish_runner_cache_job(pool, job_row.id, "failed", &json!({}), &msg)
                    .await;
            }
            Err(err) => {
                let _ = qvd::finish_runner_cache_job(
                    pool,
                    job_row.id,
                    "failed",
                    &json!({}),
                    &err.to_string(),
                )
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
    for _ in 0..4 {
        let Ok(Some(listing)) =
            qcm::claim_model_listing(pool, Some("node-link-control-plane")).await
        else {
            break;
        };
        let ws_id = listing.workspace_id;
        let mut secrets = BTreeMap::new();
        if let Some(sb) = secret_box {
            let secret_svc = vesper_db::secrets::Service::new(pool.clone(), Some(Arc::clone(sb)));
            let secret_name = vesper_runner::chatmodels::key_secret(&listing.harness);
            if !secret_name.is_empty()
                && let Ok(val) = secret_svc.reveal(ws_id, secret_name).await
                && !val.is_empty()
            {
                secrets.insert("login".to_owned(), val);
            }
        }
        let claim_str = listing
            .claim_id
            .map(|c| c.to_string())
            .unwrap_or_else(|| Uuid::now_v7().to_string());
        let harness = listing.harness.clone();
        let req = NodeJobRequest {
            job_id: format!("models-{claim_str}"),
            workspace_id: ws_id.to_string(),
            kind: NodeJobKind::ModelList,
            payload: json!({
                "claim": claim_str,
                "harness": listing.harness,
                "codex_scope": "",
            }),
            secrets,
        };
        match node_jobs
            .dispatch_for_harness(ws_id, &harness, req, None, Duration::from_secs(90))
            .await
        {
            Ok(res) if res.ok => {
                let models = res
                    .output
                    .get("models")
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                let _ = qcm::finish_model_listing(pool, listing.claim_id, &models).await;
            }
            Ok(res) => {
                let msg = res
                    .error
                    .unwrap_or_else(|| "model listing failed".to_owned());
                let _ = qcm::fail_model_listing(pool, listing.claim_id, &msg).await;
            }
            Err(err) => {
                let _ = qcm::fail_model_listing(pool, listing.claim_id, &err.to_string()).await;
            }
        }
    }
}

/// Dispatches queued `harness_usage_checks` onto capable connected nodes and
/// saves what they report, as the retired database-backed runner did.
async fn tick_usage_checks_via_node(
    pool: &PgPool,
    node_jobs: &NodeJobDispatcher,
    secret_box: Option<&Arc<SecretBox>>,
) {
    for _ in 0..2 {
        let check = match qu::claim_usage_check(pool, Some("node-link-control-plane")).await {
            Ok(Some(check)) => check,
            Ok(None) => break,
            Err(err) => {
                tracing::warn!(%err, "claim usage check");
                break;
            }
        };
        let ws_id = check.workspace_id;
        let login = match secret_box {
            Some(sb) => {
                vesper_db::secrets::Service::new(pool.clone(), Some(Arc::clone(sb)))
                    .reveal(ws_id, vesper_runner::chatmodels::key_secret(&check.harness))
                    .await
            }
            None => Err(AppError::internal("secrets are not configured")),
        };
        let result = match usage_precheck(&check.harness, &login) {
            Some(r) => r,
            None => {
                let claim_str = check
                    .claim_id
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| Uuid::now_v7().to_string());
                let mut secrets = BTreeMap::new();
                secrets.insert(
                    "login".to_owned(),
                    login.as_deref().unwrap_or_default().to_owned(),
                );
                let req = NodeJobRequest {
                    job_id: format!("usage-{claim_str}"),
                    workspace_id: ws_id.to_string(),
                    kind: NodeJobKind::UsageCheck,
                    payload: json!({
                        "claim": claim_str,
                        "harness": check.harness,
                        "codex_scope": codex_auth_scope(ws_id, None),
                    }),
                    secrets,
                };
                match node_jobs
                    .dispatch_for_harness(ws_id, &check.harness, req, None, Duration::from_secs(90))
                    .await
                {
                    Ok(res) => node_usage_result(
                        &check.harness,
                        res.ok,
                        &res.output,
                        res.error.as_deref(),
                        Utc::now(),
                    ),
                    Err(err) => Err(ProbeError::Failed(err.to_string())),
                }
            }
        };
        let login = login.unwrap_or_default();
        let _ = tokio::time::timeout(
            Duration::from_secs(10),
            settle_usage_check(pool, &check, &login, result),
        )
        .await;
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
