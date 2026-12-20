//! Control-plane tracker for non-turn workloads managed via
//! `ServerFrame::ManageWorkload` and `ClientFrame::WorkloadStatus`.
//!
//! Lock discipline: uses an internal `std::sync::Mutex` and never holds the
//! guard across an `.await` point.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, Utc};
use tokio::sync::oneshot;
use uuid::Uuid;
use vesper_node_proto::{ServerFrame, WorkloadAction, WorkloadKind, WorkloadSpec, WorkloadState};

use crate::node_lease::{NodeLeaseCoordinator, NodeLeaseError};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NodeWorkloadError {
    #[error("workload scope does not match the assigned node or run")]
    InvalidScope,
    #[error("workload action already in progress")]
    Busy,
    #[error("node lease error: {0}")]
    Lease(#[from] NodeLeaseError),
    #[error("timed out waiting for workload {0} status")]
    Timeout(String),
    #[error("workload {0} waiter closed")]
    ChannelClosed(String),
}

/// Live status of a workload hosted on a connected runner node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackedWorkload {
    pub workload_id: String,
    pub node_id: String,
    pub workspace_id: Uuid,
    pub kind: WorkloadKind,
    pub state: WorkloadState,
    pub endpoints: BTreeMap<String, String>,
    pub message: Option<String>,
    pub updated_at: DateTime<Utc>,
}

impl TrackedWorkload {
    /// Parses the primary loopback port from `endpoints` (checking `"http"`,
    /// `"primary"`, `"ws"`, or the first `host:port` entry).
    #[must_use]
    pub fn primary_port(&self) -> Option<u16> {
        for key in ["http", "primary", "ws", "tcp"] {
            if let Some(ep) = self.endpoints.get(key)
                && let Some(port) = parse_endpoint_port(ep)
            {
                return Some(port);
            }
        }
        self.endpoints
            .values()
            .find_map(|ep| parse_endpoint_port(ep))
    }
}

impl TrackedWorkload {
    /// Every loopback port this workload advertised in `endpoints`.
    #[must_use]
    pub fn advertised_ports(&self) -> Vec<u16> {
        let mut ports: Vec<u16> = self
            .endpoints
            .values()
            .filter_map(|ep| parse_endpoint_port(ep))
            .collect();
        ports.sort_unstable();
        ports.dedup();
        ports
    }

    /// Resolves the loopback port to tunnel to: a client-`requested` port is honoured only if
    /// this workload advertised it, otherwise `None`; with no request, the primary port.
    #[must_use]
    pub fn select_port(&self, requested: Option<u16>) -> Option<u16> {
        match requested {
            Some(port) => self.advertises_port(port).then_some(port),
            None => self.primary_port(),
        }
    }

    /// Whether `port` is one of the workload's advertised endpoint ports.
    #[must_use]
    pub fn advertises_port(&self, port: u16) -> bool {
        self.endpoints
            .values()
            .any(|ep| parse_endpoint_port(ep) == Some(port))
    }
}

fn parse_endpoint_port(endpoint: &str) -> Option<u16> {
    let trimmed = endpoint.trim();
    let without_scheme = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
        .or_else(|| trimmed.strip_prefix("ws://"))
        .or_else(|| trimmed.strip_prefix("wss://"))
        .unwrap_or(trimmed);
    let host_port = without_scheme.split('/').next().unwrap_or(without_scheme);
    let port_str = host_port.rsplit(':').next()?;
    port_str.parse::<u16>().ok().filter(|&p| p > 0)
}

struct Scope {
    node: String,
    workspace: Uuid,
    run: Uuid,
    kind: WorkloadKind,
    handle: Uuid,
}

/// A caller awaiting the node's reply to one request. It is woken only by a status that
/// answers what it asked for, so a late reply to an earlier (timed-out) request can't satisfy it.
struct Waiter {
    action: WorkloadAction,
    tx: oneshot::Sender<TrackedWorkload>,
}

impl Waiter {
    fn accepts(&self, kind: WorkloadKind, state: WorkloadState) -> bool {
        match self.action {
            WorkloadAction::Stop => matches!(state, WorkloadState::Stopped | WorkloadState::Failed),
            WorkloadAction::Start | WorkloadAction::Restart => match kind {
                // These only ever answer a start with Running or Failed; a Stopped is the
                // reply to some earlier Stop.
                WorkloadKind::Playground
                | WorkloadKind::DevSession
                | WorkloadKind::TestEnvironment => {
                    matches!(state, WorkloadState::Running | WorkloadState::Failed)
                }
                _ => matches!(
                    state,
                    WorkloadState::Running | WorkloadState::Stopped | WorkloadState::Failed
                ),
            },
        }
    }

    fn starts(&self) -> bool {
        self.action != WorkloadAction::Stop
    }

    fn is_live(&self) -> bool {
        !self.tx.is_closed()
    }
}

/// How long [`NodeWorkloadTracker::manage_scoped_with`] waits for the node's reply.
#[derive(Debug, Clone, Copy)]
pub struct WaitPolicy {
    pub timeout: Duration,
    /// Send the node a best-effort Stop when a Start or Restart times out, so a workload that
    /// came up too late is not left running with nobody owning it.
    pub reap_on_timeout: bool,
}

impl WaitPolicy {
    /// The control-plane dispatcher: wait long, and clean up after a start that never answered.
    pub const DISPATCH: Self = Self {
        timeout: Duration::from_secs(600),
        reap_on_timeout: true,
    };

    /// An HTTP request: bounded, and a slow start is left to finish.
    #[must_use]
    pub const fn request(timeout: Duration) -> Self {
        Self {
            timeout,
            reap_on_timeout: false,
        }
    }
}

#[derive(Default)]
struct TrackerState {
    scopes: HashMap<String, Scope>,
    workloads: HashMap<String, TrackedWorkload>,
    waiters: HashMap<String, Vec<Waiter>>,
    /// Node a `ManageWorkload` for each workload id was dispatched to; only that node may
    /// report status for it.
    expected_nodes: HashMap<String, String>,
}

impl TrackerState {
    fn has_live_waiter(&self, id: &str) -> bool {
        self.waiters
            .get(id)
            .is_some_and(|w| w.iter().any(Waiter::is_live))
    }

    /// Registers a waiter for `action` on `workload_id` (expected on `node_id`).
    fn register(
        &mut self,
        node_id: &str,
        workload_id: &str,
        action: WorkloadAction,
    ) -> oneshot::Receiver<TrackedWorkload> {
        let (tx, rx) = oneshot::channel();
        self.expected_nodes
            .insert(workload_id.to_owned(), node_id.to_owned());
        // A stale entry another node squatted on or left behind must not satisfy this request.
        if self
            .workloads
            .get(workload_id)
            .is_some_and(|cur| cur.node_id != node_id)
        {
            self.workloads.remove(workload_id);
        }
        let list = self.waiters.entry(workload_id.to_owned()).or_default();
        list.retain(Waiter::is_live);
        list.push(Waiter { action, tx });
        rx
    }
}

/// Tracks workloads across all connected runner nodes.
#[derive(Default)]
pub struct NodeWorkloadTracker {
    state: Mutex<TrackerState>,
}

impl NodeWorkloadTracker {
    fn lock(&self) -> std::sync::MutexGuard<'_, TrackerState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Records a [`ClientFrame::WorkloadStatus`] update from `node_id` and
    /// notifies the callers awaiting that kind of status for `workload_id`.
    ///
    /// Returns `None` (and changes nothing) when the update is not acceptable: the workload was
    /// requested from, or is already tracked on, a different node, or it is tracked for a
    /// different workspace. A node can therefore never overwrite, remove or wake waiters for
    /// another node's workloads. A `Stopped` or `Failed` status forgets the workload entirely.
    #[allow(clippy::too_many_arguments)]
    pub fn record_status(
        &self,
        node_id: &str,
        workspace_id: Uuid,
        workload_id: String,
        kind: WorkloadKind,
        state: WorkloadState,
        endpoints: BTreeMap<String, String>,
        message: Option<String>,
    ) -> Option<TrackedWorkload> {
        let entry = TrackedWorkload {
            workload_id: workload_id.clone(),
            node_id: node_id.to_owned(),
            workspace_id,
            kind,
            state,
            endpoints,
            message,
            updated_at: Utc::now(),
        };
        let woken =
            {
                let mut guard = self.lock();
                if guard.scopes.get(&workload_id).is_some_and(|s| {
                    s.workspace != workspace_id || s.kind != kind || s.node != node_id
                }) || guard
                    .expected_nodes
                    .get(&workload_id)
                    .is_some_and(|expected| expected != node_id)
                    || guard.workloads.get(&workload_id).is_some_and(|cur| {
                        cur.node_id != node_id || cur.workspace_id != workspace_id
                    })
                {
                    return None;
                }
                if matches!(state, WorkloadState::Stopped | WorkloadState::Failed) {
                    // A start still waiting for its reply owns the scope (a late Stopped from an
                    // earlier request must not take its handle away).
                    let restarting = guard
                        .waiters
                        .get(&workload_id)
                        .is_some_and(|w| w.iter().any(|w| w.is_live() && w.starts()));
                    if !restarting {
                        guard.scopes.remove(&workload_id);
                    }
                    guard.workloads.remove(&workload_id);
                    guard.expected_nodes.remove(&workload_id);
                } else {
                    // Unsolicited first report: this node now owns the id.
                    guard
                        .expected_nodes
                        .insert(workload_id.clone(), node_id.to_owned());
                    guard.workloads.insert(workload_id.clone(), entry.clone());
                }
                let mut woken = Vec::new();
                if let Some(list) = guard.waiters.remove(&workload_id) {
                    let mut kept = Vec::new();
                    for w in list {
                        if w.accepts(kind, state) {
                            woken.push(w.tx);
                        } else if w.is_live() {
                            kept.push(w);
                        }
                    }
                    if !kept.is_empty() {
                        guard.waiters.insert(workload_id.clone(), kept);
                    }
                }
                woken
            };
        for tx in woken {
            let _ = tx.send(entry.clone());
        }
        Some(entry)
    }

    #[must_use]
    pub fn get(&self, workload_id: &str) -> Option<TrackedWorkload> {
        self.lock().workloads.get(workload_id).cloned()
    }

    #[must_use]
    pub fn list_for_workspace(&self, workspace_id: Uuid) -> Vec<TrackedWorkload> {
        self.lock()
            .workloads
            .values()
            .filter(|w| w.workspace_id == workspace_id)
            .cloned()
            .collect()
    }

    /// Prepare a scoped launch on the node holding the run, waiting like the dispatcher does
    /// ([`WaitPolicy::DISPATCH`]). See [`Self::manage_scoped_with`].
    #[allow(clippy::too_many_arguments)]
    pub async fn manage_scoped(
        &self,
        leases: &NodeLeaseCoordinator,
        node_id: &str,
        workspace: Uuid,
        chat: Uuid,
        run: Uuid,
        kind: WorkloadKind,
        action: WorkloadAction,
        payload: serde_json::Value,
    ) -> Result<TrackedWorkload, NodeWorkloadError> {
        self.manage_scoped_with(
            leases,
            node_id,
            workspace,
            chat,
            run,
            kind,
            action,
            payload,
            WaitPolicy::DISPATCH,
        )
        .await
    }

    /// Prepare a scoped launch on the node holding the run. The capability is
    /// private to this dispatch and the authenticated proxy, never a status field.
    ///
    /// A Start or Restart replaces the recorded scope (new run, new handle); a Stop acts on the
    /// recorded scope (its node, run and handle) so it can always tear down what the node
    /// holds, even after the chat moved to a newer run. The busy check and the waiter
    /// registration are one critical section.
    #[allow(clippy::too_many_arguments)]
    pub async fn manage_scoped_with(
        &self,
        leases: &NodeLeaseCoordinator,
        node_id: &str,
        workspace: Uuid,
        chat: Uuid,
        run: Uuid,
        kind: WorkloadKind,
        action: WorkloadAction,
        payload: serde_json::Value,
        wait: WaitPolicy,
    ) -> Result<TrackedWorkload, NodeWorkloadError> {
        use vesper_node_proto::NodeAdminState;
        let prefix = match kind {
            WorkloadKind::Playground => "playground",
            WorkloadKind::DevSession => "dev",
            WorkloadKind::TestEnvironment => "test",
            _ => return Err(NodeWorkloadError::InvalidScope),
        };
        let id = format!("{prefix}:{chat}");
        let stopping = action == WorkloadAction::Stop;
        let target = if stopping {
            self.lock()
                .scopes
                .get(&id)
                .filter(|s| s.workspace == workspace && s.kind == kind)
                .map(|s| s.node.clone())
        } else {
            None
        };
        let node_id = target.as_deref().unwrap_or(node_id);
        let node = leases
            .connected_node(node_id)
            .ok_or(NodeWorkloadError::InvalidScope)?;
        if node.workspace_id != workspace
            || node
                .pinned_chat_id
                .as_ref()
                .is_some_and(|c| c != &chat.to_string())
            || (!stopping && node.admin_state != NodeAdminState::Active)
        {
            return Err(NodeWorkloadError::InvalidScope);
        }
        let (handle, run, rx) = {
            let mut g = self.lock();
            if g.has_live_waiter(&id) {
                return Err(NodeWorkloadError::Busy);
            }
            let (handle, run) = match g.scopes.get_mut(&id) {
                Some(scope) if scope.workspace != workspace || scope.kind != kind => {
                    return Err(NodeWorkloadError::InvalidScope);
                }
                Some(scope) if stopping => {
                    if scope.node != node_id {
                        return Err(NodeWorkloadError::InvalidScope);
                    }
                    (scope.handle, scope.run)
                }
                Some(scope) if scope.node == node_id && scope.run == run => (scope.handle, run),
                _ => {
                    let handle = Uuid::new_v4();
                    g.scopes.insert(
                        id.clone(),
                        Scope {
                            node: node_id.into(),
                            workspace,
                            run,
                            kind,
                            handle,
                        },
                    );
                    (handle, run)
                }
            };
            let rx = g.register(node_id, &id, action);
            (handle, run, rx)
        };
        let spec = WorkloadSpec {
            workload_id: id.clone(),
            kind,
            workspace_id: workspace.to_string(),
            run_id: Some(run.to_string()),
            config: serde_json::json!({"chat_id":chat, "handle":handle, "payload":payload}),
            env: BTreeMap::new(),
            exposed_ports: vec![],
        };
        let result = self
            .send_and_wait(leases, node_id, action, spec.clone(), wait.timeout, rx)
            .await;
        if wait.reap_on_timeout && !stopping && matches!(result, Err(NodeWorkloadError::Timeout(_)))
        {
            let _ = leases
                .send_server_frame(
                    node_id,
                    ServerFrame::ManageWorkload {
                        action: WorkloadAction::Stop,
                        spec,
                    },
                )
                .await;
        }
        result
    }

    pub fn scoped_handle(&self, id: &str, workspace: Uuid, run: Uuid, node: &str) -> Option<Uuid> {
        let g = self.lock();
        let scope = g.scopes.get(id)?;
        let current = g.workloads.get(id)?;
        (scope.workspace == workspace
            && scope.run == run
            && scope.node == node
            && current.state == WorkloadState::Running
            && current.kind == scope.kind
            && current.node_id == node
            && current.workspace_id == workspace)
            .then_some(scope.handle)
    }

    /// Sends `ServerFrame::ManageWorkload` to `node_id` and waits up to
    /// `timeout` for the node's `WorkloadStatus` response.
    pub async fn manage_and_wait(
        &self,
        leases: &NodeLeaseCoordinator,
        node_id: &str,
        action: WorkloadAction,
        spec: WorkloadSpec,
        timeout: Duration,
    ) -> Result<TrackedWorkload, NodeWorkloadError> {
        let rx = self.lock().register(node_id, &spec.workload_id, action);
        self.send_and_wait(leases, node_id, action, spec, timeout, rx)
            .await
    }

    async fn send_and_wait(
        &self,
        leases: &NodeLeaseCoordinator,
        node_id: &str,
        action: WorkloadAction,
        spec: WorkloadSpec,
        timeout: Duration,
        rx: oneshot::Receiver<TrackedWorkload>,
    ) -> Result<TrackedWorkload, NodeWorkloadError> {
        let workload_id = spec.workload_id.clone();
        if let Err(err) = leases
            .send_server_frame(node_id, ServerFrame::ManageWorkload { action, spec })
            .await
        {
            drop(rx);
            let mut guard = self.lock();
            if let Some(list) = guard.waiters.get_mut(&workload_id) {
                list.retain(Waiter::is_live);
                if list.is_empty() {
                    guard.waiters.remove(&workload_id);
                }
            }
            // Nothing was sent, so nothing is expected from this node.
            if !guard.workloads.contains_key(&workload_id) && !guard.has_live_waiter(&workload_id) {
                guard.expected_nodes.remove(&workload_id);
            }
            return Err(NodeWorkloadError::Lease(err));
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(status)) => Ok(status),
            Ok(Err(_)) => Err(NodeWorkloadError::ChannelClosed(workload_id)),
            Err(_) => Err(NodeWorkloadError::Timeout(workload_id)),
        }
    }

    /// Marks all workloads hosted by `node_id` as stopped on disconnect.
    pub fn on_node_disconnected(&self, node_id: &str) {
        let mut wakeups = Vec::new();
        {
            let mut guard = self.lock();
            guard.scopes.retain(|_, s| s.node != node_id);
            let pending: Vec<_> = guard
                .expected_nodes
                .iter()
                .filter(|(_, n)| *n == node_id)
                .map(|(id, _)| id.clone())
                .collect();
            for id in pending {
                if !guard.workloads.contains_key(&id) {
                    guard.waiters.remove(&id);
                }
            }
            guard.expected_nodes.retain(|_, n| n != node_id);
            let keys: Vec<String> = guard
                .workloads
                .iter()
                .filter(|(_, v)| v.node_id == node_id)
                .map(|(k, _)| k.clone())
                .collect();
            for key in keys {
                if let Some(mut entry) = guard.workloads.remove(&key) {
                    entry.state = WorkloadState::Stopped;
                    entry.message = Some("runner node disconnected".to_owned());
                    entry.updated_at = Utc::now();
                    if let Some(waiters) = guard.waiters.remove(&key) {
                        for w in waiters {
                            wakeups.push((w.tx, entry.clone()));
                        }
                    }
                }
            }
        }
        for (tx, entry) in wakeups {
            let _ = tx.send(entry);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_port_parses_loopback_endpoints() {
        let mut endpoints = BTreeMap::new();
        endpoints.insert("http".to_owned(), "http://127.0.0.1:4321".to_owned());
        let wl = TrackedWorkload {
            workload_id: "pg-1".to_owned(),
            node_id: "node-1".to_owned(),
            workspace_id: Uuid::now_v7(),
            kind: WorkloadKind::Playground,
            state: WorkloadState::Running,
            endpoints,
            message: None,
            updated_at: Utc::now(),
        };
        assert_eq!(wl.primary_port(), Some(4321));
    }

    fn wl(ports: &[(&str, &str)]) -> BTreeMap<String, String> {
        ports
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn workload_status_only_accepted_from_owning_node() {
        let t = NodeWorkloadTracker::default();
        let ws = Uuid::now_v7();
        let rec = |node: &str, ws, state| {
            t.record_status(
                node,
                ws,
                "pg-1".into(),
                WorkloadKind::Playground,
                state,
                wl(&[("http", "127.0.0.1:4000")]),
                None,
            )
        };
        assert!(rec("node-a", ws, WorkloadState::Running).is_some());
        // Another node can neither overwrite nor stop it.
        assert!(rec("node-b", ws, WorkloadState::Running).is_none());
        assert!(rec("node-b", ws, WorkloadState::Stopped).is_none());
        assert_eq!(t.get("pg-1").unwrap().node_id, "node-a");
        // A different workspace claim from the same node is refused too.
        assert!(rec("node-a", Uuid::now_v7(), WorkloadState::Running).is_none());
        assert!(rec("node-a", ws, WorkloadState::Stopped).is_some());
        assert!(t.get("pg-1").is_none());
    }

    #[tokio::test]
    async fn workload_requested_from_node_ignores_other_nodes_status() {
        let t = NodeWorkloadTracker::default();
        let ws = Uuid::now_v7();
        {
            let mut g = t.lock();
            g.expected_nodes.insert("pg-2".into(), "node-a".into());
        }
        assert!(
            t.record_status(
                "node-evil",
                ws,
                "pg-2".into(),
                WorkloadKind::Playground,
                WorkloadState::Running,
                wl(&[("http", "127.0.0.1:1")]),
                None,
            )
            .is_none()
        );
        assert!(t.get("pg-2").is_none());
        assert!(
            t.record_status(
                "node-a",
                ws,
                "pg-2".into(),
                WorkloadKind::Playground,
                WorkloadState::Running,
                wl(&[("http", "127.0.0.1:2"), ("vnc", "127.0.0.1:3")]),
                None,
            )
            .is_some()
        );
        let tracked = t.get("pg-2").unwrap();
        assert!(tracked.advertises_port(3));
        assert!(!tracked.advertises_port(22));
        assert_eq!(tracked.select_port(Some(3)), Some(3));
        assert_eq!(tracked.select_port(Some(22)), None);
        assert_eq!(tracked.select_port(None), Some(2));
        assert_eq!(tracked.advertised_ports(), vec![2, 3]);
    }

    // ---- request/reply correlation, scope lifecycle and pruning ----

    use std::sync::Arc;
    use vesper_node_proto::{NodeAdminState, NodeDiskStats, NodePowerState};

    use crate::node_lease::{NodeConnectionHandle, NodeRegistration};

    fn connect(leases: &NodeLeaseCoordinator, node: &str, ws: Uuid) -> NodeConnectionHandle {
        leases
            .register_node(NodeRegistration {
                node_id: node.to_owned(),
                workspace_id: ws,
                name: node.to_owned(),
                hostname: "host".to_owned(),
                os: "linux".to_owned(),
                arch: "x86_64".to_owned(),
                backends: vec!["microvm".to_owned()],
                capabilities: Vec::new(),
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
            })
            .unwrap()
    }

    async fn next_manage(h: &mut NodeConnectionHandle) -> (WorkloadAction, WorkloadSpec) {
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(5), h.rx.recv())
                .await
                .unwrap()
                .unwrap();
            if let ServerFrame::ManageWorkload { action, spec } = frame {
                return (action, spec);
            }
        }
    }

    fn report(t: &NodeWorkloadTracker, node: &str, ws: Uuid, id: &str, state: WorkloadState) {
        assert!(
            t.record_status(
                node,
                ws,
                id.to_owned(),
                WorkloadKind::DevSession,
                state,
                wl(&[("pty", "127.0.0.1:9")]),
                None,
            )
            .is_some()
        );
    }

    struct Harness {
        t: Arc<NodeWorkloadTracker>,
        leases: Arc<NodeLeaseCoordinator>,
        node: NodeConnectionHandle,
        ws: Uuid,
        chat: Uuid,
    }

    fn harness() -> Harness {
        let leases = Arc::new(NodeLeaseCoordinator::default());
        let ws = Uuid::now_v7();
        let node = connect(&leases, "node-a", ws);
        Harness {
            t: Arc::default(),
            leases,
            node,
            ws,
            chat: Uuid::now_v7(),
        }
    }

    impl Harness {
        fn manage(
            &self,
            run: Uuid,
            action: WorkloadAction,
            wait: WaitPolicy,
        ) -> tokio::task::JoinHandle<Result<TrackedWorkload, NodeWorkloadError>> {
            let (t, leases, ws, chat) = (self.t.clone(), self.leases.clone(), self.ws, self.chat);
            tokio::spawn(async move {
                t.manage_scoped_with(
                    &leases,
                    "node-a",
                    ws,
                    chat,
                    run,
                    WorkloadKind::DevSession,
                    action,
                    serde_json::Value::Null,
                    wait,
                )
                .await
            })
        }

        fn id(&self) -> String {
            format!("dev:{}", self.chat)
        }
    }

    const LONG: WaitPolicy = WaitPolicy::request(Duration::from_secs(30));

    #[tokio::test]
    async fn late_running_reply_does_not_satisfy_a_later_stop() {
        let mut h = harness();
        let stop = h.manage(Uuid::now_v7(), WorkloadAction::Stop, LONG);
        let (action, _) = next_manage(&mut h.node).await;
        assert_eq!(action, WorkloadAction::Stop);
        // The reply to an earlier, timed-out Start arrives now.
        report(&h.t, "node-a", h.ws, &h.id(), WorkloadState::Running);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!stop.is_finished(), "a Running reply answered a Stop");
        report(&h.t, "node-a", h.ws, &h.id(), WorkloadState::Stopped);
        let done = stop.await.unwrap().unwrap();
        assert_eq!(done.state, WorkloadState::Stopped);
    }

    #[tokio::test]
    async fn start_timeout_sends_a_best_effort_stop() {
        let mut h = harness();
        let wait = WaitPolicy {
            timeout: Duration::from_millis(50),
            reap_on_timeout: true,
        };
        let start = h.manage(Uuid::now_v7(), WorkloadAction::Start, wait);
        assert_eq!(next_manage(&mut h.node).await.0, WorkloadAction::Start);
        assert!(matches!(
            start.await.unwrap(),
            Err(NodeWorkloadError::Timeout(_))
        ));
        assert_eq!(next_manage(&mut h.node).await.0, WorkloadAction::Stop);
    }

    #[tokio::test]
    async fn bounded_request_wait_does_not_reap_a_slow_start() {
        let mut h = harness();
        let start = h.manage(
            Uuid::now_v7(),
            WorkloadAction::Start,
            WaitPolicy::request(Duration::from_millis(50)),
        );
        assert_eq!(next_manage(&mut h.node).await.0, WorkloadAction::Start);
        assert!(matches!(
            start.await.unwrap(),
            Err(NodeWorkloadError::Timeout(_))
        ));
        assert!(
            tokio::time::timeout(Duration::from_millis(100), h.node.rx.recv())
                .await
                .is_err(),
            "a bounded request must leave the slow start running"
        );
    }

    #[tokio::test]
    async fn second_action_while_one_is_pending_is_busy() {
        let mut h = harness();
        let run = Uuid::now_v7();
        let first = h.manage(run, WorkloadAction::Start, LONG);
        next_manage(&mut h.node).await;
        let second = h.manage(run, WorkloadAction::Start, LONG).await.unwrap();
        assert_eq!(second.unwrap_err(), NodeWorkloadError::Busy);
        report(&h.t, "node-a", h.ws, &h.id(), WorkloadState::Running);
        assert!(first.await.unwrap().is_ok());
    }

    #[tokio::test]
    async fn stop_acts_on_the_recorded_scope_after_the_chat_moves_to_a_new_run() {
        let mut h = harness();
        let (old_run, new_run) = (Uuid::now_v7(), Uuid::now_v7());
        let start = h.manage(old_run, WorkloadAction::Start, LONG);
        let (_, started) = next_manage(&mut h.node).await;
        report(&h.t, "node-a", h.ws, &h.id(), WorkloadState::Running);
        start.await.unwrap().unwrap();

        let stop = h.manage(new_run, WorkloadAction::Stop, LONG);
        let (action, spec) = next_manage(&mut h.node).await;
        assert_eq!(action, WorkloadAction::Stop);
        assert_eq!(spec.run_id, Some(old_run.to_string()));
        assert_eq!(spec.config["handle"], started.config["handle"]);
        report(&h.t, "node-a", h.ws, &h.id(), WorkloadState::Stopped);
        assert_eq!(stop.await.unwrap().unwrap().state, WorkloadState::Stopped);
    }

    #[tokio::test]
    async fn start_on_a_new_run_replaces_the_scope_and_handle() {
        let mut h = harness();
        let (old_run, new_run) = (Uuid::now_v7(), Uuid::now_v7());
        let first = h.manage(old_run, WorkloadAction::Start, LONG);
        let (_, a) = next_manage(&mut h.node).await;
        report(&h.t, "node-a", h.ws, &h.id(), WorkloadState::Running);
        first.await.unwrap().unwrap();

        let second = h.manage(new_run, WorkloadAction::Start, LONG);
        let (_, b) = next_manage(&mut h.node).await;
        assert_eq!(b.run_id, Some(new_run.to_string()));
        assert_ne!(a.config["handle"], b.config["handle"]);
        report(&h.t, "node-a", h.ws, &h.id(), WorkloadState::Running);
        second.await.unwrap().unwrap();
        let handle: Uuid = serde_json::from_value(b.config["handle"].clone()).unwrap();
        assert_eq!(
            h.t.scoped_handle(&h.id(), h.ws, new_run, "node-a"),
            Some(handle)
        );
    }

    #[test]
    fn stopped_and_failed_forget_the_workload_entirely() {
        let t = NodeWorkloadTracker::default();
        let ws = Uuid::now_v7();
        for state in [WorkloadState::Stopped, WorkloadState::Failed] {
            report(&t, "node-a", ws, "dev:x", WorkloadState::Running);
            assert!(t.get("dev:x").is_some());
            report(&t, "node-a", ws, "dev:x", state);
            assert!(t.get("dev:x").is_none());
            let g = t.lock();
            assert!(!g.expected_nodes.contains_key("dev:x"), "{state:?}");
            assert!(!g.workloads.contains_key("dev:x"), "{state:?}");
        }
    }

    #[tokio::test]
    async fn late_stopped_does_not_drop_the_scope_of_a_pending_start() {
        let mut h = harness();
        let run = Uuid::now_v7();
        let start = h.manage(run, WorkloadAction::Start, LONG);
        next_manage(&mut h.node).await;
        // The reply to an earlier Stop.
        report(&h.t, "node-a", h.ws, &h.id(), WorkloadState::Stopped);
        assert!(h.t.lock().scopes.contains_key(&h.id()));
        assert!(!start.is_finished());
        report(&h.t, "node-a", h.ws, &h.id(), WorkloadState::Running);
        start.await.unwrap().unwrap();
        assert!(h.t.scoped_handle(&h.id(), h.ws, run, "node-a").is_some());
    }
}
