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
use vesper_proto::runner_node::{
    ServerFrame, WorkloadAction, WorkloadKind, WorkloadSpec, WorkloadState,
};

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

#[derive(Default)]
struct TrackerState {
    scopes: HashMap<String, Scope>,
    workloads: HashMap<String, TrackedWorkload>,
    waiters: HashMap<String, Vec<oneshot::Sender<TrackedWorkload>>>,
    /// Node a `ManageWorkload` for each workload id was dispatched to; only that node may
    /// report status for it.
    expected_nodes: HashMap<String, String>,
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
    /// notifies any callers awaiting a status transition for `workload_id`.
    ///
    /// Returns `None` (and changes nothing) when the update is not acceptable: the workload was
    /// requested from, or is already tracked on, a different node, or it is tracked for a
    /// different workspace. A node can therefore never overwrite, remove or wake waiters for
    /// another node's workloads.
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
        let waiters = {
            let mut guard = self.lock();
            if let Some(scope) = guard.scopes.get(&workload_id) {
                if scope.workspace != workspace_id || scope.kind != kind || scope.node != node_id {
                    return None;
                }
                if matches!(state, WorkloadState::Stopped | WorkloadState::Failed) {
                    guard.scopes.remove(&workload_id);
                }
            }
            if guard
                .expected_nodes
                .get(&workload_id)
                .is_some_and(|expected| expected != node_id)
            {
                return None;
            }
            if guard
                .workloads
                .get(&workload_id)
                .is_some_and(|cur| cur.node_id != node_id || cur.workspace_id != workspace_id)
            {
                return None;
            }
            if matches!(state, WorkloadState::Stopped) {
                guard.workloads.remove(&workload_id);
                guard.expected_nodes.remove(&workload_id);
            } else {
                // Unsolicited first report: this node now owns the id.
                guard
                    .expected_nodes
                    .insert(workload_id.clone(), node_id.to_owned());
                guard.workloads.insert(workload_id.clone(), entry.clone());
            }
            guard.waiters.remove(&workload_id).unwrap_or_default()
        };
        for tx in waiters {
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

    /// Prepare a scoped launch on the node holding the run. The capability is
    /// private to this dispatch and the authenticated proxy, never a status field.
    #[allow(clippy::too_many_arguments)]
    pub async fn manage_scoped(
        &self, leases: &NodeLeaseCoordinator, node_id: &str, workspace: Uuid,
        chat: Uuid, run: Uuid, kind: WorkloadKind, action: WorkloadAction,
        payload: serde_json::Value,
    ) -> Result<TrackedWorkload, NodeWorkloadError> {
        use vesper_proto::runner_node::NodeAdminState;
        let prefix = match kind {
            WorkloadKind::Playground => "playground",
            WorkloadKind::DevSession => "dev",
            WorkloadKind::TestEnvironment => "test",
            _ => return Err(NodeWorkloadError::InvalidScope),
        };
        let id = format!("{prefix}:{chat}");
        let node = leases.connected_node(node_id).ok_or(NodeWorkloadError::InvalidScope)?;
        if node.workspace_id != workspace ||
            node.pinned_chat_id.as_ref().is_some_and(|c| c != &chat.to_string()) ||
            (action != WorkloadAction::Stop && node.admin_state != NodeAdminState::Active) {
            return Err(NodeWorkloadError::InvalidScope);
        }
        let handle = {
            let mut g = self.lock();
            if g.waiters.get(&id).is_some_and(|w| w.iter().any(|s| !s.is_closed())) {
                return Err(NodeWorkloadError::Busy);
            }
            if let Some(scope) = g.scopes.get(&id) {
                if scope.node != node_id || scope.workspace != workspace || scope.run != run || scope.kind != kind {
                    return Err(NodeWorkloadError::InvalidScope);
                }
            }
            let scope = g.scopes.entry(id.clone()).or_insert_with(|| Scope {
                node: node_id.into(), workspace, run, kind, handle: Uuid::new_v4(),
            });
            scope.handle
        };
        let spec = WorkloadSpec {
            workload_id: id.clone(), kind, workspace_id: workspace.to_string(), run_id: Some(run.to_string()),
            config: serde_json::json!({"chat_id":chat, "handle":handle, "payload":payload}),
            env: BTreeMap::new(), exposed_ports: vec![],
        };
        self.manage_and_wait(leases,node_id,action,spec,Duration::from_secs(600)).await
    }

    pub fn scoped_handle(&self, id: &str, workspace: Uuid, run: Uuid, node: &str) -> Option<Uuid> {
        let g = self.lock();
        let scope = g.scopes.get(id)?;
        let current = g.workloads.get(id)?;
        (scope.workspace == workspace && scope.run == run && scope.node == node &&
            current.state == WorkloadState::Running && current.kind == scope.kind &&
            current.node_id == node && current.workspace_id == workspace).then_some(scope.handle)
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
        let workload_id = spec.workload_id.clone();
        let (tx, rx) = oneshot::channel();
        {
            let mut guard = self.lock();
            guard
                .expected_nodes
                .insert(workload_id.clone(), node_id.to_owned());
            // A stale entry another node squatted on or left behind must not satisfy this request.
            if guard
                .workloads
                .get(&workload_id)
                .is_some_and(|cur| cur.node_id != node_id)
            {
                guard.workloads.remove(&workload_id);
            }
            guard
                .waiters
                .entry(workload_id.clone())
                .or_default()
                .push(tx);
        }

        if let Err(err) = leases
            .send_server_frame(node_id, ServerFrame::ManageWorkload { action, spec })
            .await
        {
            let mut guard = self.lock();
            guard.waiters.remove(&workload_id);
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
            let pending: Vec<_> = guard.expected_nodes.iter().filter(|(_,n)| *n == node_id).map(|(id,_)| id.clone()).collect();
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
                        for tx in waiters {
                            wakeups.push((tx, entry.clone()));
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
}
