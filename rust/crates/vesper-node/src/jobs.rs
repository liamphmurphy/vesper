//! Node-side handler registries for non-turn host jobs (`NodeJobRequest`),
//! managed workloads (`ManageWorkload`), and runtime config pushes (`UpdateConfig`).

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use vesper_proto::runner_node::{
    NodeJobEvent, NodeJobKind, NodeJobRequest, NodeJobResult, WorkloadAction, WorkloadSpec,
    WorkloadState,
};

/// Boxed `Send` future returned by async node job and workload handlers.
pub type BoxNodeFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// Execution context passed to a [`NodeJobHandler`].
pub struct NodeJobContext {
    pub job_id: String,
    pub kind: NodeJobKind,
    pub cancel: CancellationToken,
    pub input_rx: mpsc::UnboundedReceiver<serde_json::Value>,
    event_tx: mpsc::UnboundedSender<NodeJobEvent>,
}

impl NodeJobContext {
    #[must_use]
    pub fn new(
        job_id: String,
        kind: NodeJobKind,
        cancel: CancellationToken,
        input_rx: mpsc::UnboundedReceiver<serde_json::Value>,
        event_tx: mpsc::UnboundedSender<NodeJobEvent>,
    ) -> Self {
        Self {
            job_id,
            kind,
            cancel,
            input_rx,
            event_tx,
        }
    }

    /// Emits a progress or interactive event back to Plane 1.
    pub fn emit(&self, event_type: impl Into<String>, payload: serde_json::Value) {
        let _ = self.event_tx.send(NodeJobEvent {
            job_id: self.job_id.clone(),
            kind: self.kind,
            event_type: event_type.into(),
            payload,
        });
    }
}

/// Executes a single [`NodeJobKind`] on a compute runner node.
pub trait NodeJobHandler: Send + Sync {
    fn handle(&self, ctx: NodeJobContext, req: NodeJobRequest) -> BoxNodeFuture<NodeJobResult>;
}

/// Dispatch table mapping [`NodeJobKind`] to its node-side handler.
#[derive(Clone, Default)]
pub struct NodeJobRegistry {
    handlers: HashMap<NodeJobKind, Arc<dyn NodeJobHandler>>,
}

impl NodeJobRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a handler for `kind`, replacing any prior handler.
    pub fn register(&mut self, kind: NodeJobKind, handler: Arc<dyn NodeJobHandler>) -> &mut Self {
        self.handlers.insert(kind, handler);
        self
    }

    #[must_use]
    pub fn get(&self, kind: NodeJobKind) -> Option<Arc<dyn NodeJobHandler>> {
        self.handlers.get(&kind).cloned()
    }

    /// Returns the capability strings (`job:*`) for every registered handler.
    #[must_use]
    pub fn capabilities(&self) -> Vec<String> {
        let mut caps: Vec<String> = self
            .handlers
            .keys()
            .map(|k| k.capability().to_owned())
            .collect();
        caps.sort();
        caps
    }
}

/// Outcome returned by a [`WorkloadHandler`] after processing `ManageWorkload`.
#[derive(Debug, Clone)]
pub struct WorkloadStatusOutcome {
    pub state: WorkloadState,
    pub endpoints: BTreeMap<String, String>,
    pub message: Option<String>,
}

/// Executes `ServerFrame::ManageWorkload` lifecycle actions on a compute node.
pub trait WorkloadHandler: Send + Sync {
    fn disconnected(&self) -> BoxNodeFuture<()> {
        Box::pin(async {})
    }

    fn manage(
        &self,
        action: WorkloadAction,
        spec: WorkloadSpec,
    ) -> BoxNodeFuture<WorkloadStatusOutcome>;
}

/// Callback invoked when Plane 1 pushes a runtime config update (`UpdateConfig`).
pub type NodeConfigHandler = Arc<dyn Fn(Option<String>) + Send + Sync>;
