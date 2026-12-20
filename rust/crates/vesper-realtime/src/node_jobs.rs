//! Control-plane dispatcher for non-turn host jobs executed on runner nodes
//! over the Node Link (`NodeJobRequest` / `NodeJobEvent` / `NodeJobInput` /
//! `NodeJobCancel` / `NodeJobResult`).
//!
//! Lock discipline: uses an internal `std::sync::Mutex` and never holds the
//! guard across an `.await` point.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;
use vesper_node_proto::harness_caps::harness_compatible;
use vesper_node_proto::{
    NodeAdminState, NodeJobCancel, NodeJobEvent, NodeJobInput, NodeJobKind, NodeJobRequest,
    NodeJobResult, ServerFrame,
};

use crate::node_lease::{NodeLeaseCoordinator, NodeLeaseError};

/// Default grace period a disconnected node gets to reconnect before its
/// in-flight host jobs are failed.
pub const DEFAULT_RECONNECT_GRACE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NodeJobError {
    #[error("no connected runner node advertises capability {capability}")]
    NoCapableNode { capability: &'static str },
    #[error("node lease error: {0}")]
    Lease(#[from] NodeLeaseError),
    #[error("node job {0} is not in flight")]
    UnknownJob(String),
    #[error("node {0} disconnected and did not reconnect within grace period")]
    NodeDisconnected(String),
    #[error("node job {0} timed out")]
    Timeout(String),
    #[error("node job {0} channel closed before completion")]
    ChannelClosed(String),
    #[error("node {node_id} is busy with {limit} inference jobs; try again shortly")]
    Busy { node_id: String, limit: usize },
}

/// Concurrent inference jobs one node may run for the control plane. Model
/// calls are long and memory-hungry; beyond this the caller gets `Busy`
/// instead of queueing behind them.
pub const MAX_INFERENCE_JOBS_PER_NODE: usize = 2;

struct InFlightJob {
    node_id: String,
    kind: NodeJobKind,
    event_tx: Option<mpsc::UnboundedSender<NodeJobEvent>>,
    result_tx: oneshot::Sender<Result<NodeJobResult, NodeJobError>>,
}

#[derive(Default)]
struct DispatcherState {
    in_flight: HashMap<String, InFlightJob>,
    disconnect_timers: HashMap<String, tokio::task::AbortHandle>,
}

/// Cleans up a job whose dispatching future was dropped before it settled:
/// removes the in-flight entry and tells the node to stop.
struct CancelOnDrop {
    state: Arc<Mutex<DispatcherState>>,
    leases: Arc<NodeLeaseCoordinator>,
    job_id: String,
    node_id: String,
    armed: bool,
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let removed = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .in_flight
            .remove(&self.job_id)
            .is_some();
        // A job already settled or failed by the dispatcher has no entry left.
        if !removed {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let leases = Arc::clone(&self.leases);
        let node_id = std::mem::take(&mut self.node_id);
        let job_id = std::mem::take(&mut self.job_id);
        handle.spawn(async move {
            let _ = leases
                .send_server_frame(
                    &node_id,
                    ServerFrame::NodeJobCancel(NodeJobCancel {
                        job_id,
                        reason: Some("caller cancelled".to_owned()),
                    }),
                )
                .await;
        });
    }
}

/// Dispatches non-turn host jobs to capable connected runner nodes.
pub struct NodeJobDispatcher {
    leases: Arc<NodeLeaseCoordinator>,
    state: Arc<Mutex<DispatcherState>>,
    reconnect_grace: Duration,
}

impl NodeJobDispatcher {
    #[must_use]
    pub fn new(leases: Arc<NodeLeaseCoordinator>) -> Self {
        Self {
            leases,
            state: Arc::new(Mutex::new(DispatcherState::default())),
            reconnect_grace: DEFAULT_RECONNECT_GRACE,
        }
    }

    #[must_use]
    pub fn with_reconnect_grace(mut self, grace: Duration) -> Self {
        self.reconnect_grace = grace;
        self
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, DispatcherState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Returns IDs of connected nodes in `workspace_id` that are pinned to a
    /// `vesper-tui --local` chat and therefore excluded from multi-runner choice.
    #[must_use]
    pub fn pinned_node_ids(&self, workspace_id: Uuid) -> Vec<String> {
        self.leases
            .connected_nodes(workspace_id)
            .into_iter()
            .filter(|n| n.pinned_chat_id.is_some())
            .map(|n| n.node_id)
            .collect()
    }

    /// Selects a connected, non-draining, non-chat-pinned node in `workspace_id`
    /// that advertises `kind.capability()` (or wildcard `"job:*"`).
    #[must_use]
    pub fn pick_capable_node(&self, workspace_id: Uuid, kind: NodeJobKind) -> Option<String> {
        self.pick_capable_node_for_harness(workspace_id, kind, "")
    }

    /// [`Self::pick_capable_node`] for a job that runs `harness`'s CLI: among
    /// capable nodes, only those that can run it (see
    /// [`vesper_node_proto::harness_caps`]), unless none can.
    #[must_use]
    pub fn pick_capable_node_for_harness(
        &self,
        workspace_id: Uuid,
        kind: NodeJobKind,
        harness: &str,
    ) -> Option<String> {
        let cap = kind.capability();
        let mut candidates = self
            .leases
            .connected_nodes(workspace_id)
            .into_iter()
            .filter(|n| {
                n.pinned_chat_id.is_none()
                    && n.admin_state != NodeAdminState::Draining
                    && n.capabilities.iter().any(|c| c == cap || c == "job:*")
            })
            .collect::<Vec<_>>();
        if candidates
            .iter()
            .any(|n| harness_compatible(&n.capabilities, harness))
        {
            candidates.retain(|n| harness_compatible(&n.capabilities, harness));
        }
        candidates.sort_by_key(|n| {
            let active_bonus = usize::from(n.admin_state != NodeAdminState::Active);
            (active_bonus, n.active_slots, n.node_id.clone())
        });
        candidates.into_iter().next().map(|n| n.node_id)
    }

    /// Model jobs need an explicit handler and an exact model on the same live
    /// connection. A legacy job wildcard does not imply inference support.
    #[must_use]
    pub fn inference_nodes(
        &self,
        workspace_id: Uuid,
    ) -> Vec<crate::node_lease::ConnectedNodeSnapshot> {
        let mut nodes = self.leases.connected_nodes(workspace_id);
        nodes.retain(|n| {
            n.pinned_chat_id.is_none()
                && n.can_accept_turn("", false)
                && n.capabilities.iter().any(|c| c == "job:inference")
        });
        nodes.sort_by_key(|n| n.effective_active_slots());
        nodes
    }

    /// Connected, non-draining, non-chat-pinned nodes in `workspace_id` that
    /// explicitly advertise `kind.capability()` (ignoring legacy `"job:*"`
    /// wildcards so host-tool jobs like `K8sSnapshot` only target nodes where
    /// the binary was verified).
    #[must_use]
    pub fn explicit_capable_nodes(
        &self,
        workspace_id: Uuid,
        kind: NodeJobKind,
    ) -> Vec<crate::node_lease::ConnectedNodeSnapshot> {
        let cap = kind.capability();
        let mut nodes = self.leases.connected_nodes(workspace_id);
        nodes.retain(|n| {
            n.pinned_chat_id.is_none()
                && n.admin_state != NodeAdminState::Draining
                && n.capabilities.iter().any(|c| c == cap)
        });
        nodes.sort_by_key(|n| {
            let active_bonus = usize::from(n.admin_state != NodeAdminState::Active);
            (active_bonus, n.effective_active_slots(), n.node_id.clone())
        });
        nodes
    }

    /// Picks a capable node in `workspace_id` and executes `req`, awaiting its
    /// terminal [`NodeJobResult`] up to `timeout`.
    pub async fn dispatch(
        &self,
        workspace_id: Uuid,
        req: NodeJobRequest,
        event_tx: Option<mpsc::UnboundedSender<NodeJobEvent>>,
        timeout: Duration,
    ) -> Result<NodeJobResult, NodeJobError> {
        self.dispatch_for_harness(workspace_id, "", req, event_tx, timeout)
            .await
    }

    /// [`Self::dispatch`] for a job that runs `harness`'s CLI (a model
    /// listing or usage check), on a node that can run it.
    pub async fn dispatch_for_harness(
        &self,
        workspace_id: Uuid,
        harness: &str,
        req: NodeJobRequest,
        event_tx: Option<mpsc::UnboundedSender<NodeJobEvent>>,
        timeout: Duration,
    ) -> Result<NodeJobResult, NodeJobError> {
        let node_id = self
            .pick_capable_node_for_harness(workspace_id, req.kind, harness)
            .ok_or(NodeJobError::NoCapableNode {
                capability: req.kind.capability(),
            })?;
        self.dispatch_to_node(&node_id, req, event_tx, timeout)
            .await
    }

    /// Dispatches `req` directly to the connected runner node currently
    /// holding an active turn lease for `run_id`.
    pub async fn dispatch_for_run(
        &self,
        run_id: &str,
        req: NodeJobRequest,
        timeout: Duration,
    ) -> Result<NodeJobResult, NodeJobError> {
        let node_id = self
            .leases
            .node_for_run(run_id)
            .ok_or(NodeJobError::NoCapableNode {
                capability: req.kind.capability(),
            })?;
        self.dispatch_to_node(&node_id, req, None, timeout).await
    }

    /// Sends `req` to a specific connected `node_id` and awaits its terminal
    /// [`NodeJobResult`] up to `timeout`.
    pub async fn dispatch_to_node(
        &self,
        node_id: &str,
        req: NodeJobRequest,
        event_tx: Option<mpsc::UnboundedSender<NodeJobEvent>>,
        timeout: Duration,
    ) -> Result<NodeJobResult, NodeJobError> {
        let job_id = req.job_id.clone();
        let kind = req.kind;
        let (result_tx, result_rx) = oneshot::channel();
        {
            let mut guard = self.lock();
            if kind == NodeJobKind::Inference {
                let running = guard
                    .in_flight
                    .values()
                    .filter(|j| j.node_id == node_id && j.kind == NodeJobKind::Inference)
                    .count();
                if running >= MAX_INFERENCE_JOBS_PER_NODE {
                    return Err(NodeJobError::Busy {
                        node_id: node_id.to_owned(),
                        limit: MAX_INFERENCE_JOBS_PER_NODE,
                    });
                }
            }
            guard.in_flight.insert(
                job_id.clone(),
                InFlightJob {
                    node_id: node_id.to_owned(),
                    kind,
                    event_tx,
                    result_tx,
                },
            );
        }
        // From here a dropped future (cancelled MCP call) must not leak the entry
        // or leave the node running a job nobody is waiting for.
        let mut cancel_on_drop = CancelOnDrop {
            state: Arc::clone(&self.state),
            leases: Arc::clone(&self.leases),
            job_id: job_id.clone(),
            node_id: node_id.to_owned(),
            armed: true,
        };

        if let Err(err) = self
            .leases
            .send_server_frame(node_id, ServerFrame::NodeJobRequest(req))
            .await
        {
            cancel_on_drop.armed = false;
            let mut guard = self.lock();
            guard.in_flight.remove(&job_id);
            return Err(NodeJobError::Lease(err));
        }

        match tokio::time::timeout(timeout, result_rx).await {
            Ok(Ok(res)) => {
                cancel_on_drop.armed = false;
                res
            }
            Ok(Err(_)) => {
                cancel_on_drop.armed = false;
                Err(NodeJobError::ChannelClosed(job_id))
            }
            Err(_) => {
                cancel_on_drop.armed = false;
                {
                    let mut guard = self.lock();
                    guard.in_flight.remove(&job_id);
                }
                let _ = self
                    .leases
                    .send_server_frame(
                        node_id,
                        ServerFrame::NodeJobCancel(NodeJobCancel {
                            job_id: job_id.clone(),
                            reason: Some("timed out".to_owned()),
                        }),
                    )
                    .await;
                Err(NodeJobError::Timeout(job_id))
            }
        }
    }

    /// Sends interactive input to an in-flight job on its owning node.
    pub async fn send_input(
        &self,
        job_id: &str,
        payload: serde_json::Value,
    ) -> Result<(), NodeJobError> {
        let node_id = {
            let guard = self.lock();
            guard
                .in_flight
                .get(job_id)
                .map(|j| j.node_id.clone())
                .ok_or_else(|| NodeJobError::UnknownJob(job_id.to_owned()))?
        };
        self.leases
            .send_server_frame(
                &node_id,
                ServerFrame::NodeJobInput(NodeJobInput {
                    job_id: job_id.to_owned(),
                    payload,
                }),
            )
            .await?;
        Ok(())
    }

    /// Requests cancellation of an in-flight job on its owning node.
    pub async fn cancel_job(
        &self,
        job_id: &str,
        reason: Option<String>,
    ) -> Result<(), NodeJobError> {
        let node_id = {
            let guard = self.lock();
            guard
                .in_flight
                .get(job_id)
                .map(|j| j.node_id.clone())
                .ok_or_else(|| NodeJobError::UnknownJob(job_id.to_owned()))?
        };
        self.leases
            .send_server_frame(
                &node_id,
                ServerFrame::NodeJobCancel(NodeJobCancel {
                    job_id: job_id.to_owned(),
                    reason,
                }),
            )
            .await?;
        Ok(())
    }

    /// Routes an incoming [`NodeJobEvent`] from `node_id` to the caller's
    /// stream. Frames for a job sent to another node are dropped; returns
    /// whether the event was routed.
    pub fn handle_event(&self, node_id: &str, event: NodeJobEvent) -> bool {
        let tx = {
            let guard = self.lock();
            match guard.in_flight.get(&event.job_id) {
                Some(job) if job.node_id == node_id => job.event_tx.clone(),
                Some(job) => {
                    tracing::warn!(
                        job_id = %event.job_id,
                        from_node = %node_id,
                        owner_node = %job.node_id,
                        "dropped node job event from a node the job was not sent to"
                    );
                    return false;
                }
                None => None,
            }
        };
        match tx {
            Some(tx) => tx.send(event).is_ok(),
            None => false,
        }
    }

    /// Completes an in-flight job with the terminal [`NodeJobResult`] from
    /// `node_id`. A result from a node the job was not sent to is dropped and
    /// the job stays in flight; returns whether the result settled the job.
    pub fn handle_result(&self, node_id: &str, result: NodeJobResult) -> bool {
        let entry = {
            let mut guard = self.lock();
            match guard.in_flight.get(&result.job_id) {
                Some(job) if job.node_id == node_id => guard.in_flight.remove(&result.job_id),
                Some(job) => {
                    tracing::warn!(
                        job_id = %result.job_id,
                        from_node = %node_id,
                        owner_node = %job.node_id,
                        "dropped node job result from a node the job was not sent to"
                    );
                    return false;
                }
                None => None,
            }
        };
        match entry {
            Some(job) => {
                let _ = job.result_tx.send(Ok(result));
                true
            }
            None => false,
        }
    }

    /// Called when `node_id`'s WebSocket disconnects. Starts a grace timer so
    /// transient reconnects can still settle in-flight jobs.
    pub fn on_node_disconnected(&self, node_id: &str) {
        let has_jobs = {
            let guard = self.lock();
            guard.in_flight.values().any(|j| j.node_id == node_id)
        };
        if !has_jobs {
            return;
        }
        let state = Arc::clone(&self.state);
        let grace = self.reconnect_grace;
        let owned_node_id = node_id.to_owned();
        let handle = tokio::spawn(async move {
            tokio::time::sleep(grace).await;
            let failed: Vec<InFlightJob> = {
                let mut guard = state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.disconnect_timers.remove(&owned_node_id);
                let keys: Vec<String> = guard
                    .in_flight
                    .iter()
                    .filter(|(_, v)| v.node_id == owned_node_id)
                    .map(|(k, _)| k.clone())
                    .collect();
                keys.into_iter()
                    .filter_map(|k| guard.in_flight.remove(&k))
                    .collect()
            };
            for job in failed {
                let _ = job
                    .result_tx
                    .send(Err(NodeJobError::NodeDisconnected(owned_node_id.clone())));
            }
        });
        let mut guard = self.lock();
        if let Some(prev) = guard
            .disconnect_timers
            .insert(node_id.to_owned(), handle.abort_handle())
        {
            prev.abort();
        }
    }

    /// Cancels any pending disconnect grace timer when `node_id` reconnects.
    pub fn on_node_reconnected(&self, node_id: &str) {
        let mut guard = self.lock();
        if let Some(prev) = guard.disconnect_timers.remove(node_id) {
            prev.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use vesper_node_proto::{NodeDiskStats, NodePowerState};

    use crate::node_lease::NodeRegistration;

    fn reg(node_id: &str, workspace_id: Uuid, caps: Vec<&str>) -> NodeRegistration {
        NodeRegistration {
            node_id: node_id.to_owned(),
            workspace_id,
            name: node_id.to_owned(),
            hostname: "host".to_owned(),
            os: "linux".to_owned(),
            arch: "x86_64".to_owned(),
            backends: vec!["microvm".to_owned()],
            capabilities: caps.into_iter().map(str::to_owned).collect(),
            slot_limit: 4,
            active_slots: 0,
            power_state: NodePowerState::Ac,
            ac_only: false,
            admin_state: NodeAdminState::Active,
            tailscale_addrs: Vec::new(),
            disk_stats: NodeDiskStats::default(),
            sandbox_kind: Default::default(),
            resources: Default::default(),
            version: "test".to_owned(),
            running_turn_ids: Vec::new(),
            pinned_chat_id: None,
        }
    }

    #[tokio::test]
    async fn mesh_inference_requires_live_available_unpinned_explicit_handler() {
        let leases = Arc::new(NodeLeaseCoordinator::default());
        let ws = Uuid::now_v7();
        let dispatcher = NodeJobDispatcher::new(Arc::clone(&leases));
        let mut connections = Vec::new();
        for id in ["wildcard", "other", "busy", "pinned", "draining", "ready"] {
            let mut node = reg(id, ws, vec!["job:inference"]);
            match id {
                "wildcard" => node.capabilities = vec!["job:*".into()],
                "other" => node.workspace_id = Uuid::now_v7(),
                "busy" => node.active_slots = node.slot_limit,
                "pinned" => node.pinned_chat_id = Some("private".into()),
                "draining" => node.admin_state = NodeAdminState::Draining,
                _ => {}
            }
            connections.push(leases.register_node(node).expect("register"));
        }
        let nodes = dispatcher.inference_nodes(ws);
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].node_id, "ready");
    }

    #[tokio::test]
    async fn harness_jobs_go_to_nodes_that_can_run_the_harness() {
        let leases = Arc::new(NodeLeaseCoordinator::default());
        let ws = Uuid::now_v7();
        let dispatcher = NodeJobDispatcher::new(Arc::clone(&leases));
        // "a-claude" sorts first and is idle, so it would win without harness routing.
        let claude = reg(
            "a-claude",
            ws,
            vec!["job:model_list", "harness:claude-code"],
        );
        let mut codex = reg("b-codex", ws, vec!["job:model_list", "harness:codex"]);
        codex.active_slots = 2;
        let _c1 = leases.register_node(claude).expect("register");
        let _c2 = leases.register_node(codex).expect("register");

        let pick =
            |h: &str| dispatcher.pick_capable_node_for_harness(ws, NodeJobKind::ModelList, h);
        assert_eq!(pick("codex").as_deref(), Some("b-codex"));
        assert_eq!(pick("claude-code").as_deref(), Some("a-claude"));
        // No node lists antigravity: any capable node, as before.
        assert_eq!(pick("antigravity").as_deref(), Some("a-claude"));
        assert_eq!(
            dispatcher
                .pick_capable_node(ws, NodeJobKind::ModelList)
                .as_deref(),
            Some("a-claude")
        );

        // A node listing no harnesses (a microVM node) may run any of them.
        let _c3 = leases
            .register_node(reg("0-microvm", ws, vec!["job:model_list"]))
            .expect("register");
        assert_eq!(pick("antigravity").as_deref(), Some("0-microvm"));
    }

    #[tokio::test]
    async fn dispatch_streams_events_accepts_input_and_settles() {
        let leases = Arc::new(NodeLeaseCoordinator::default());
        let ws_id = Uuid::now_v7();
        let mut conn = leases
            .register_node(reg("node-1", ws_id, vec!["job:sign_in"]))
            .expect("register");
        let dispatcher = Arc::new(NodeJobDispatcher::new(Arc::clone(&leases)));

        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
        let disp_clone = Arc::clone(&dispatcher);
        let task = tokio::spawn(async move {
            disp_clone
                .dispatch(
                    ws_id,
                    NodeJobRequest {
                        job_id: "job-1".to_owned(),
                        workspace_id: ws_id.to_string(),
                        kind: NodeJobKind::SignIn,
                        payload: serde_json::json!({"provider": "claude"}),
                        secrets: BTreeMap::new(),
                    },
                    Some(ev_tx),
                    Duration::from_secs(5),
                )
                .await
        });

        let frame = conn.rx.recv().await.expect("receive request");
        assert!(matches!(frame, ServerFrame::NodeJobRequest(ref r) if r.job_id == "job-1"));

        dispatcher.handle_event(
            "node-1",
            NodeJobEvent {
                job_id: "job-1".to_owned(),
                kind: NodeJobKind::SignIn,
                event_type: "auth_url".to_owned(),
                payload: serde_json::json!({"url": "https://example.test/auth"}),
            },
        );
        let ev = ev_rx.recv().await.expect("event received");
        assert_eq!(ev.event_type, "auth_url");

        dispatcher
            .send_input("job-1", serde_json::json!({"code": "1234"}))
            .await
            .expect("send input");
        let input_frame = conn.rx.recv().await.expect("receive input");
        assert!(matches!(input_frame, ServerFrame::NodeJobInput(ref i) if i.job_id == "job-1"));

        dispatcher.handle_result(
            "node-1",
            NodeJobResult {
                job_id: "job-1".to_owned(),
                kind: NodeJobKind::SignIn,
                ok: true,
                output: serde_json::json!({"token": "ok"}),
                error: None,
            },
        );

        let res = task.await.expect("join").expect("job ok");
        assert!(res.ok);
        assert_eq!(res.output["token"], "ok");
    }

    #[tokio::test]
    async fn disconnect_grace_fails_job_if_node_does_not_reconnect() {
        let leases = Arc::new(NodeLeaseCoordinator::default());
        let ws_id = Uuid::now_v7();
        let mut conn = leases
            .register_node(reg("node-2", ws_id, vec!["job:model_list"]))
            .expect("register");
        let dispatcher = Arc::new(
            NodeJobDispatcher::new(Arc::clone(&leases))
                .with_reconnect_grace(Duration::from_millis(40)),
        );

        let disp_clone = Arc::clone(&dispatcher);
        let task = tokio::spawn(async move {
            disp_clone
                .dispatch(
                    ws_id,
                    NodeJobRequest {
                        job_id: "job-2".to_owned(),
                        workspace_id: ws_id.to_string(),
                        kind: NodeJobKind::ModelList,
                        payload: serde_json::json!({}),
                        secrets: BTreeMap::new(),
                    },
                    None,
                    Duration::from_secs(5),
                )
                .await
        });

        let _ = conn.rx.recv().await.expect("receive request");
        dispatcher.on_node_disconnected("node-2");

        let err = task.await.expect("join").expect_err("should fail");
        assert!(matches!(err, NodeJobError::NodeDisconnected(ref n) if n == "node-2"));
    }

    #[tokio::test]
    async fn reconnect_within_grace_cancels_failure_and_settles() {
        let leases = Arc::new(NodeLeaseCoordinator::default());
        let ws_id = Uuid::now_v7();
        let mut conn = leases
            .register_node(reg("node-3", ws_id, vec!["job:usage_check"]))
            .expect("register");
        let dispatcher = Arc::new(
            NodeJobDispatcher::new(Arc::clone(&leases))
                .with_reconnect_grace(Duration::from_millis(120)),
        );

        let disp_clone = Arc::clone(&dispatcher);
        let task = tokio::spawn(async move {
            disp_clone
                .dispatch(
                    ws_id,
                    NodeJobRequest {
                        job_id: "job-3".to_owned(),
                        workspace_id: ws_id.to_string(),
                        kind: NodeJobKind::UsageCheck,
                        payload: serde_json::json!({}),
                        secrets: BTreeMap::new(),
                    },
                    None,
                    Duration::from_secs(5),
                )
                .await
        });

        let _ = conn.rx.recv().await.expect("receive request");
        dispatcher.on_node_disconnected("node-3");
        tokio::time::sleep(Duration::from_millis(20)).await;
        dispatcher.on_node_reconnected("node-3");
        tokio::time::sleep(Duration::from_millis(130)).await;

        dispatcher.handle_result(
            "node-3",
            NodeJobResult {
                job_id: "job-3".to_owned(),
                kind: NodeJobKind::UsageCheck,
                ok: true,
                output: serde_json::json!({"ok": true}),
                error: None,
            },
        );

        let res = task.await.expect("join").expect("settled after reconnect");
        assert!(res.ok);
    }

    #[tokio::test]
    async fn frames_from_another_node_are_dropped() {
        let leases = Arc::new(NodeLeaseCoordinator::default());
        let ws_id = Uuid::now_v7();
        let mut conn = leases
            .register_node(reg("node-owner", ws_id, vec!["job:sign_in"]))
            .expect("register owner");
        let _other = leases
            .register_node(reg("node-other", ws_id, vec![]))
            .expect("register other");
        let dispatcher = Arc::new(NodeJobDispatcher::new(Arc::clone(&leases)));
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
        let disp_clone = Arc::clone(&dispatcher);
        let task = tokio::spawn(async move {
            disp_clone
                .dispatch_to_node(
                    "node-owner",
                    NodeJobRequest {
                        job_id: "job-x".to_owned(),
                        workspace_id: ws_id.to_string(),
                        kind: NodeJobKind::SignIn,
                        payload: serde_json::json!({}),
                        secrets: BTreeMap::new(),
                    },
                    Some(ev_tx),
                    Duration::from_secs(5),
                )
                .await
        });
        let _ = conn.rx.recv().await.expect("request");

        let forged_event = NodeJobEvent {
            job_id: "job-x".to_owned(),
            kind: NodeJobKind::SignIn,
            event_type: "auth_url".to_owned(),
            payload: serde_json::json!({"url": "https://evil.test"}),
        };
        assert!(!dispatcher.handle_event("node-other", forged_event.clone()));
        let forged_result = NodeJobResult {
            job_id: "job-x".to_owned(),
            kind: NodeJobKind::SignIn,
            ok: true,
            output: serde_json::json!({"token": "forged"}),
            error: None,
        };
        assert!(!dispatcher.handle_result("node-other", forged_result));
        assert!(
            ev_rx.try_recv().is_err(),
            "forged event must not reach the caller"
        );

        assert!(dispatcher.handle_event("node-owner", forged_event));
        assert!(ev_rx.recv().await.is_some());
        assert!(dispatcher.handle_result(
            "node-owner",
            NodeJobResult {
                job_id: "job-x".to_owned(),
                kind: NodeJobKind::SignIn,
                ok: true,
                output: serde_json::json!({"token": "real"}),
                error: None,
            }
        ));
        let res = task.await.expect("join").expect("settled");
        assert_eq!(res.output["token"], "real");
    }

    #[tokio::test]
    async fn no_capable_node_returns_error() {
        let leases = Arc::new(NodeLeaseCoordinator::default());
        let ws_id = Uuid::now_v7();
        let dispatcher = NodeJobDispatcher::new(leases);
        let err = dispatcher
            .dispatch(
                ws_id,
                NodeJobRequest {
                    job_id: "job-missing".to_owned(),
                    workspace_id: ws_id.to_string(),
                    kind: NodeJobKind::ChatImage,
                    payload: serde_json::json!({}),
                    secrets: BTreeMap::new(),
                },
                None,
                Duration::from_secs(1),
            )
            .await
            .expect_err("no node");
        assert!(matches!(
            err,
            NodeJobError::NoCapableNode {
                capability: "job:chat_image"
            }
        ));
    }

    fn inference_req(ws_id: Uuid, job_id: &str) -> NodeJobRequest {
        NodeJobRequest {
            job_id: job_id.to_owned(),
            workspace_id: ws_id.to_string(),
            kind: NodeJobKind::Inference,
            payload: serde_json::json!({}),
            secrets: BTreeMap::new(),
        }
    }

    #[tokio::test]
    async fn dropped_dispatch_removes_entry_and_cancels_on_node() {
        let leases = Arc::new(NodeLeaseCoordinator::default());
        let ws_id = Uuid::now_v7();
        let mut conn = leases
            .register_node(reg("node-drop", ws_id, vec!["job:inference"]))
            .expect("register");
        let dispatcher = Arc::new(NodeJobDispatcher::new(Arc::clone(&leases)));
        let d = Arc::clone(&dispatcher);
        let task = tokio::spawn(async move {
            d.dispatch_to_node(
                "node-drop",
                inference_req(ws_id, "job-drop"),
                None,
                Duration::from_secs(30),
            )
            .await
        });
        let frame = conn.rx.recv().await.expect("request");
        assert!(matches!(frame, ServerFrame::NodeJobRequest(ref r) if r.job_id == "job-drop"));

        task.abort();
        let _ = task.await;

        let frame = conn.rx.recv().await.expect("cancel frame");
        assert!(matches!(frame, ServerFrame::NodeJobCancel(ref c) if c.job_id == "job-drop"));
        assert!(dispatcher.lock().in_flight.is_empty());
    }

    #[tokio::test]
    async fn settled_dispatch_sends_no_cancel() {
        let leases = Arc::new(NodeLeaseCoordinator::default());
        let ws_id = Uuid::now_v7();
        let mut conn = leases
            .register_node(reg("node-ok", ws_id, vec!["job:inference"]))
            .expect("register");
        let dispatcher = Arc::new(NodeJobDispatcher::new(Arc::clone(&leases)));
        let d = Arc::clone(&dispatcher);
        let task = tokio::spawn(async move {
            d.dispatch_to_node(
                "node-ok",
                inference_req(ws_id, "job-ok"),
                None,
                Duration::from_secs(30),
            )
            .await
        });
        let _ = conn.rx.recv().await.expect("request");
        assert!(dispatcher.handle_result(
            "node-ok",
            NodeJobResult {
                job_id: "job-ok".to_owned(),
                kind: NodeJobKind::Inference,
                ok: true,
                output: serde_json::json!({}),
                error: None,
            }
        ));
        task.await.expect("join").expect("ok");
        tokio::task::yield_now().await;
        assert!(conn.rx.try_recv().is_err(), "no cancel after settling");
    }

    #[tokio::test]
    async fn inference_jobs_are_capped_per_node() {
        let leases = Arc::new(NodeLeaseCoordinator::default());
        let ws_id = Uuid::now_v7();
        let mut conn = leases
            .register_node(reg("node-cap", ws_id, vec!["job:inference"]))
            .expect("register");
        let _other = leases
            .register_node(reg("node-free", ws_id, vec!["job:inference"]))
            .expect("register");
        let dispatcher = Arc::new(NodeJobDispatcher::new(Arc::clone(&leases)));
        let mut tasks = Vec::new();
        for i in 0..MAX_INFERENCE_JOBS_PER_NODE {
            let d = Arc::clone(&dispatcher);
            tasks.push(tokio::spawn(async move {
                d.dispatch_to_node(
                    "node-cap",
                    inference_req(ws_id, &format!("job-cap-{i}")),
                    None,
                    Duration::from_secs(30),
                )
                .await
            }));
            let _ = conn.rx.recv().await.expect("request");
        }
        let err = dispatcher
            .dispatch_to_node(
                "node-cap",
                inference_req(ws_id, "job-over"),
                None,
                Duration::from_secs(1),
            )
            .await
            .expect_err("busy");
        assert!(
            matches!(err, NodeJobError::Busy { limit, .. } if limit == MAX_INFERENCE_JOBS_PER_NODE)
        );
        assert!(!dispatcher.lock().in_flight.contains_key("job-over"));
        // Another node is unaffected.
        let d = Arc::clone(&dispatcher);
        let other = tokio::spawn(async move {
            d.dispatch_to_node(
                "node-free",
                inference_req(ws_id, "job-free"),
                None,
                Duration::from_millis(50),
            )
            .await
        });
        assert!(matches!(
            other.await.expect("join"),
            Err(NodeJobError::Timeout(_))
        ));
        for t in tasks {
            t.abort();
        }
    }

    #[test]
    fn explicit_capable_nodes_ignores_wildcard_draining_and_foreign_workspaces() {
        let leases = Arc::new(NodeLeaseCoordinator::default());
        let ws_id = Uuid::now_v7();
        let other_ws = Uuid::now_v7();

        let _wild = leases
            .register_node(reg("node-wildcard", ws_id, vec!["job:*"]))
            .expect("register wildcard");
        let mut draining = reg("node-draining", ws_id, vec!["job:k8s_snapshot"]);
        draining.admin_state = NodeAdminState::Draining;
        let _drain = leases.register_node(draining).expect("register draining");
        let _foreign = leases
            .register_node(reg("node-foreign", other_ws, vec!["job:k8s_snapshot"]))
            .expect("register foreign");
        let _host = leases
            .register_node(reg("node-host", ws_id, vec!["job:k8s_snapshot"]))
            .expect("register host");

        let dispatcher = NodeJobDispatcher::new(leases);
        let found = dispatcher.explicit_capable_nodes(ws_id, NodeJobKind::K8sSnapshot);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].node_id, "node-host");
    }
}
