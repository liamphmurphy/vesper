//! The host node's executor in `vesper app`.
//!
//! The host node runs the chats the person asked to run directly on this Mac
//! with a [`vesper_node::ProcessTurnExecutor`]. That executor has no database,
//! so its own `PushStage` and `PrGate` jobs only push a branch (no commits or
//! files recorded, no PR gates, no auto-ship). This wrapper sends those two
//! job kinds to the embedded control service instead, the same one the
//! microVM node uses, whose `Runner` runs over the host node's workspaces.
//! Turns and every other job go to the wrapped executor unchanged.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use vesper_node::{BoxTurnFuture, TurnExecutionContext, TurnExecutor};
use vesper_node_proto::{RunnerTurnEvent, TurnJobKind, TurnJobRequest, TurnJobResult};
use vesper_runner::engine::node_control::ControlClient;

type JobFuture<'a> = Pin<Box<dyn Future<Output = TurnJobResult> + Send + 'a>>;

/// Where `PushStage` and `PrGate` jobs go.
pub(crate) trait ControlJobs: Send + Sync + 'static {
    fn job(&self, req: TurnJobRequest, cancel: CancellationToken) -> JobFuture<'_>;
}

impl ControlJobs for ControlClient {
    fn job(&self, req: TurnJobRequest, cancel: CancellationToken) -> JobFuture<'_> {
        Box::pin(ControlClient::job(self, req, cancel))
    }
}

pub(crate) struct HostControlExecutor<C: ControlJobs> {
    inner: Arc<dyn TurnExecutor>,
    control: C,
}

impl<C: ControlJobs> HostControlExecutor<C> {
    pub(crate) fn new(inner: Arc<dyn TurnExecutor>, control: C) -> Self {
        Self { inner, control }
    }
}

impl<C: ControlJobs> TurnExecutor for HostControlExecutor<C> {
    fn workspace_host_path(&self, run_id: &str) -> Option<String> {
        self.inner.workspace_host_path(run_id)
    }

    fn clear_idle_sessions(&self) {
        self.inner.clear_idle_sessions();
    }

    fn take_refreshed_logins(&self, workspace_id: &str) -> Vec<vesper_node_proto::RefreshedLogin> {
        self.inner.take_refreshed_logins(workspace_id)
    }

    fn return_refreshed_logins(&self, logins: Vec<vesper_node_proto::RefreshedLogin>) {
        self.inner.return_refreshed_logins(logins);
    }

    fn collect_logins_before_shutdown(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        self.inner.collect_logins_before_shutdown()
    }

    fn supports_tool_classifier(&self) -> bool {
        self.inner.supports_tool_classifier()
    }

    fn plan_write_guard_isolations(&self) -> Vec<&'static str> {
        self.inner.plan_write_guard_isolations()
    }

    fn classify_tool<'a>(
        &'a self,
        req: vesper_node_proto::ClassifyToolRequest,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = vesper_node_proto::ClassifyToolResult> + Send + 'a>> {
        self.inner.classify_tool(req, cancel)
    }

    fn execute_turn<'a>(&'a self, ctx: TurnExecutionContext) -> BoxTurnFuture<'a> {
        self.inner.execute_turn(ctx)
    }

    fn execute_turn_job<'a>(
        &'a self,
        req: TurnJobRequest,
        cancel: CancellationToken,
        event_tx: mpsc::UnboundedSender<RunnerTurnEvent>,
    ) -> JobFuture<'a> {
        match req.kind {
            TurnJobKind::PrGate | TurnJobKind::PushStage => {
                if cancel.is_cancelled() {
                    return Box::pin(async move {
                        TurnJobResult {
                            job_id: req.job_id,
                            run_id: req.run_id,
                            kind: req.kind,
                            ok: false,
                            result: serde_json::Value::Null,
                            error: Some("cancelled".to_string()),
                        }
                    });
                }
                self.control.job(req, cancel)
            }
            TurnJobKind::Subagent => self.inner.execute_turn_job(req, cancel, event_tx),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct Calls(Mutex<Vec<String>>);

    struct Inner(Arc<Calls>);
    impl TurnExecutor for Inner {
        fn execute_turn<'a>(&'a self, _ctx: TurnExecutionContext) -> BoxTurnFuture<'a> {
            self.0.0.lock().unwrap().push("inner turn".into());
            Box::pin(async { Ok(vesper_node::TurnSettlement::default()) })
        }
        fn execute_turn_job<'a>(
            &'a self,
            req: TurnJobRequest,
            _cancel: CancellationToken,
            _event_tx: mpsc::UnboundedSender<RunnerTurnEvent>,
        ) -> JobFuture<'a> {
            self.0
                .0
                .lock()
                .unwrap()
                .push(format!("inner {:?}", req.kind));
            Box::pin(async move { done(req) })
        }
    }

    struct Control(Arc<Calls>);
    impl ControlJobs for Control {
        fn job(&self, req: TurnJobRequest, _cancel: CancellationToken) -> JobFuture<'_> {
            self.0
                .0
                .lock()
                .unwrap()
                .push(format!("control {:?}", req.kind));
            Box::pin(async move { done(req) })
        }
    }

    fn done(req: TurnJobRequest) -> TurnJobResult {
        TurnJobResult {
            job_id: req.job_id,
            run_id: req.run_id,
            kind: req.kind,
            ok: true,
            result: serde_json::Value::Null,
            error: None,
        }
    }

    fn req(kind: TurnJobKind) -> TurnJobRequest {
        TurnJobRequest {
            job_id: "j".into(),
            run_id: "r".into(),
            turn_id: None,
            kind,
            payload: serde_json::Value::Null,
            isolation: String::new(),
        }
    }

    #[tokio::test]
    async fn stage_and_gate_jobs_go_to_control_and_the_rest_to_the_node() {
        let calls = Arc::new(Calls::default());
        let exec = HostControlExecutor::new(Arc::new(Inner(calls.clone())), Control(calls.clone()));
        for kind in [
            TurnJobKind::PushStage,
            TurnJobKind::PrGate,
            TurnJobKind::Subagent,
        ] {
            let (tx, _rx) = mpsc::unbounded_channel();
            let res = exec
                .execute_turn_job(req(kind), CancellationToken::new(), tx)
                .await;
            assert!(res.ok);
        }
        assert_eq!(
            *calls.0.lock().unwrap(),
            ["control PushStage", "control PrGate", "inner Subagent"]
        );
    }

    // The control service must see the checkout the node's turns edit, and
    // its removal deletes that run's checkout and cache only.
    #[tokio::test]
    async fn host_backend_shares_the_node_workspaces_and_removes_one_run() {
        use vesper_runner::engine::backend::Backend;
        use vesper_runner::engine::host_backend::HostWorkspaces;

        let tmp = tempfile::tempdir().unwrap();
        let node = vesper_node::ProcessTurnExecutor::new(
            vesper_node::ProcessTurnExecutorConfig::from_env(tmp.path()),
            None,
        );
        let backend = HostWorkspaces::new(tmp.path());
        let run_id = "0b6f3c1e-1111-4222-8333-444455556666";
        let want = node.workspace_dir_for_run(run_id).unwrap();
        assert_eq!(backend.workspace_dir(run_id), want.to_string_lossy());

        let cancel = CancellationToken::new();
        backend.ensure_workspace(&cancel, run_id).await.unwrap();
        assert!(want.is_dir());
        std::fs::write(want.join("f.txt"), "x").unwrap();
        let other = "0b6f3c1e-2222-4222-8333-444455556666";
        backend.ensure_workspace(&cancel, other).await.unwrap();
        let other_dir = node.workspace_dir_for_run(other).unwrap();
        let cache = tmp.path().join("cache").join("runs").join(run_id);
        std::fs::create_dir_all(&cache).unwrap();
        backend.remove_workspace(&cancel, run_id).await.unwrap();
        assert!(!want.exists() && !cache.exists());
        assert!(other_dir.is_dir(), "a sibling run's workspace stays");
        assert!(backend.remove_workspace(&cancel, "../x").await.is_err());
        assert!(backend.remove_workspace(&cancel, "a/b").await.is_err());
        assert!(other_dir.is_dir());
    }

    #[tokio::test]
    async fn a_cancelled_control_job_is_not_sent() {
        let calls = Arc::new(Calls::default());
        let exec = HostControlExecutor::new(Arc::new(Inner(calls.clone())), Control(calls.clone()));
        let cancel = CancellationToken::new();
        cancel.cancel();
        let (tx, _rx) = mpsc::unbounded_channel();
        let res = exec
            .execute_turn_job(req(TurnJobKind::PushStage), cancel, tx)
            .await;
        assert!(!res.ok);
        assert_eq!(res.error.as_deref(), Some("cancelled"));
        assert!(calls.0.lock().unwrap().is_empty());
    }
}
