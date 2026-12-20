//! Removing ended or orphaned run workspaces from a node
//! ([`NodeJobKind::WorkspaceCleanup`](vesper_node_proto::NodeJobKind) and
//! [`NodeJobKind::StoragePrune`](vesper_node_proto::NodeJobKind)), and
//! the per-run gate that keeps removal away from the turns using that workspace.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};
use vesper_node_proto::{NodeJobRequest, NodeJobResult};

use crate::executor::ProcessTurnExecutor;
use crate::jobs::{BoxNodeFuture, NodeJobContext, NodeJobHandler};

/// Per-run gate between the turns and turn jobs that use a run's workspace
/// (shared holders) and the job that removes it (the exclusive one). A
/// removal never waits: it is refused while any turn of the run runs here. A
/// turn that starts during a removal waits for it, then finds no workspace
/// and builds a fresh one, as on a node that never held the run.
#[derive(Debug, Clone, Default)]
pub struct RunWorkspaceLocks(Arc<Mutex<HashMap<String, Arc<RwLock<()>>>>>);

/// Held by a turn while it uses its run's workspace.
pub struct RunWorkspaceUse {
    _guard: OwnedRwLockReadGuard<()>,
}

/// Held while a run's workspace is being removed.
pub struct RunWorkspaceRemoval {
    _guard: OwnedRwLockWriteGuard<()>,
}

impl RunWorkspaceLocks {
    fn lock_for(&self, run_id: &str) -> Arc<RwLock<()>> {
        let mut locks = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // A lock nobody holds is only the map's: drop it so the map stays as
        // small as the runs in use here.
        locks.retain(|_, l| Arc::strong_count(l) > 1);
        Arc::clone(locks.entry(run_id.to_owned()).or_default())
    }

    /// Marks `run_id`'s workspace in use until the guard drops, waiting out
    /// a removal in progress.
    pub async fn enter(&self, run_id: &str) -> RunWorkspaceUse {
        RunWorkspaceUse {
            _guard: self.lock_for(run_id).read_owned().await,
        }
    }

    /// Claims `run_id`'s workspace for removal, or `None` while a turn of
    /// the run uses it.
    #[must_use]
    pub fn try_remove(&self, run_id: &str) -> Option<RunWorkspaceRemoval> {
        self.lock_for(run_id)
            .try_write_owned()
            .ok()
            .map(|guard| RunWorkspaceRemoval { _guard: guard })
    }
}

/// [`NodeJobHandler`] for `WorkspaceCleanup` on process, bwrap and contained
/// nodes: removes `<data_dir>/workspaces/<run_id>` and the run's dependency
/// cache `<data_dir>/cache/runs/<run_id>`. The control plane sends it only for
/// ended runs whose last checkpoint succeeded, so nothing unsaved is lost.
pub struct ProcessWorkspaceCleanupHandler {
    executor: Arc<ProcessTurnExecutor>,
}

impl ProcessWorkspaceCleanupHandler {
    #[must_use]
    pub fn new(executor: Arc<ProcessTurnExecutor>) -> Self {
        Self { executor }
    }
}

impl NodeJobHandler for ProcessWorkspaceCleanupHandler {
    fn handle(&self, _ctx: NodeJobContext, req: NodeJobRequest) -> BoxNodeFuture<NodeJobResult> {
        let executor = Arc::clone(&self.executor);
        Box::pin(async move {
            let err_out = |msg: String| NodeJobResult {
                job_id: req.job_id.clone(),
                kind: req.kind,
                ok: false,
                output: serde_json::Value::Null,
                error: Some(msg),
            };
            let Some(run_id) = req.payload.get("run_id").and_then(|v| v.as_str()) else {
                return err_out("workspace_cleanup missing run_id".into());
            };
            let workspace = match executor.workspace_dir_for_run(run_id) {
                // Only the exact segment: turns key their lock by the raw id.
                Ok(dir) if dir.file_name().is_some_and(|n| n == run_id) => dir,
                Ok(_) => return err_out(format!("invalid run_id {run_id:?}")),
                Err(err) => return err_out(err.to_string()),
            };
            let cache = executor.run_cache_dir(run_id);
            let Some(_removal) = executor.run_locks().try_remove(run_id) else {
                return err_out(format!("run {run_id} has a turn running on this node"));
            };
            // A warm harness process would answer the next turn from a
            // directory that no longer exists.
            executor.invalidate_session(run_id);
            let removed = tokio::task::spawn_blocking(move || {
                remove_dir_if_present(&workspace)?;
                remove_dir_if_present(&cache)
            })
            .await;
            match removed {
                Ok(Ok(())) => NodeJobResult {
                    job_id: req.job_id.clone(),
                    kind: req.kind,
                    ok: true,
                    output: serde_json::json!({ "removed": run_id }),
                    error: None,
                },
                Ok(Err(err)) => err_out(format!("remove workspace of run {run_id}: {err}")),
                Err(err) => err_out(format!("workspace_cleanup join error: {err}")),
            }
        })
    }
}

fn remove_dir_if_present(dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

fn dir_size_bytes(dir: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return 0;
    };
    if meta.is_file() || meta.file_type().is_symlink() {
        return meta.len();
    }
    if !meta.is_dir() {
        return 0;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        total = total.saturating_add(dir_size_bytes(&entry.path()));
    }
    total
}

fn list_direct_child_dirs(root: &Path) -> BTreeSet<String> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return BTreeSet::new();
    };
    let mut out = BTreeSet::new();
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|ft| ft.is_dir())
            && let Some(name) = entry.file_name().to_str()
            && !name.is_empty()
        {
            out.insert(name.to_owned());
        }
    }
    out
}

/// [`NodeJobHandler`] for `StoragePrune` on process, bwrap, contained and host
/// nodes: removes orphaned `<data_dir>/workspaces/<run_id>` and
/// `<data_dir>/cache/runs/<run_id>` directories that are neither in
/// `active_run_ids` nor currently held by an in-flight turn/job on this node.
pub struct ProcessStoragePruneHandler {
    executor: Arc<ProcessTurnExecutor>,
}

impl ProcessStoragePruneHandler {
    #[must_use]
    pub fn new(executor: Arc<ProcessTurnExecutor>) -> Self {
        Self { executor }
    }
}

impl NodeJobHandler for ProcessStoragePruneHandler {
    fn handle(&self, _ctx: NodeJobContext, req: NodeJobRequest) -> BoxNodeFuture<NodeJobResult> {
        let executor = Arc::clone(&self.executor);
        Box::pin(async move {
            let err_out = |msg: String| NodeJobResult {
                job_id: req.job_id.clone(),
                kind: req.kind,
                ok: false,
                output: serde_json::Value::Null,
                error: Some(msg),
            };
            let target = req
                .payload
                .get("target")
                .or_else(|| req.payload.get("kind"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let (prune_workspaces, prune_run_caches) = match target.as_str() {
                "" | "orphans" | "idle_vm_disks" | "all" => (true, true),
                "cache_crates" | "cache_build" | "cache_git" | "cache_nix" | "cache_all" => {
                    (false, true)
                }
                "legacy_macos" | "mac_sandbox" => (false, false),
                other => return err_out(format!("unknown prune_storage target {other:?}")),
            };
            let active_run_ids: HashSet<String> = req
                .payload
                .get("active_run_ids")
                .and_then(|v| serde_json::from_value::<Vec<String>>(v.clone()).ok())
                .unwrap_or_default()
                .into_iter()
                .collect();

            let swept = tokio::task::spawn_blocking(move || -> std::io::Result<(u64, usize)> {
                let mut candidates = BTreeSet::new();
                if prune_workspaces {
                    candidates.extend(list_direct_child_dirs(&executor.workspaces_dir()));
                }
                if prune_run_caches {
                    candidates.extend(list_direct_child_dirs(&executor.runs_cache_dir()));
                }

                let mut freed_bytes = 0u64;
                let mut removed = 0usize;
                for run_id in candidates {
                    if active_run_ids.contains(&run_id) {
                        continue;
                    }
                    let Ok(ws_dir) = executor.workspace_dir_for_run(&run_id) else {
                        continue;
                    };
                    if ws_dir.file_name().is_none_or(|n| n != run_id.as_str()) {
                        continue;
                    }
                    let Some(_removal) = executor.run_locks().try_remove(&run_id) else {
                        continue;
                    };
                    executor.invalidate_session(&run_id);
                    let cache_dir = executor.run_cache_dir(&run_id);
                    let mut removed_any = false;
                    if prune_workspaces && ws_dir.exists() {
                        freed_bytes = freed_bytes.saturating_add(dir_size_bytes(&ws_dir));
                        remove_dir_if_present(&ws_dir)?;
                        removed_any = true;
                    }
                    if prune_run_caches && cache_dir.exists() {
                        freed_bytes = freed_bytes.saturating_add(dir_size_bytes(&cache_dir));
                        remove_dir_if_present(&cache_dir)?;
                        removed_any = true;
                    }
                    if removed_any {
                        removed += 1;
                    }
                }
                Ok((freed_bytes, removed))
            })
            .await;

            match swept {
                Ok(Ok((freed_bytes, removed))) => NodeJobResult {
                    job_id: req.job_id.clone(),
                    kind: req.kind,
                    ok: true,
                    output: serde_json::json!({
                        "freed_bytes": freed_bytes,
                        "removed": removed,
                    }),
                    error: None,
                },
                Ok(Err(err)) => err_out(format!("storage_prune failed: {err}")),
                Err(err) => err_out(format!("storage_prune join error: {err}")),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use tokio::sync::mpsc;
    use tokio_util::sync::CancellationToken;
    use vesper_node_proto::NodeJobKind;

    use super::*;
    use crate::link::ProcessTurnExecutorConfig;

    fn job_ctx() -> NodeJobContext {
        let (event_tx, _event_rx) = mpsc::unbounded_channel();
        let (_input_tx, input_rx) = mpsc::unbounded_channel();
        NodeJobContext::new(
            "job-clean-1".into(),
            NodeJobKind::WorkspaceCleanup,
            CancellationToken::new(),
            input_rx,
            event_tx,
        )
    }

    fn cleanup_req(run_id: &str) -> NodeJobRequest {
        NodeJobRequest {
            job_id: "job-clean-1".into(),
            workspace_id: "ws-1".into(),
            kind: NodeJobKind::WorkspaceCleanup,
            payload: serde_json::json!({ "run_id": run_id }),
            secrets: BTreeMap::new(),
        }
    }

    #[tokio::test]
    async fn removes_ended_workspace_and_run_cache_and_is_idempotent() {
        let tmp = tempfile::tempdir().unwrap();
        let exec = Arc::new(ProcessTurnExecutor::new(
            ProcessTurnExecutorConfig::from_env(tmp.path()),
            None,
        ));
        let run_id = "019a0000-0000-7000-8000-000000000001";
        let ws = exec.workspace_dir_for_run(run_id).unwrap();
        let cache = exec.run_cache_dir(run_id);
        let sibling = exec
            .workspace_dir_for_run("019a0000-0000-7000-8000-000000000002")
            .unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("out.txt"), "done").unwrap();
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("dep.rlib"), "cached").unwrap();
        std::fs::create_dir_all(&sibling).unwrap();

        let handler = ProcessWorkspaceCleanupHandler::new(Arc::clone(&exec));
        let first = handler.handle(job_ctx(), cleanup_req(run_id)).await;
        assert!(first.ok, "{first:?}");
        assert!(!ws.exists());
        assert!(!cache.exists());
        assert!(sibling.exists(), "sibling run workspace must stay intact");

        let second = handler.handle(job_ctx(), cleanup_req(run_id)).await;
        assert!(
            second.ok,
            "repeating cleanup must be idempotent: {second:?}"
        );
    }

    #[tokio::test]
    async fn refuses_removal_while_turn_holds_workspace_and_rejects_traversal_ids() {
        let tmp = tempfile::tempdir().unwrap();
        let exec = Arc::new(ProcessTurnExecutor::new(
            ProcessTurnExecutorConfig::from_env(tmp.path()),
            None,
        ));
        let run_id = "019a0000-0000-7000-8000-000000000099";
        let ws = exec.workspace_dir_for_run(run_id).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("live.txt"), "in-progress").unwrap();

        let handler = ProcessWorkspaceCleanupHandler::new(Arc::clone(&exec));
        let guard = exec.run_locks().enter(run_id).await;
        let busy = handler.handle(job_ctx(), cleanup_req(run_id)).await;
        assert!(!busy.ok);
        assert!(
            busy.error
                .as_deref()
                .unwrap_or_default()
                .contains("has a turn running"),
            "{busy:?}"
        );
        assert!(ws.join("live.txt").is_file());

        drop(guard);
        for bad in ["", "../escape", "a/b", "."] {
            let res = handler.handle(job_ctx(), cleanup_req(bad)).await;
            assert!(!res.ok, "must reject {bad:?}");
        }

        let cleaned = handler.handle(job_ctx(), cleanup_req(run_id)).await;
        assert!(cleaned.ok, "{cleaned:?}");
        assert!(!ws.exists());
    }

    #[tokio::test]
    async fn storage_prune_removes_only_orphans_not_active_or_locked_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let exec = Arc::new(ProcessTurnExecutor::new(
            ProcessTurnExecutorConfig::from_env(tmp.path()),
            None,
        ));
        let orphan = "019a0000-0000-7000-8000-000000000010";
        let active = "019a0000-0000-7000-8000-000000000011";
        let locked = "019a0000-0000-7000-8000-000000000012";

        for id in [orphan, active, locked] {
            let ws = exec.workspace_dir_for_run(id).unwrap();
            let cache = exec.run_cache_dir(id);
            std::fs::create_dir_all(&ws).unwrap();
            std::fs::write(ws.join("payload.bin"), vec![b'x'; 128]).unwrap();
            std::fs::create_dir_all(&cache).unwrap();
            std::fs::write(cache.join("dep.bin"), vec![b'y'; 64]).unwrap();
        }

        let _in_flight = exec.run_locks().enter(locked).await;
        let handler = ProcessStoragePruneHandler::new(Arc::clone(&exec));

        let bad = handler
            .handle(
                job_ctx(),
                NodeJobRequest {
                    job_id: "prune-bad".into(),
                    workspace_id: "ws-1".into(),
                    kind: NodeJobKind::StoragePrune,
                    payload: serde_json::json!({ "target": "bogus_target" }),
                    secrets: BTreeMap::new(),
                },
            )
            .await;
        assert!(!bad.ok);

        let res = handler
            .handle(
                job_ctx(),
                NodeJobRequest {
                    job_id: "prune-1".into(),
                    workspace_id: "ws-1".into(),
                    kind: NodeJobKind::StoragePrune,
                    payload: serde_json::json!({
                        "target": "orphans",
                        "active_run_ids": [active],
                    }),
                    secrets: BTreeMap::new(),
                },
            )
            .await;
        assert!(res.ok, "{res:?}");
        assert_eq!(res.output["removed"], 1);
        assert!(res.output["freed_bytes"].as_u64().unwrap_or(0) >= 192);
        assert!(!exec.workspace_dir_for_run(orphan).unwrap().exists());
        assert!(!exec.run_cache_dir(orphan).exists());
        assert!(exec.workspace_dir_for_run(active).unwrap().exists());
        assert!(exec.run_cache_dir(active).exists());
        assert!(exec.workspace_dir_for_run(locked).unwrap().exists());
        assert!(exec.run_cache_dir(locked).exists());
    }
}
