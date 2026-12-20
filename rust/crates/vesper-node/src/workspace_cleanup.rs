//! Removing an ended run's workspace from a node
//! ([`NodeJobKind::WorkspaceCleanup`](vesper_node_proto::NodeJobKind)), and
//! the per-run gate that keeps it away from the turns using that workspace.

use std::collections::HashMap;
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
}
