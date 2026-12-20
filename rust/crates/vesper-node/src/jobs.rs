//! Node-side handler registries for non-turn host jobs (`NodeJobRequest`),
//! managed workloads (`ManageWorkload`), and runtime config pushes (`UpdateConfig`).

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use vesper_node_proto::{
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
    // Detached deployment jobs outlive a socket. Only a completed Welcome
    // handshake advances this generation.
    pub(crate) generation: Arc<std::sync::atomic::AtomicU64>,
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

/// Node-side [`NodeJobHandler`] for [`NodeJobKind::ReadWorkspaceFile`] on
/// process/host/contained nodes whose workspaces live under `workspaces_dir/<run_id>`.
pub struct ProcessReadWorkspaceFileHandler {
    workspaces_dir: std::path::PathBuf,
}

impl ProcessReadWorkspaceFileHandler {
    #[must_use]
    pub fn new(workspaces_dir: impl Into<std::path::PathBuf>) -> Self {
        Self {
            workspaces_dir: workspaces_dir.into(),
        }
    }
}

impl NodeJobHandler for ProcessReadWorkspaceFileHandler {
    fn handle(&self, _ctx: NodeJobContext, req: NodeJobRequest) -> BoxNodeFuture<NodeJobResult> {
        let workspaces_dir = self.workspaces_dir.clone();
        Box::pin(async move {
            use base64::Engine as _;
            use vesper_node_proto::{MAX_WORKSPACE_FILE_READ_BYTES, validate_workspace_read_path};

            let err_out = |msg: String| NodeJobResult {
                job_id: req.job_id.clone(),
                kind: req.kind,
                ok: false,
                output: serde_json::Value::Null,
                error: Some(msg),
            };
            let Some(run_id) = req.payload.get("run_id").and_then(|v| v.as_str()) else {
                return err_out("read_workspace_file missing run_id".into());
            };
            if uuid::Uuid::parse_str(run_id).is_err() {
                return err_out("read_workspace_file invalid run_id".into());
            }
            let Some(raw_path) = req.payload.get("path").and_then(|v| v.as_str()) else {
                return err_out("read_workspace_file missing path".into());
            };
            let rel = match validate_workspace_read_path(raw_path) {
                Ok(p) => p,
                Err(msg) => return err_out(msg.to_owned()),
            };
            let requested_max = req
                .payload
                .get("max_bytes")
                .and_then(|v| v.as_u64())
                .and_then(|n| usize::try_from(n).ok())
                .filter(|&n| n > 0)
                .unwrap_or(MAX_WORKSPACE_FILE_READ_BYTES);
            let max_bytes = requested_max.min(MAX_WORKSPACE_FILE_READ_BYTES);
            let ws_root = workspaces_dir.join(run_id);
            let read_res = tokio::task::spawn_blocking(move || {
                crate::safe_fs::read_file_in_root(&ws_root, std::path::Path::new(&rel), max_bytes)
            })
            .await;
            match read_res {
                Ok(Ok(bytes)) => {
                    let size_bytes = bytes.len();
                    let data_base64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                    NodeJobResult {
                        job_id: req.job_id,
                        kind: req.kind,
                        ok: true,
                        output: serde_json::json!({
                            "data_base64": data_base64,
                            "size_bytes": size_bytes,
                        }),
                        error: None,
                    }
                }
                Ok(Err(err)) => err_out(err.to_string()),
                Err(err) => err_out(format!("read_workspace_file join error: {err}")),
            }
        })
    }
}
