//! Plane 1 `NodeLeaseCoordinator`: manages outbound runner node WebSocket links,
//! turn assignment leases, monotonic `TurnEvents` deduplication, steering/cancel,
//! and turn settlement.
//!
//! Lock discipline: `NodeLeaseCoordinator` uses an internal `std::sync::Mutex`
//! for fast synchronous state transitions and **never** holds a `MutexGuard`
//! across an `.await` point.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde_json::json;
use serde_json::value::RawValue;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;
use vesper_node_proto::harness_caps::harness_compatible;
use vesper_node_proto::{
    ClassifyToolRequest, ClassifyToolResult, ClientFrame, DEFAULT_NODE_HEARTBEAT_INTERVAL_SECS,
    DEFAULT_NODE_LEASE_TTL_SECS, MAX_EXTRA_REPORTED_LEASES, NODE_FEATURE_REFRESHED_LOGINS,
    NODE_FEATURE_REFRESHED_LOGINS_ACK, NODE_FEATURE_TOOL_CLASSIFIER,
    NODE_FEATURE_TURN_COMPLETE_ACK, NodeAdminState, NodeDiskStats, NodePowerState,
    NodeResourceStats, NodeSandboxKind, PreparedTurnSpec, RUNNER_NODE_PROTOCOL_VERSION,
    RunningLease, ServerFrame, TurnEventItem,
};
use vesper_node_proto::{RunnerTurnEvent, RunnerTurnUsage};
use vesper_proto::events::{CHAT_DELTA_TYPE, ChatDeltaEvent, RUN_EVENT_TYPE, RunEventPush};

use crate::hub::Hub;

const SERVER_CHANNEL_CAPACITY: usize = 128;

/// How long a non-assignment frame (steer, cancel, job request) may wait for
/// room in a node's outbound channel before the send fails. A stalled node
/// must never block the dispatcher.
const SEND_TIMEOUT: Duration = Duration::from_secs(2);

/// Errors returned by [`NodeLeaseCoordinator`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NodeLeaseError {
    #[error("runner node {0} is not connected")]
    NodeNotConnected(String),
    #[error("runner node {0} is draining and cannot accept turns")]
    NodeDraining(String),
    #[error("runner node {0} is paused on battery power (ac_only)")]
    NodeOnBattery(String),
    #[error("runner node {0} has no free execution slots")]
    NoCapacity(String),
    #[error("runner node channel closed for {0}")]
    ChannelClosed(String),
    #[error("turn {0} is already assigned to an active lease")]
    TurnAlreadyAssigned(String),
    #[error("turn {0} has no active node lease")]
    UnknownTurn(String),
    #[error("lease {lease_id} does not match active lease for turn {turn_id}")]
    InvalidLease { turn_id: String, lease_id: String },
    #[error("invalid node hello frame: {0}")]
    InvalidHello(String),
    #[error("frame run {run_id} does not match the run leased for turn {turn_id}")]
    RunMismatch { turn_id: String, run_id: String },
    #[error("turn {0} is already being settled")]
    SettlementInProgress(String),
}

/// Metadata supplied when registering a connected runner node after `NodeHello`.
#[derive(Debug, Clone)]
pub struct NodeRegistration {
    pub node_id: String,
    pub workspace_id: Uuid,
    pub name: String,
    pub hostname: String,
    pub os: String,
    pub arch: String,
    pub backends: Vec<String>,
    pub capabilities: Vec<String>,
    pub slot_limit: u32,
    pub active_slots: u32,
    pub power_state: NodePowerState,
    pub ac_only: bool,
    pub admin_state: NodeAdminState,
    pub tailscale_addrs: Vec<String>,
    pub disk_stats: NodeDiskStats,
    pub sandbox_kind: NodeSandboxKind,
    pub resources: NodeResourceStats,
    pub version: String,
    /// Kept for source compatibility; never trusted. Leases are only
    /// re-adopted from DB-verified [`AdoptableLease`]s.
    pub running_turn_ids: Vec<String>,
    pub pinned_chat_id: Option<String>,
}

/// Returns the leases a `NodeHello` or `Heartbeat` frame reports, trimmed,
/// deduplicated by turn and capped at `slot_limit + MAX_EXTRA_REPORTED_LEASES`.
#[must_use]
pub fn reported_running_leases(frame: &ClientFrame) -> Vec<RunningLease> {
    let (leases, slot_limit) = match frame {
        ClientFrame::NodeHello {
            running_leases,
            slot_limit,
            ..
        }
        | ClientFrame::Heartbeat {
            running_leases,
            slot_limit,
            ..
        } => (running_leases, *slot_limit),
        _ => return Vec::new(),
    };
    cap_reported_leases(leases, slot_limit)
}

/// Caps a node-reported lease list (see [`reported_running_leases`]).
#[must_use]
pub fn cap_reported_leases(leases: &[RunningLease], slot_limit: u32) -> Vec<RunningLease> {
    let cap = usize::try_from(slot_limit)
        .unwrap_or(usize::MAX)
        .saturating_add(MAX_EXTRA_REPORTED_LEASES);
    let mut seen = HashSet::new();
    leases
        .iter()
        .filter_map(|l| {
            let turn_id = l.turn_id.trim();
            let lease_id = l.lease_id.trim();
            (!turn_id.is_empty() && !lease_id.is_empty() && seen.insert(turn_id.to_owned())).then(
                || RunningLease {
                    turn_id: turn_id.to_owned(),
                    lease_id: lease_id.to_owned(),
                },
            )
        })
        .take(cap)
        .collect()
}

/// A node-reported lease the control plane verified against its persisted
/// assignment (`run_turns.leased_node_id` / `node_lease_id`, status
/// `running`, run in the node's workspace). Its run, chat and workspace come
/// from the database, never from the node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdoptableLease {
    pub turn_id: String,
    pub lease_id: String,
    pub run_id: String,
    pub chat_id: Option<String>,
    pub workspace_id: Uuid,
}

/// Split of a node's reported leases against in-memory state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReportedLeaseTriage {
    /// Not leased in memory: adopt only after DB verification.
    pub unknown: Vec<RunningLease>,
    /// Leased in memory to another node, or to this node under another lease
    /// id: the node must stop executing it.
    pub conflicting: Vec<RunningLease>,
}

/// The server-side facts of a lease a node just accepted, for persisting it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptedNodeLease {
    pub node_id: String,
    pub turn_id: String,
    pub run_id: String,
    pub lease_id: String,
    pub workspace_id: Uuid,
    pub lease_ttl_secs: u64,
}

/// Outcome of [`NodeLeaseCoordinator::begin_turn_events`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnEventsDecision {
    /// No lease for this turn held by this node under this lease id.
    InvalidLease,
    /// Already accepted batch: ack without storing or publishing again.
    Duplicate,
    /// New batch: store it, then [`NodeLeaseCoordinator::publish_turn_events`]
    /// (or [`NodeLeaseCoordinator::rollback_turn_events`] if storing failed).
    New {
        run_id: String,
        chat_id: Option<String>,
    },
}

impl NodeRegistration {
    /// Constructs a [`NodeRegistration`] from a [`ClientFrame::NodeHello`] frame
    /// combined with the authenticated DB node's `workspace_id` and `admin_state`.
    pub fn from_hello(
        workspace_id: Uuid,
        admin_state: NodeAdminState,
        db_ac_only: bool,
        frame: &ClientFrame,
    ) -> Result<Self, NodeLeaseError> {
        match frame {
            ClientFrame::NodeHello {
                protocol_version,
                node_id,
                name,
                hostname,
                os,
                arch,
                backends,
                capabilities,
                slot_limit,
                active_slots,
                power_state,
                ac_only,
                tailscale_addrs,
                disk_stats,
                sandbox_kind,
                resources,
                version,
                pinned_chat_id,
                running_leases: _,
                fresh_boot: _,
            } => {
                if *protocol_version != RUNNER_NODE_PROTOCOL_VERSION {
                    return Err(NodeLeaseError::InvalidHello(format!(
                        "unsupported protocol_version {protocol_version} (expected {RUNNER_NODE_PROTOCOL_VERSION})"
                    )));
                }
                let trimmed_id = node_id.trim();
                if trimmed_id.is_empty() {
                    return Err(NodeLeaseError::InvalidHello(
                        "node_id must not be empty".to_owned(),
                    ));
                }
                Ok(Self {
                    node_id: trimmed_id.to_owned(),
                    workspace_id,
                    name: if name.trim().is_empty() {
                        trimmed_id.to_owned()
                    } else {
                        name.trim().to_owned()
                    },
                    hostname: hostname.trim().to_owned(),
                    os: os.trim().to_owned(),
                    arch: arch.trim().to_owned(),
                    backends: backends.clone(),
                    capabilities: capabilities.clone(),
                    slot_limit: *slot_limit,
                    active_slots: *active_slots,
                    power_state: *power_state,
                    ac_only: *ac_only || db_ac_only,
                    admin_state,
                    tailscale_addrs: tailscale_addrs.clone(),
                    disk_stats: disk_stats.clone(),
                    sandbox_kind: *sandbox_kind,
                    resources: resources.clone(),
                    version: version.trim().to_owned(),
                    running_turn_ids: Vec::new(),
                    pinned_chat_id: pinned_chat_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                })
            }
            _ => Err(NodeLeaseError::InvalidHello(
                "expected node_hello as first client frame".to_owned(),
            )),
        }
    }
}

/// Active turn orphaned by a node disconnect or missing from `running_turn_ids` on reconnect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrphanedNodeTurn {
    pub node_id: String,
    pub turn_id: String,
    pub run_id: String,
    pub chat_id: Option<String>,
    pub lease_id: String,
    /// Whether the node had accepted the lease (and so it was persisted on
    /// the turn row) before it was dropped.
    pub accepted: bool,
}

/// Handle returned to the WebSocket connection loop upon `register_node`.
pub struct NodeConnectionHandle {
    pub connection_id: u64,
    pub node_id: String,
    pub welcome: ServerFrame,
    pub rx: mpsc::Receiver<ServerFrame>,
    /// Leases the previous session of this node held that the node no longer
    /// reports: it is not running them.
    pub orphaned_turns: Vec<OrphanedNodeTurn>,
    /// Verified leases that could not be adopted (the turn is leased
    /// elsewhere meanwhile): the node must cancel them.
    pub rejected_leases: Vec<RunningLease>,
    /// Times in the last [`NODE_TAKEOVER_WINDOW`] that a session of this node
    /// took over from a live one, this one included (0 when it replaced
    /// none). A reconnect after a dropped link replaces a dead session now and
    /// then; several in a row mean two runners share the node's credential.
    pub recent_takeovers: usize,
}

/// How far back [`NodeConnectionHandle::recent_takeovers`] counts.
pub const NODE_TAKEOVER_WINDOW: Duration = Duration::from_secs(120);

/// Read-only snapshot of a connected compute node's live telemetry and lease state.
#[derive(Debug, Clone, PartialEq)]
pub struct ConnectedNodeSnapshot {
    pub node_id: String,
    pub workspace_id: Uuid,
    pub name: String,
    pub hostname: String,
    pub os: String,
    pub arch: String,
    pub backends: Vec<String>,
    pub capabilities: Vec<String>,
    pub slot_limit: u32,
    pub active_slots: u32,
    pub leased_turns: usize,
    pub power_state: NodePowerState,
    pub ac_only: bool,
    pub admin_state: NodeAdminState,
    pub tailscale_addrs: Vec<String>,
    pub disk_stats: NodeDiskStats,
    pub sandbox_kind: NodeSandboxKind,
    pub resources: NodeResourceStats,
    pub version: String,
    pub last_heartbeat_at: DateTime<Utc>,
    pub pinned_chat_id: Option<String>,
}

impl ConnectedNodeSnapshot {
    /// Effective active slot count combining reported `active_slots` and control-plane leased turns.
    #[must_use]
    pub fn effective_active_slots(&self) -> u32 {
        let leased = u32::try_from(self.leased_turns).unwrap_or(u32::MAX);
        self.active_slots.max(leased)
    }

    /// Whether this connected node can currently accept a newly scheduled turn for `backend`.
    #[must_use]
    pub fn can_accept_turn(&self, backend: &str, is_warm_continuation: bool) -> bool {
        let state_ok = if is_warm_continuation {
            self.admin_state.is_eligible_for_warm_turns()
        } else {
            self.admin_state.is_schedulable_for_new_runs()
        };
        if !state_ok {
            return false;
        }
        if self.ac_only && self.power_state == NodePowerState::Battery {
            return false;
        }
        if self.effective_active_slots() >= self.slot_limit {
            return false;
        }
        self.supports_backend(backend)
    }

    /// Reports whether `backend` is supported by this node's advertised `backends`
    /// or `capabilities` (an empty `backends` list accepts any harness).
    #[must_use]
    pub fn supports_backend(&self, backend: &str) -> bool {
        backends_support_harness(&self.backends, backend)
    }
}

/// Whether a node advertising `backends` may run the `backend` harness. Nodes
/// may advertise harness identifiers or isolation drivers (`microvm`, `bwrap`,
/// `fake`, `vz`, `docker`, `host`); a node listing only drivers (or nothing) is
/// harness-agnostic. The scheduler and the dispatcher both use this, so a
/// turn the scheduler places is never bounced for its harness.
#[must_use]
pub fn backends_support_harness(backends: &[String], backend: &str) -> bool {
    let target = normalize_backend_id(backend);
    if target.is_empty() || backends.is_empty() {
        return true;
    }
    let advertises_harnesses = backends
        .iter()
        .map(|b| normalize_backend_id(b))
        .any(|b| !b.is_empty() && !is_isolation_driver(&b));
    if !advertises_harnesses {
        return true;
    }
    backends.iter().any(|b| {
        let norm = normalize_backend_id(b);
        !norm.is_empty()
            && !is_isolation_driver(&norm)
            && (norm == target || target.starts_with(&format!("{norm}-")))
    })
}

/// Normalizes a runner backend identifier for matching (trimmed, lowercase, `_` → `-`).
#[must_use]
pub fn normalize_backend_id(raw: &str) -> String {
    raw.trim().to_ascii_lowercase().replace('_', "-")
}

/// Reports whether a normalized backend identifier is an isolation driver rather than a harness.
#[must_use]
pub fn is_isolation_driver(norm: &str) -> bool {
    matches!(
        norm,
        "microvm" | "bwrap" | "fake" | "vz" | "docker" | "host-sandbox-mac" | "host"
    )
}

/// Telemetry supplied on [`ClientFrame::Heartbeat`].
#[derive(Debug, Clone)]
pub struct NodeHeartbeatInput {
    pub node_id: String,
    pub active_slots: u32,
    pub slot_limit: u32,
    pub power_state: NodePowerState,
    pub ac_only: bool,
    pub disk_stats: NodeDiskStats,
    pub resources: NodeResourceStats,
    pub running_turn_ids: Vec<String>,
    pub tailscale_addrs: Vec<String>,
    pub capabilities: Vec<String>,
}

/// Outcome returned when a node rejects an assigned turn lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedNodeTurn {
    pub node_id: String,
    pub turn_id: String,
    pub run_id: String,
    pub chat_id: Option<String>,
    pub lease_id: String,
    pub reason: String,
    pub retryable: bool,
}

/// Checkpoint update reported by a compute node via [`ClientFrame::TurnCheckpoint`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeTurnCheckpoint {
    pub node_id: String,
    pub turn_id: String,
    pub run_id: String,
    pub lease_id: String,
    pub checkpoint_branch: Option<String>,
    pub commit_sha: Option<String>,
    pub error: Option<String>,
}

/// Input payload from [`ClientFrame::TurnComplete`].
#[derive(Debug, Clone, PartialEq)]
pub struct CompleteNodeTurnInput {
    pub node_id: String,
    pub turn_id: String,
    pub run_id: String,
    pub lease_id: String,
    pub session_id: Option<String>,
    pub exit_code: Option<i32>,
    pub usage: RunnerTurnUsage,
    pub final_text: String,
    pub checkpoint_branch: Option<String>,
    pub error: Option<String>,
}

/// Settled turn outcome returned by [`NodeLeaseCoordinator::handle_turn_complete`].
#[derive(Debug, Clone, PartialEq)]
pub struct CompletedNodeTurn {
    pub node_id: String,
    pub workspace_id: Uuid,
    pub turn_id: String,
    pub run_id: String,
    pub chat_id: Option<String>,
    pub lease_id: String,
    pub session_id: Option<String>,
    pub exit_code: Option<i32>,
    pub usage: RunnerTurnUsage,
    pub final_text: String,
    pub checkpoint_branch: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug)]
struct ConnectedNodeEntry {
    connection_id: u64,
    node_id: String,
    workspace_id: Uuid,
    name: String,
    hostname: String,
    os: String,
    arch: String,
    backends: Vec<String>,
    capabilities: Vec<String>,
    slot_limit: u32,
    active_slots: u32,
    power_state: NodePowerState,
    ac_only: bool,
    /// When set via `PATCH /api/v1/runner-nodes/{id}`, overrides node-reported `ac_only`.
    policy_ac_only: Option<bool>,
    admin_state: NodeAdminState,
    tailscale_addrs: Vec<String>,
    disk_stats: NodeDiskStats,
    sandbox_kind: NodeSandboxKind,
    resources: NodeResourceStats,
    version: String,
    last_heartbeat_at: DateTime<Utc>,
    pinned_chat_id: Option<String>,
    tx: mpsc::Sender<ServerFrame>,
    leased_turns: HashSet<String>,
}

impl ConnectedNodeEntry {
    fn snapshot(&self) -> ConnectedNodeSnapshot {
        ConnectedNodeSnapshot {
            node_id: self.node_id.clone(),
            workspace_id: self.workspace_id,
            name: self.name.clone(),
            hostname: self.hostname.clone(),
            os: self.os.clone(),
            arch: self.arch.clone(),
            backends: self.backends.clone(),
            capabilities: self.capabilities.clone(),
            slot_limit: self.slot_limit,
            active_slots: self.active_slots,
            leased_turns: self.leased_turns.len(),
            power_state: self.power_state,
            ac_only: self.policy_ac_only.unwrap_or(self.ac_only),
            admin_state: self.admin_state,
            tailscale_addrs: self.tailscale_addrs.clone(),
            disk_stats: self.disk_stats.clone(),
            sandbox_kind: self.sandbox_kind,
            resources: self.resources.clone(),
            version: self.version.clone(),
            last_heartbeat_at: self.last_heartbeat_at,
            pinned_chat_id: self.pinned_chat_id.clone(),
        }
    }
}

#[derive(Debug, Clone)]
struct ActiveTurnLease {
    turn_id: String,
    run_id: String,
    chat_id: Option<String>,
    workspace_id: Uuid,
    node_id: String,
    lease_id: String,
    accepted: bool,
    /// Set while a `TurnComplete` is being persisted, so a resent completion
    /// is not settled twice.
    settling: bool,
    last_acked_batch_seq: u64,
    lease_ttl_secs: u64,
    /// When the lease was assigned; an unaccepted lease expires
    /// `lease_ttl_secs` later.
    assigned_at: Instant,
    /// Lower-case SHA-256 digests the holding node may read from the runner
    /// blob API while this lease lives: the spec's attachment digests plus
    /// whatever the node uploaded while holding the lease.
    blob_shas: HashSet<String>,
    /// Text has streamed since the last tool call, so the next one closes it
    /// with a `chat.delta` reset (see [`publish_turn_event_items`]).
    text_open: bool,
    /// Only the current redacted segment. None after overflow or when adopting
    /// a lease mid-stream (the initial text could be missing).
    preview_text: Option<String>,
    /// How long the control plane took from claiming the turn to sending it
    /// here, for the turn's timing (see [`NodeLeaseCoordinator::record_dispatch_ms`]).
    dispatch_ms: Option<i64>,
}

/// Records a session of `node_id` registering (`replaced_live`: over a live
/// one) and returns its takeovers within [`NODE_TAKEOVER_WINDOW`]: 0 when it
/// replaced none. Drops the expired ones, and the node's history once empty.
fn record_takeover(
    takeovers: &mut HashMap<String, VecDeque<Instant>>,
    node_id: &str,
    replaced_live: bool,
) -> usize {
    let now = Instant::now();
    let history = takeovers.entry(node_id.to_owned()).or_default();
    while history
        .front()
        .is_some_and(|t| now.duration_since(*t) > NODE_TAKEOVER_WINDOW)
    {
        history.pop_front();
    }
    let count = if replaced_live {
        history.push_back(now);
        history.len()
    } else {
        0
    };
    if history.is_empty() {
        takeovers.remove(node_id);
    }
    count
}

/// Lower-cases and trims a hex digest; `None` unless it is 64 hex characters.
fn normalize_blob_sha(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| trimmed.to_ascii_lowercase())
}

#[derive(Debug, Default)]
struct State {
    preparations: Option<mpsc::Sender<(Uuid, Uuid)>>,
    nodes: HashMap<String, ConnectedNodeEntry>,
    /// When each node's sessions took over from a live one, within
    /// [`NODE_TAKEOVER_WINDOW`] (see [`NodeConnectionHandle::recent_takeovers`]).
    takeovers: HashMap<String, VecDeque<Instant>>,
    /// Active turn leases keyed by `turn_id`.
    leases: HashMap<String, ActiveTurnLease>,
    /// In-flight sidecar tool classification RPCs keyed by `request_id`.
    pending_classifications: HashMap<String, (String, oneshot::Sender<ClassifyToolResult>)>,
}

/// Thread-safe Plane 1 coordinator for connected Plane 2 compute runner nodes.
#[derive(Debug, Clone)]
pub struct NodeLeaseCoordinator {
    state: Arc<Mutex<State>>,
    next_conn_id: Arc<AtomicU64>,
    heartbeat_interval: Duration,
    lease_ttl: Duration,
}

impl Default for NodeLeaseCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

impl NodeLeaseCoordinator {
    #[must_use]
    pub fn new() -> Self {
        Self::with_timings(
            Duration::from_secs(DEFAULT_NODE_HEARTBEAT_INTERVAL_SECS),
            Duration::from_secs(DEFAULT_NODE_LEASE_TTL_SECS),
        )
    }

    #[must_use]
    pub fn with_timings(heartbeat_interval: Duration, lease_ttl: Duration) -> Self {
        Self {
            state: Arc::new(Mutex::new(State::default())),
            next_conn_id: Arc::new(AtomicU64::new(1)),
            heartbeat_interval,
            lease_ttl,
        }
    }

    #[must_use]
    pub fn listen_for_preparations(&self) -> mpsc::Receiver<(Uuid, Uuid)> {
        let (tx, rx) = mpsc::channel(16);
        self.lock().preparations = Some(tx);
        rx
    }

    pub fn can_prepare_chat(&self, workspace: Uuid) -> bool {
        let enabled = self.lock().preparations.is_some();
        enabled
            && self.connected_nodes(workspace).iter().any(|n| {
                n.pinned_chat_id.is_none()
                    && n.can_accept_turn("", false)
                    && n.effective_active_slots() == 0
                    && n.capabilities
                        .iter()
                        .any(|s| s == vesper_node_proto::NODE_FEATURE_PREPARE_CHAT)
            })
    }

    pub fn prepare_chat(&self, workspace: Uuid, chat: Uuid) {
        if let Some(tx) = &self.lock().preparations {
            let _ = tx.try_send((workspace, chat));
        }
    }

    #[must_use]
    pub fn heartbeat_interval_secs(&self) -> u64 {
        self.heartbeat_interval.as_secs().max(1)
    }

    #[must_use]
    pub fn lease_ttl_secs(&self) -> u64 {
        self.lease_ttl.as_secs().max(1)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        match self.state.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Registers (or reconnects) a compute node on `NodeHello` with no
    /// re-adopted leases. See [`Self::register_node_with_leases`].
    pub fn register_node(
        &self,
        reg: NodeRegistration,
    ) -> Result<NodeConnectionHandle, NodeLeaseError> {
        self.register_node_with_leases(reg, &[], Vec::new())
    }

    /// Registers (or reconnects) a compute node on `NodeHello`, returning the
    /// `ServerFrame::Welcome` frame and outbound receiver.
    ///
    /// A previous live session's leases stay with the node only when it
    /// reports them (same turn and lease id) in `reported`; the rest are
    /// returned as orphaned. `adopt` are leases the caller verified against
    /// the database ([`AdoptableLease`]); they are re-created with their
    /// original lease id unless the turn is leased elsewhere meanwhile, in
    /// which case they come back in `rejected_leases`. Node-reported turn ids
    /// alone never create a lease.
    pub fn register_node_with_leases(
        &self,
        reg: NodeRegistration,
        reported: &[RunningLease],
        adopt: Vec<AdoptableLease>,
    ) -> Result<NodeConnectionHandle, NodeLeaseError> {
        let node_id = reg.node_id.trim().to_owned();
        if node_id.is_empty() {
            return Err(NodeLeaseError::InvalidHello(
                "node_id must not be empty".to_owned(),
            ));
        }

        let now = Utc::now();
        let connection_id = self.next_conn_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel(SERVER_CHANNEL_CAPACITY);
        let reported_set: HashSet<(&str, &str)> = reported
            .iter()
            .map(|l| (l.turn_id.as_str(), l.lease_id.as_str()))
            .collect();

        let mut orphaned_turns = Vec::new();
        let mut kept_turns = HashSet::new();
        let mut rejected_leases = Vec::new();
        let recent_takeovers;

        {
            let mut guard = self.lock();
            let replaced_live = guard.nodes.contains_key(&node_id);
            recent_takeovers = record_takeover(&mut guard.takeovers, &node_id, replaced_live);
            if let Some(old_entry) = guard.nodes.remove(&node_id) {
                fail_pending_classifications_for_node(
                    &mut guard.pending_classifications,
                    &node_id,
                    "runner node reconnected",
                );
                for old_turn_id in old_entry.leased_turns {
                    let still_held = guard.leases.get(&old_turn_id).is_some_and(|l| {
                        reported_set.contains(&(l.turn_id.as_str(), l.lease_id.as_str()))
                    });
                    if still_held {
                        kept_turns.insert(old_turn_id);
                    } else if let Some(removed_lease) = guard.leases.remove(&old_turn_id) {
                        orphaned_turns.push(orphan_of(&node_id, removed_lease));
                    }
                }
            }

            for lease in adopt {
                match insert_adopted_lease(
                    &mut guard.leases,
                    &node_id,
                    lease,
                    self.lease_ttl_secs(),
                ) {
                    Ok(turn_id) => {
                        kept_turns.insert(turn_id);
                    }
                    Err(rejected) => rejected_leases.push(rejected),
                }
            }

            guard.nodes.insert(
                node_id.clone(),
                ConnectedNodeEntry {
                    connection_id,
                    node_id: node_id.clone(),
                    workspace_id: reg.workspace_id,
                    name: reg.name,
                    hostname: reg.hostname,
                    os: reg.os,
                    arch: reg.arch,
                    backends: reg.backends,
                    capabilities: reg.capabilities,
                    slot_limit: reg.slot_limit,
                    active_slots: reg.active_slots,
                    power_state: reg.power_state,
                    ac_only: reg.ac_only,
                    policy_ac_only: None,
                    admin_state: reg.admin_state,
                    tailscale_addrs: reg.tailscale_addrs,
                    disk_stats: reg.disk_stats,
                    sandbox_kind: reg.sandbox_kind,
                    resources: reg.resources,
                    version: reg.version,
                    last_heartbeat_at: now,
                    pinned_chat_id: reg.pinned_chat_id,
                    tx,
                    leased_turns: kept_turns,
                },
            );
        }

        let welcome = ServerFrame::Welcome {
            protocol_version: RUNNER_NODE_PROTOCOL_VERSION,
            node_id: node_id.clone(),
            workspace_id: reg.workspace_id.to_string(),
            admin_state: reg.admin_state,
            heartbeat_interval_secs: self.heartbeat_interval_secs(),
            lease_ttl_secs: self.lease_ttl_secs(),
            server_time: format_rfc3339(now),
            features: vec![
                NODE_FEATURE_TURN_COMPLETE_ACK.to_owned(),
                NODE_FEATURE_REFRESHED_LOGINS.to_owned(),
                NODE_FEATURE_REFRESHED_LOGINS_ACK.to_owned(),
                NODE_FEATURE_TOOL_CLASSIFIER.to_owned(),
            ],
        };

        orphaned_turns.sort_by(|a, b| a.turn_id.cmp(&b.turn_id));
        Ok(NodeConnectionHandle {
            connection_id,
            node_id,
            welcome,
            rx,
            orphaned_turns,
            rejected_leases,
            recent_takeovers,
        })
    }

    /// Splits the leases `node_id` reports into ones unknown in memory (to
    /// verify against the database before [`Self::adopt_leases`]) and ones that
    /// conflict with an in-memory lease (the node must cancel them). Leases
    /// this node already holds under the same id are neither.
    #[must_use]
    pub fn triage_reported_leases(
        &self,
        node_id: &str,
        reported: &[RunningLease],
    ) -> ReportedLeaseTriage {
        let guard = self.lock();
        let mut triage = ReportedLeaseTriage::default();
        for lease in reported {
            match guard.leases.get(&lease.turn_id) {
                None => triage.unknown.push(lease.clone()),
                Some(held) if held.node_id == node_id && held.lease_id == lease.lease_id => {}
                Some(_) => triage.conflicting.push(lease.clone()),
            }
        }
        triage
    }

    /// Re-creates DB-verified leases for a connected `node_id` with their
    /// original lease ids, returning those that could not be adopted (node not
    /// connected, or the turn is leased elsewhere meanwhile).
    pub fn adopt_leases(&self, node_id: &str, adopt: Vec<AdoptableLease>) -> Vec<RunningLease> {
        let ttl = self.lease_ttl_secs();
        let mut guard = self.lock();
        if !guard.nodes.contains_key(node_id) {
            return adopt
                .into_iter()
                .map(|l| RunningLease {
                    turn_id: l.turn_id,
                    lease_id: l.lease_id,
                })
                .collect();
        }
        let mut rejected = Vec::new();
        let mut adopted = Vec::new();
        for lease in adopt {
            match insert_adopted_lease(&mut guard.leases, node_id, lease, ttl) {
                Ok(turn_id) => adopted.push(turn_id),
                Err(r) => rejected.push(r),
            }
        }
        if let Some(entry) = guard.nodes.get_mut(node_id) {
            entry.leased_turns.extend(adopted);
        }
        rejected
    }

    /// Drops leases that were assigned but never accepted within their TTL
    /// (only `node_id`'s when given), freeing their slots. The caller requeues
    /// the returned turns and tells the node to cancel them.
    pub fn expire_unaccepted_leases(&self, node_id: Option<&str>) -> Vec<OrphanedNodeTurn> {
        let now = Instant::now();
        let mut guard = self.lock();
        let expired: Vec<String> = guard
            .leases
            .values()
            .filter(|l| {
                !l.accepted
                    && node_id.is_none_or(|n| n == l.node_id)
                    && now.duration_since(l.assigned_at) >= Duration::from_secs(l.lease_ttl_secs)
            })
            .map(|l| l.turn_id.clone())
            .collect();
        let mut out = Vec::with_capacity(expired.len());
        for turn_id in expired {
            if let Some(lease) = guard.leases.remove(&turn_id) {
                if let Some(entry) = guard.nodes.get_mut(&lease.node_id) {
                    entry.leased_turns.remove(&turn_id);
                }
                out.push(orphan_of(&lease.node_id.clone(), lease));
            }
        }
        out.sort_by(|a, b| a.turn_id.cmp(&b.turn_id));
        out
    }

    /// Drops one lease (e.g. after the database refused to record its
    /// acceptance because the turn is no longer running), freeing its slot.
    /// Returns whether a matching lease was removed.
    pub fn drop_lease(&self, node_id: &str, turn_id: &str, lease_id: &str) -> bool {
        let mut guard = self.lock();
        let matches = guard
            .leases
            .get(turn_id)
            .is_some_and(|l| l.node_id == node_id && l.lease_id == lease_id);
        if !matches {
            return false;
        }
        guard.leases.remove(turn_id);
        if let Some(entry) = guard.nodes.get_mut(node_id) {
            entry.leased_turns.remove(turn_id);
        }
        true
    }

    /// Sends a frame to a connected node without waiting: a full channel is
    /// reported as [`NodeLeaseError::NoCapacity`].
    pub fn try_send_frame(&self, node_id: &str, frame: ServerFrame) -> Result<(), NodeLeaseError> {
        let tx = self.node_sender(node_id)?;
        try_send_on(&tx, node_id, frame)
    }

    fn node_sender(&self, node_id: &str) -> Result<mpsc::Sender<ServerFrame>, NodeLeaseError> {
        let guard = self.lock();
        guard
            .nodes
            .get(node_id)
            .map(|e| e.tx.clone())
            .ok_or_else(|| NodeLeaseError::NodeNotConnected(node_id.to_owned()))
    }

    /// Returns the connected node currently holding an active turn lease for `run_id`.
    #[must_use]
    pub fn active_turn_node_id(&self, run_id: &str) -> Option<String> {
        let guard = self.lock();
        guard
            .leases
            .values()
            .find(|l| l.run_id == run_id && guard.nodes.contains_key(&l.node_id))
            .map(|l| l.node_id.clone())
    }

    /// Selects the best connected node in `workspace_id` supporting
    /// [`NODE_FEATURE_TOOL_CLASSIFIER`] for `harness`, preferring the node
    /// currently executing `preferred_run_id`.
    #[must_use]
    pub fn pick_tool_classifier_node(
        &self,
        workspace_id: Uuid,
        preferred_run_id: &str,
        harness: &str,
    ) -> Option<String> {
        let guard = self.lock();
        let eligible = |entry: &ConnectedNodeEntry| {
            entry.workspace_id == workspace_id
                && entry.admin_state == NodeAdminState::Active
                && entry
                    .capabilities
                    .iter()
                    .any(|c| c == NODE_FEATURE_TOOL_CLASSIFIER)
                && harness_compatible(&entry.capabilities, harness)
        };
        if let Some(lease) = guard.leases.values().find(|l| l.run_id == preferred_run_id)
            && let Some(entry) = guard.nodes.get(&lease.node_id)
            && eligible(entry)
        {
            return Some(entry.node_id.clone());
        }
        let mut candidates: Vec<&ConnectedNodeEntry> = guard
            .nodes
            .values()
            .filter(|e| e.pinned_chat_id.is_none() && eligible(e))
            .collect();
        candidates.sort_by(|a, b| a.node_id.cmp(&b.node_id));
        candidates.first().map(|e| e.node_id.clone())
    }

    /// Sends [`ServerFrame::ClassifyTool`] to `node_id` and awaits the matching
    /// [`ClientFrame::ClassifyToolResult`] up to `timeout`. Cleans up on drop,
    /// timeout, or node disconnect.
    pub async fn classify_tool(
        &self,
        node_id: &str,
        req: ClassifyToolRequest,
        timeout: Duration,
    ) -> Result<ClassifyToolResult, NodeLeaseError> {
        let request_id = req.request_id.clone();
        let (tx, rx) = oneshot::channel();
        {
            let mut guard = self.lock();
            if !guard.nodes.contains_key(node_id) {
                return Err(NodeLeaseError::NodeNotConnected(node_id.to_owned()));
            }
            guard
                .pending_classifications
                .insert(request_id.clone(), (node_id.to_owned(), tx));
        }

        struct PendingClassifyGuard<'a> {
            coord: &'a NodeLeaseCoordinator,
            request_id: String,
        }
        impl Drop for PendingClassifyGuard<'_> {
            fn drop(&mut self) {
                self.coord
                    .lock()
                    .pending_classifications
                    .remove(&self.request_id);
            }
        }
        let _guard = PendingClassifyGuard {
            coord: self,
            request_id: request_id.clone(),
        };

        self.send_server_frame(node_id, ServerFrame::ClassifyTool(req))
            .await?;

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => Ok(res),
            Ok(Err(_)) => Err(NodeLeaseError::ChannelClosed(node_id.to_owned())),
            Err(_) => Ok(ClassifyToolResult {
                request_id,
                ok: false,
                response_text: String::new(),
                model_used: String::new(),
                error: Some("tool classifier timed out".to_owned()),
            }),
        }
    }

    /// Completes an in-flight tool classification request from `node_id`.
    /// Ignores unknown or cross-node spoofed request ids.
    pub fn complete_classify_tool(&self, node_id: &str, result: ClassifyToolResult) -> bool {
        let tx = {
            let mut guard = self.lock();
            let owned = guard
                .pending_classifications
                .get(&result.request_id)
                .is_some_and(|(owner, _)| owner == node_id);
            if !owned {
                return false;
            }
            guard
                .pending_classifications
                .remove(&result.request_id)
                .map(|(_, tx)| tx)
        };
        tx.is_some_and(|tx| tx.send(result).is_ok())
    }

    /// Unregisters a connected node unconditionally, releasing and returning all
    /// in-flight turns bound to it.
    pub fn unregister_node(&self, node_id: &str) -> Vec<OrphanedNodeTurn> {
        let mut guard = self.lock();
        let Some(entry) = guard.nodes.remove(node_id) else {
            return Vec::new();
        };
        release_entry_turns(&mut guard, entry)
    }

    /// Unregisters a specific WebSocket connection generation (`connection_id`),
    /// leaving a newer replacement session intact if the node already reconnected.
    pub fn unregister_connection(
        &self,
        node_id: &str,
        connection_id: u64,
    ) -> Vec<OrphanedNodeTurn> {
        let mut guard = self.lock();
        let matches_gen = guard
            .nodes
            .get(node_id)
            .is_some_and(|e| e.connection_id == connection_id);
        if !matches_gen {
            return Vec::new();
        }
        let Some(entry) = guard.nodes.remove(node_id) else {
            return Vec::new();
        };
        release_entry_turns(&mut guard, entry)
    }

    /// Processes a [`ClientFrame::Heartbeat`] and returns [`ServerFrame::HeartbeatAck`].
    pub fn handle_heartbeat(&self, hb: NodeHeartbeatInput) -> Result<ServerFrame, NodeLeaseError> {
        let now = Utc::now();
        let ttl = self.lease_ttl_secs();
        let mut guard = self.lock();
        let Some(entry) = guard.nodes.get_mut(&hb.node_id) else {
            return Err(NodeLeaseError::NodeNotConnected(hb.node_id));
        };
        entry.active_slots = hb.active_slots;
        entry.slot_limit = hb.slot_limit;
        entry.power_state = hb.power_state;
        entry.ac_only = hb.ac_only;
        entry.disk_stats = hb.disk_stats;
        if !hb.resources.is_empty() {
            entry.resources = hb.resources;
        }
        if !hb.tailscale_addrs.is_empty() {
            entry.tailscale_addrs = hb.tailscale_addrs;
        }
        if !hb.capabilities.is_empty() {
            entry.capabilities = hb.capabilities;
        }
        entry.last_heartbeat_at = now;
        let effective_ac_only = entry.policy_ac_only.unwrap_or(entry.ac_only);
        let admin_state = entry.admin_state;
        // `hb.running_turn_ids` is the node's claim and never creates a lease:
        // reported leases are re-adopted only through `adopt_leases` after the
        // caller verified them against the database.

        Ok(ServerFrame::HeartbeatAck {
            admin_state,
            ac_only: effective_ac_only,
            lease_ttl_secs: ttl,
            server_time: format_rfc3339(now),
        })
    }

    /// Updates cached admin state / power policy on a connected node in memory.
    pub fn update_node_policy(
        &self,
        node_id: &str,
        admin_state: Option<NodeAdminState>,
        ac_only: Option<bool>,
    ) {
        let mut guard = self.lock();
        if let Some(entry) = guard.nodes.get_mut(node_id) {
            if let Some(st) = admin_state {
                entry.admin_state = st;
            }
            if let Some(ac) = ac_only {
                entry.policy_ac_only = Some(ac);
                entry.ac_only = ac;
            }
        }
    }

    /// Lists live connected nodes in `workspace_id`, ordered by `node_id`.
    #[must_use]
    pub fn connected_nodes(&self, workspace_id: Uuid) -> Vec<ConnectedNodeSnapshot> {
        let mut out: Vec<ConnectedNodeSnapshot> = {
            let guard = self.lock();
            guard
                .nodes
                .values()
                .filter(|e| e.workspace_id == workspace_id)
                .map(ConnectedNodeEntry::snapshot)
                .collect()
        };
        out.sort_by(|a, b| a.node_id.cmp(&b.node_id));
        out
    }

    /// Lists all live connected nodes across all workspaces, ordered by `node_id`.
    #[must_use]
    pub fn all_connected_nodes(&self) -> Vec<ConnectedNodeSnapshot> {
        let mut out: Vec<ConnectedNodeSnapshot> = {
            let guard = self.lock();
            guard
                .nodes
                .values()
                .map(ConnectedNodeEntry::snapshot)
                .collect()
        };
        out.sort_by(|a, b| a.node_id.cmp(&b.node_id));
        out
    }

    /// Returns a live snapshot of `node_id` if currently connected.
    #[must_use]
    pub fn connected_node(&self, node_id: &str) -> Option<ConnectedNodeSnapshot> {
        let guard = self.lock();
        guard.nodes.get(node_id).map(ConnectedNodeEntry::snapshot)
    }

    /// Takeovers of `node_id`'s live session within [`NODE_TAKEOVER_WINDOW`].
    #[must_use]
    pub fn recent_takeovers(&self, node_id: &str) -> usize {
        let guard = self.lock();
        let now = Instant::now();
        guard.takeovers.get(node_id).map_or(0, |history| {
            history
                .iter()
                .filter(|t| now.duration_since(**t) <= NODE_TAKEOVER_WINDOW)
                .count()
        })
    }

    /// The connection generation holding `node_id`'s session, if any.
    #[must_use]
    pub fn connection_id(&self, node_id: &str) -> Option<u64> {
        let guard = self.lock();
        guard.nodes.get(node_id).map(|e| e.connection_id)
    }

    /// Reports whether `node_id` currently has an active WebSocket session.
    #[must_use]
    pub fn is_node_connected(&self, node_id: &str) -> bool {
        let guard = self.lock();
        guard.nodes.contains_key(node_id)
    }

    /// Reports whether `turn_id` is currently leased to a connected node.
    #[must_use]
    pub fn is_turn_assigned(&self, turn_id: &str) -> bool {
        let guard = self.lock();
        guard.leases.contains_key(turn_id)
    }

    /// Returns the ids of every turn currently leased to a connected node.
    #[must_use]
    pub fn leased_turn_ids(&self) -> Vec<String> {
        let guard = self.lock();
        guard.leases.keys().cloned().collect()
    }

    /// Returns the run ids of every turn currently leased to a connected node.
    #[must_use]
    pub fn leased_run_ids(&self) -> Vec<String> {
        let guard = self.lock();
        guard.leases.values().map(|l| l.run_id.clone()).collect()
    }

    /// Records how long the control plane took from claiming `turn_id` to
    /// sending it to its node (compiling the turn, then the send). The node
    /// can't measure this, so the turn's timing gains it when stored.
    pub fn record_dispatch_ms(&self, turn_id: &str, dispatch_ms: i64) {
        if let Some(lease) = self.lock().leases.get_mut(turn_id) {
            lease.dispatch_ms = Some(dispatch_ms.max(0));
        }
    }

    /// What [`Self::record_dispatch_ms`] recorded for a turn still leased.
    #[must_use]
    pub fn dispatch_ms(&self, turn_id: &str) -> Option<i64> {
        self.lock()
            .leases
            .get(turn_id)
            .and_then(|lease| lease.dispatch_ms)
    }

    /// Returns the ids of the turns currently leased to `node_id`.
    #[must_use]
    pub fn node_leased_turn_ids(&self, node_id: &str) -> Vec<String> {
        let guard = self.lock();
        guard
            .leases
            .values()
            .filter(|l| l.node_id == node_id)
            .map(|l| l.turn_id.clone())
            .collect()
    }

    /// Returns `(turn_id, run_id)` of the leases `node_id` holds and has
    /// accepted (the ones whose claims its heartbeats may renew).
    #[must_use]
    pub fn node_accepted_leases(&self, node_id: &str) -> Vec<(String, String)> {
        let guard = self.lock();
        guard
            .leases
            .values()
            .filter(|l| l.node_id == node_id && l.accepted)
            .map(|l| (l.turn_id.clone(), l.run_id.clone()))
            .collect()
    }

    /// Reports whether `sha256` is in the blob read scope of a turn currently
    /// leased to `node_id` (an attachment digest of its spec, or a blob the
    /// node uploaded while holding the lease).
    #[must_use]
    pub fn node_lease_grants_blob(&self, node_id: &str, sha256: &str) -> bool {
        let Some(sha) = normalize_blob_sha(sha256) else {
            return false;
        };
        let guard = self.lock();
        guard
            .leases
            .values()
            .any(|l| l.node_id == node_id && l.blob_shas.contains(&sha))
    }

    /// Whether `node_id` currently holds a lease on a turn of `run_id`.
    #[must_use]
    pub fn node_holds_run(&self, node_id: &str, run_id: &str) -> bool {
        let run_id = run_id.trim();
        !run_id.is_empty()
            && self
                .lock()
                .leases
                .values()
                .any(|l| l.node_id == node_id && l.run_id == run_id)
    }

    /// Returns the `node_id` currently holding an active turn lease for
    /// `run_id`, if any.
    #[must_use]
    pub fn node_for_run(&self, run_id: &str) -> Option<String> {
        let run_id = run_id.trim();
        if run_id.is_empty() {
            return None;
        }
        self.lock()
            .leases
            .values()
            .find(|l| l.run_id == run_id)
            .map(|l| l.node_id.clone())
    }

    /// Adds an uploaded `sha256` to the blob read scope of the turns `node_id`
    /// holds, so the node can read back what it wrote for them. When
    /// `run_hint` names the run of one or more held leases only those are
    /// granted; otherwise every lease the node holds is. Returns the number of
    /// leases granted (0 when the node holds none, or the digest is invalid).
    pub fn grant_node_blob(&self, node_id: &str, sha256: &str, run_hint: Option<&str>) -> usize {
        let Some(sha) = normalize_blob_sha(sha256) else {
            return 0;
        };
        let mut guard = self.lock();
        let hinted = run_hint.map(str::trim).filter(|r| !r.is_empty());
        let hint_matches = hinted.is_some_and(|run| {
            guard
                .leases
                .values()
                .any(|l| l.node_id == node_id && l.run_id == run)
        });
        let mut granted = 0;
        for lease in guard.leases.values_mut() {
            if lease.node_id != node_id {
                continue;
            }
            if hint_matches && hinted != Some(lease.run_id.as_str()) {
                continue;
            }
            lease.blob_shas.insert(sha.clone());
            granted += 1;
        }
        granted
    }

    /// Assigns a compiled [`PreparedTurnSpec`] to `node_id`, recording the lease
    /// and pushing [`ServerFrame::AssignTurn`] without holding any lock across `.await`.
    pub async fn assign_turn(
        &self,
        node_id: &str,
        spec: PreparedTurnSpec,
        lease_ttl_secs: u64,
    ) -> Result<String, NodeLeaseError> {
        let ttl = if lease_ttl_secs == 0 {
            self.lease_ttl_secs()
        } else {
            lease_ttl_secs
        };
        let turn_id = spec.turn_id.trim().to_owned();
        if turn_id.is_empty() {
            return Err(NodeLeaseError::UnknownTurn(String::new()));
        }
        let lease_id = format!("nlease_{}", Uuid::now_v7());

        let tx = {
            let mut guard = self.lock();
            if guard.leases.contains_key(&turn_id) {
                return Err(NodeLeaseError::TurnAlreadyAssigned(turn_id));
            }
            let Some(entry) = guard.nodes.get_mut(node_id) else {
                return Err(NodeLeaseError::NodeNotConnected(node_id.to_owned()));
            };
            if matches!(entry.admin_state, NodeAdminState::Draining) {
                return Err(NodeLeaseError::NodeDraining(node_id.to_owned()));
            }
            let effective_ac_only = entry.policy_ac_only.unwrap_or(entry.ac_only);
            if effective_ac_only && entry.power_state == NodePowerState::Battery {
                return Err(NodeLeaseError::NodeOnBattery(node_id.to_owned()));
            }
            let current_leased = u32::try_from(entry.leased_turns.len()).unwrap_or(u32::MAX);
            if entry.active_slots.max(current_leased) >= entry.slot_limit {
                return Err(NodeLeaseError::NoCapacity(node_id.to_owned()));
            }

            let ws_id = Uuid::parse_str(&spec.workspace_id).unwrap_or(entry.workspace_id);
            let blob_shas: HashSet<String> = spec
                .attachment_digests
                .iter()
                .filter_map(|att| normalize_blob_sha(&att.sha256))
                .collect();
            entry.leased_turns.insert(turn_id.clone());
            let tx = entry.tx.clone();
            guard.leases.insert(
                turn_id.clone(),
                ActiveTurnLease {
                    turn_id: turn_id.clone(),
                    run_id: spec.run_id.clone(),
                    chat_id: spec.chat_id.clone(),
                    workspace_id: ws_id,
                    node_id: node_id.to_owned(),
                    lease_id: lease_id.clone(),
                    accepted: false,
                    settling: false,
                    last_acked_batch_seq: 0,
                    lease_ttl_secs: ttl,
                    assigned_at: Instant::now(),
                    blob_shas,
                    text_open: false,
                    preview_text: Some(String::new()),
                    dispatch_ms: None,
                },
            );
            tx
        };

        let frame = ServerFrame::AssignTurn {
            lease_id: lease_id.clone(),
            lease_ttl_secs: ttl,
            spec: Box::new(spec),
        };
        // Never wait on a node's channel: one stalled node must not freeze the
        // dispatcher. A full channel reads as "no capacity" for that node.
        if let Err(err) = try_send_on(&tx, node_id, frame) {
            let mut guard = self.lock();
            if guard
                .leases
                .get(&turn_id)
                .is_some_and(|l| l.lease_id == lease_id)
            {
                guard.leases.remove(&turn_id);
            }
            if let Some(entry) = guard.nodes.get_mut(node_id) {
                entry.leased_turns.remove(&turn_id);
            }
            return Err(err);
        }

        Ok(lease_id)
    }

    /// Marks an assigned turn lease accepted by `node_id`, returning the
    /// lease's server-side facts for persisting it. The frame's `run_id` must
    /// match the lease's (or be empty); it is never adopted.
    pub fn handle_lease_accept(
        &self,
        node_id: &str,
        turn_id: &str,
        run_id: &str,
        lease_id: &str,
    ) -> Result<AcceptedNodeLease, NodeLeaseError> {
        let mut guard = self.lock();
        let Some(lease) = guard.leases.get_mut(turn_id) else {
            return Err(NodeLeaseError::UnknownTurn(turn_id.to_owned()));
        };
        check_lease(lease, node_id, turn_id, lease_id, run_id)?;
        lease.accepted = true;
        let accepted = AcceptedNodeLease {
            node_id: node_id.to_owned(),
            turn_id: lease.turn_id.clone(),
            run_id: lease.run_id.clone(),
            lease_id: lease.lease_id.clone(),
            workspace_id: lease.workspace_id,
            lease_ttl_secs: lease.lease_ttl_secs,
        };
        if let Some(node) = guard.nodes.get_mut(node_id) {
            node.last_heartbeat_at = Utc::now();
        }
        Ok(accepted)
    }

    /// Releases an assigned turn lease rejected by `node_id` and returns [`RejectedNodeTurn`]
    /// so the control plane can requeue or fail the turn.
    pub fn handle_lease_reject(
        &self,
        node_id: &str,
        turn_id: &str,
        run_id: &str,
        lease_id: &str,
        reason: String,
        retryable: bool,
    ) -> Result<RejectedNodeTurn, NodeLeaseError> {
        let mut guard = self.lock();
        match guard.leases.get(turn_id) {
            Some(l) => check_lease(l, node_id, turn_id, lease_id, run_id)?,
            None => return Err(NodeLeaseError::UnknownTurn(turn_id.to_owned())),
        }
        let Some(removed) = guard.leases.remove(turn_id) else {
            return Err(NodeLeaseError::UnknownTurn(turn_id.to_owned()));
        };
        if let Some(node) = guard.nodes.get_mut(node_id) {
            node.leased_turns.remove(turn_id);
        }
        Ok(RejectedNodeTurn {
            node_id: node_id.to_owned(),
            turn_id: turn_id.to_owned(),
            run_id: removed.run_id,
            chat_id: removed.chat_id,
            lease_id: removed.lease_id,
            reason,
            retryable,
        })
    }

    /// Deduplicates monotonic `batch_seq` batches idempotently, publishes newly
    /// accepted `chat.delta` / `run.event` frames immediately via [`Hub::publish_ephemeral`],
    /// and returns [`ServerFrame::TurnEventsAck`]. Only the node holding the
    /// lease may append to it.
    pub fn handle_turn_events(
        &self,
        hub: &Hub,
        node_id: &str,
        turn_id: &str,
        lease_id: &str,
        batch_seq: u64,
        items: &[TurnEventItem],
    ) -> ServerFrame {
        self.accept_turn_events(hub, node_id, turn_id, lease_id, batch_seq, items)
            .0
    }

    /// [`Self::handle_turn_events`], also returning the turn's run id when
    /// the batch was newly accepted (not a duplicate), so the caller stores
    /// its [`RunnerTurnEvent::RunEvent`]s exactly once.
    pub fn accept_turn_events(
        &self,
        hub: &Hub,
        node_id: &str,
        turn_id: &str,
        lease_id: &str,
        batch_seq: u64,
        items: &[TurnEventItem],
    ) -> (ServerFrame, Option<String>) {
        match self.begin_turn_events(node_id, turn_id, lease_id, batch_seq) {
            TurnEventsDecision::InvalidLease => (turn_events_ack(turn_id, batch_seq, false), None),
            TurnEventsDecision::Duplicate => (turn_events_ack(turn_id, batch_seq, true), None),
            TurnEventsDecision::New { run_id, chat_id } => {
                self.publish_turn_events(
                    hub,
                    turn_id,
                    &run_id,
                    chat_id.as_deref(),
                    batch_seq,
                    items,
                );
                (turn_events_ack(turn_id, batch_seq, true), Some(run_id))
            }
        }
    }

    /// Classifies a `TurnEvents` batch from `node_id` and, when it is new,
    /// advances the lease's acked `batch_seq`. Nothing is published: the
    /// caller stores the batch first and then calls
    /// [`Self::publish_turn_events`], or [`Self::rollback_turn_events`] so the
    /// node's resend is not mistaken for a duplicate.
    pub fn begin_turn_events(
        &self,
        node_id: &str,
        turn_id: &str,
        lease_id: &str,
        batch_seq: u64,
    ) -> TurnEventsDecision {
        let mut guard = self.lock();
        let decision = match guard.leases.get_mut(turn_id) {
            Some(lease) if lease.node_id == node_id && lease.lease_id == lease_id => {
                if batch_seq == 0 || batch_seq <= lease.last_acked_batch_seq {
                    TurnEventsDecision::Duplicate
                } else {
                    lease.last_acked_batch_seq = batch_seq;
                    lease.accepted = true;
                    TurnEventsDecision::New {
                        run_id: lease.run_id.clone(),
                        chat_id: lease.chat_id.clone(),
                    }
                }
            }
            _ => return TurnEventsDecision::InvalidLease,
        };
        if let Some(node) = guard.nodes.get_mut(node_id) {
            node.last_heartbeat_at = Utc::now();
        }
        decision
    }

    /// Undoes [`Self::begin_turn_events`] for `batch_seq` when storing the
    /// batch failed, so the node's resend is accepted again.
    pub fn rollback_turn_events(&self, turn_id: &str, lease_id: &str, batch_seq: u64) {
        let mut guard = self.lock();
        if let Some(lease) = guard.leases.get_mut(turn_id)
            && lease.lease_id == lease_id
            && lease.last_acked_batch_seq == batch_seq
        {
            lease.last_acked_batch_seq = batch_seq.saturating_sub(1);
        }
    }

    /// The authenticated HTTP layer can resolve previews only for this chat's
    /// active turn. Never look up a node or a turn using a model-supplied URL.
    pub fn live_preview_text(&self, workspace: Uuid, chat: Uuid, turn: &str) -> Option<String> {
        let guard = self.lock();
        let lease = guard.leases.get(turn)?;
        if lease.workspace_id != workspace || lease.chat_id.as_deref()? != chat.to_string() {
            return None;
        }
        lease.preview_text.clone()
    }

    /// Publishes a stored batch's live `chat.delta` / `run.event` frames.
    pub fn publish_turn_events(
        &self,
        hub: &Hub,
        turn_id: &str,
        run_id: &str,
        chat_id: Option<&str>,
        batch_seq: u64,
        items: &[TurnEventItem],
    ) {
        // Whether text was streaming before this batch, advanced past it.
        // Batches are published in order once stored, so a rolled-back batch
        // never moves it.
        let text_open = {
            let mut guard = self.lock();
            guard.leases.get_mut(turn_id).is_some_and(|lease| {
                let open = lease.text_open;
                lease.text_open = text_open_after(open, items, &mut lease.preview_text);
                open
            })
        };
        publish_turn_event_items(hub, turn_id, run_id, chat_id, batch_seq, items, text_open);
    }

    /// Routes a mid-turn [`ServerFrame::SteerTurn`] message to the node executing `turn_id`.
    /// Never waits: a node whose channel is full gets the steer again on
    /// the dispatcher's next pass.
    pub async fn steer_turn(&self, turn_id: &str, message: String) -> Result<(), NodeLeaseError> {
        let (node_id, lease_id, tx) = self.turn_channel(turn_id)?;
        try_send_on(
            &tx,
            &node_id,
            ServerFrame::SteerTurn {
                turn_id: turn_id.to_owned(),
                lease_id,
                message,
            },
        )
    }

    /// Routes a [`ServerFrame::CancelTurn`] request to the node executing `turn_id`.
    /// Never waits on a stalled node (the dispatcher re-sends stops of
    /// leased turns that should not be running).
    pub async fn cancel_turn(
        &self,
        turn_id: &str,
        reason: Option<String>,
    ) -> Result<(), NodeLeaseError> {
        let (node_id, lease_id, tx) = self.turn_channel(turn_id)?;
        try_send_on(
            &tx,
            &node_id,
            ServerFrame::CancelTurn {
                turn_id: turn_id.to_owned(),
                lease_id,
                reason,
            },
        )
    }

    fn turn_channel(
        &self,
        turn_id: &str,
    ) -> Result<(String, String, mpsc::Sender<ServerFrame>), NodeLeaseError> {
        let guard = self.lock();
        let Some(lease) = guard.leases.get(turn_id) else {
            return Err(NodeLeaseError::UnknownTurn(turn_id.to_owned()));
        };
        let Some(node) = guard.nodes.get(&lease.node_id) else {
            return Err(NodeLeaseError::NodeNotConnected(lease.node_id.clone()));
        };
        Ok((
            lease.node_id.clone(),
            lease.lease_id.clone(),
            node.tx.clone(),
        ))
    }

    /// Records a [`ClientFrame::TurnCheckpoint`] update for an active lease.
    #[allow(clippy::too_many_arguments)]
    pub fn handle_turn_checkpoint(
        &self,
        node_id: &str,
        turn_id: &str,
        run_id: &str,
        lease_id: &str,
        checkpoint_branch: Option<String>,
        commit_sha: Option<String>,
        error: Option<String>,
    ) -> Result<NodeTurnCheckpoint, NodeLeaseError> {
        let effective_run_id = {
            let mut guard = self.lock();
            let Some(lease) = guard.leases.get(turn_id) else {
                return Err(NodeLeaseError::UnknownTurn(turn_id.to_owned()));
            };
            check_lease(lease, node_id, turn_id, lease_id, run_id)?;
            let resolved_run_id = lease.run_id.clone();
            if let Some(node) = guard.nodes.get_mut(node_id) {
                node.last_heartbeat_at = Utc::now();
            }
            resolved_run_id
        };

        Ok(NodeTurnCheckpoint {
            node_id: node_id.to_owned(),
            turn_id: turn_id.to_owned(),
            run_id: effective_run_id,
            lease_id: lease_id.to_owned(),
            checkpoint_branch,
            commit_sha,
            error,
        })
    }

    /// Settles an active turn lease on [`ClientFrame::TurnComplete`], freeing its
    /// slot on the node, broadcasting terminal completion on `hub` (when provided),
    /// and returning [`CompletedNodeTurn`]. Equivalent to
    /// [`Self::begin_turn_complete`] followed by [`Self::finish_turn_complete`];
    /// callers that persist the result use those so the lease survives a
    /// failed write.
    pub fn handle_turn_complete(
        &self,
        hub: Option<&Hub>,
        input: CompleteNodeTurnInput,
    ) -> Result<CompletedNodeTurn, NodeLeaseError> {
        let completed = self.begin_turn_complete(input)?;
        self.finish_turn_complete(hub, &completed);
        Ok(completed)
    }

    /// Validates a `TurnComplete` from `input.node_id` against its lease and
    /// marks the lease as settling, **keeping** it until
    /// [`Self::finish_turn_complete`] (after the result is persisted) or
    /// [`Self::abort_turn_complete`] (persisting failed; the node resends).
    /// The returned run, chat and workspace are the lease's, never the frame's.
    pub fn begin_turn_complete(
        &self,
        input: CompleteNodeTurnInput,
    ) -> Result<CompletedNodeTurn, NodeLeaseError> {
        let mut guard = self.lock();
        let Some(lease) = guard.leases.get_mut(&input.turn_id) else {
            return Err(NodeLeaseError::UnknownTurn(input.turn_id));
        };
        check_lease(
            lease,
            &input.node_id,
            &input.turn_id,
            &input.lease_id,
            &input.run_id,
        )?;
        if lease.settling {
            return Err(NodeLeaseError::SettlementInProgress(input.turn_id));
        }
        lease.settling = true;
        Ok(CompletedNodeTurn {
            node_id: input.node_id,
            workspace_id: lease.workspace_id,
            turn_id: input.turn_id,
            run_id: lease.run_id.clone(),
            chat_id: lease.chat_id.clone(),
            lease_id: input.lease_id,
            session_id: input.session_id,
            exit_code: input.exit_code,
            usage: input.usage,
            final_text: input.final_text,
            checkpoint_branch: input.checkpoint_branch,
            error: input.error,
        })
    }

    /// Clears the settling mark after persisting a completion failed, so the
    /// node's resend is settled again.
    pub fn abort_turn_complete(&self, turn_id: &str, lease_id: &str) {
        let mut guard = self.lock();
        if let Some(lease) = guard.leases.get_mut(turn_id)
            && lease.lease_id == lease_id
        {
            lease.settling = false;
        }
    }

    /// Drops a settled lease (freeing its slot) and broadcasts terminal
    /// completion on `hub` when provided.
    pub fn finish_turn_complete(&self, hub: Option<&Hub>, completed: &CompletedNodeTurn) {
        {
            let mut guard = self.lock();
            let matches = guard.leases.get(&completed.turn_id).is_some_and(|l| {
                l.node_id == completed.node_id && l.lease_id == completed.lease_id
            });
            if matches {
                guard.leases.remove(&completed.turn_id);
                if let Some(node) = guard.nodes.get_mut(&completed.node_id) {
                    node.leased_turns.remove(&completed.turn_id);
                    node.active_slots = node.active_slots.saturating_sub(1);
                    node.last_heartbeat_at = Utc::now();
                }
            }
        }

        let Some(hub) = hub else {
            return;
        };
        let effective_run_id = completed.run_id.clone();
        let chat_str = completed.chat_id.clone().unwrap_or_default();
        let delta_ids = if chat_str.is_empty() {
            vec![effective_run_id.clone()]
        } else {
            vec![chat_str.clone()]
        };
        hub.publish_ephemeral(&ChatDeltaEvent {
            r#type: CHAT_DELTA_TYPE.to_owned(),
            ids: delta_ids,
            chat_id: chat_str.clone(),
            run_id: effective_run_id.clone(),
            turn_id: completed.turn_id.clone(),
            seq: 0,
            delta: String::new(),
            reset: false,
            done: true,
        });
        let body = json!({
            "turn_id": completed.turn_id,
            "session_id": completed.session_id,
            "exit_code": completed.exit_code,
            "usage": completed.usage,
            "final_text": completed.final_text,
            "checkpoint_branch": completed.checkpoint_branch,
            "error": completed.error,
        });
        if let Ok(raw_str) = serde_json::to_string(&body)
            && let Ok(payload) = RawValue::from_string(raw_str)
        {
            let run_id_for_ev = if effective_run_id.is_empty() {
                completed.turn_id.clone()
            } else {
                effective_run_id
            };
            hub.publish_ephemeral(&RunEventPush {
                r#type: RUN_EVENT_TYPE.to_owned(),
                ids: vec![run_id_for_ev.clone()],
                run_id: run_id_for_ev,
                chat_id: chat_str,
                event_type: "runner_node_turn_complete".to_owned(),
                at: format_rfc3339_micros(Utc::now()),
                payload,
            });
        }
    }

    /// Updates `node_id`'s cached `admin_state` and pushes [`ServerFrame::DrainNode`].
    pub async fn send_drain(
        &self,
        node_id: &str,
        admin_state: NodeAdminState,
        grace_period_secs: Option<u64>,
        reason: Option<String>,
    ) -> Result<(), NodeLeaseError> {
        let tx = {
            let mut guard = self.lock();
            let Some(entry) = guard.nodes.get_mut(node_id) else {
                return Err(NodeLeaseError::NodeNotConnected(node_id.to_owned()));
            };
            entry.admin_state = admin_state;
            entry.tx.clone()
        };
        try_send_on(
            &tx,
            node_id,
            ServerFrame::DrainNode {
                admin_state,
                grace_period_secs,
                reason,
            },
        )
    }

    /// Pushes an arbitrary [`ServerFrame`] (such as `TunnelOpen`, `TunnelClose`,
    /// or `ManageWorkload`) to a connected runner node.
    pub async fn send_server_frame(
        &self,
        node_id: &str,
        frame: ServerFrame,
    ) -> Result<(), NodeLeaseError> {
        let tx = {
            let guard = self.lock();
            let Some(entry) = guard.nodes.get(node_id) else {
                return Err(NodeLeaseError::NodeNotConnected(node_id.to_owned()));
            };
            entry.tx.clone()
        };
        send_with_timeout(&tx, node_id, frame).await
    }

    /// Returns the connected node pinned to `chat_id` in `workspace_id`, if any.
    #[must_use]
    pub fn pinned_node_for_chat(
        &self,
        workspace_id: Uuid,
        chat_id: &str,
    ) -> Option<ConnectedNodeSnapshot> {
        let guard = self.lock();
        guard
            .nodes
            .values()
            .find(|n| {
                n.workspace_id == workspace_id && n.pinned_chat_id.as_deref() == Some(chat_id)
            })
            .map(ConnectedNodeEntry::snapshot)
    }

    /// Broadcasts `ServerFrame::UpdateConfig` to all connected nodes in `workspace_id`.
    pub async fn broadcast_nixpkgs_rev(&self, workspace_id: Uuid, nixpkgs_rev: String) {
        let senders: Vec<mpsc::Sender<ServerFrame>> = {
            let guard = self.lock();
            guard
                .nodes
                .values()
                .filter(|n| n.workspace_id == workspace_id)
                .map(|n| n.tx.clone())
                .collect()
        };
        let frame = ServerFrame::UpdateConfig {
            nixpkgs_rev: Some(nixpkgs_rev),
        };
        for tx in senders {
            // Best effort: a node with a full channel picks the revision up
            // on its next config push instead of stalling every other node.
            let _ = tx.try_send(frame.clone());
        }
    }
}

fn try_send_on(
    tx: &mpsc::Sender<ServerFrame>,
    node_id: &str,
    frame: ServerFrame,
) -> Result<(), NodeLeaseError> {
    tx.try_send(frame).map_err(|err| match err {
        mpsc::error::TrySendError::Full(_) => NodeLeaseError::NoCapacity(node_id.to_owned()),
        mpsc::error::TrySendError::Closed(_) => NodeLeaseError::ChannelClosed(node_id.to_owned()),
    })
}

async fn send_with_timeout(
    tx: &mpsc::Sender<ServerFrame>,
    node_id: &str,
    frame: ServerFrame,
) -> Result<(), NodeLeaseError> {
    tx.send_timeout(frame, SEND_TIMEOUT)
        .await
        .map_err(|err| match err {
            mpsc::error::SendTimeoutError::Timeout(_) => {
                NodeLeaseError::NoCapacity(node_id.to_owned())
            }
            mpsc::error::SendTimeoutError::Closed(_) => {
                NodeLeaseError::ChannelClosed(node_id.to_owned())
            }
        })
}

/// Checks that a frame from `node_id` names this lease (`lease_id`) and, when
/// it carries one, the lease's run.
fn check_lease(
    lease: &ActiveTurnLease,
    node_id: &str,
    turn_id: &str,
    lease_id: &str,
    run_id: &str,
) -> Result<(), NodeLeaseError> {
    if lease.node_id != node_id || lease.lease_id != lease_id {
        return Err(NodeLeaseError::InvalidLease {
            turn_id: turn_id.to_owned(),
            lease_id: lease_id.to_owned(),
        });
    }
    let run_id = run_id.trim();
    if !run_id.is_empty() && run_id != lease.run_id {
        return Err(NodeLeaseError::RunMismatch {
            turn_id: turn_id.to_owned(),
            run_id: run_id.to_owned(),
        });
    }
    Ok(())
}

fn turn_events_ack(turn_id: &str, batch_seq: u64, accepted: bool) -> ServerFrame {
    ServerFrame::TurnEventsAck {
        turn_id: turn_id.to_owned(),
        batch_seq,
        accepted,
    }
}

fn orphan_of(node_id: &str, lease: ActiveTurnLease) -> OrphanedNodeTurn {
    OrphanedNodeTurn {
        node_id: node_id.to_owned(),
        turn_id: lease.turn_id,
        run_id: lease.run_id,
        chat_id: lease.chat_id,
        lease_id: lease.lease_id,
        accepted: lease.accepted,
    }
}

/// Inserts a DB-verified lease unless the turn is leased already; returns the
/// turn id, or the lease back when it conflicts with an existing one.
fn insert_adopted_lease(
    leases: &mut HashMap<String, ActiveTurnLease>,
    node_id: &str,
    lease: AdoptableLease,
    ttl: u64,
) -> Result<String, RunningLease> {
    if let Some(held) = leases.get(&lease.turn_id) {
        if held.node_id == node_id && held.lease_id == lease.lease_id {
            return Ok(lease.turn_id);
        }
        return Err(RunningLease {
            turn_id: lease.turn_id,
            lease_id: lease.lease_id,
        });
    }
    let turn_id = lease.turn_id.clone();
    leases.insert(
        turn_id.clone(),
        ActiveTurnLease {
            turn_id: lease.turn_id,
            run_id: lease.run_id,
            chat_id: lease.chat_id,
            workspace_id: lease.workspace_id,
            node_id: node_id.to_owned(),
            lease_id: lease.lease_id,
            accepted: true,
            settling: false,
            last_acked_batch_seq: 0,
            lease_ttl_secs: ttl,
            assigned_at: Instant::now(),
            blob_shas: HashSet::new(),
            text_open: false,
            preview_text: None,
            dispatch_ms: None,
        },
    );
    Ok(turn_id)
}

fn fail_pending_classifications_for_node(
    pending: &mut HashMap<String, (String, oneshot::Sender<ClassifyToolResult>)>,
    node_id: &str,
    reason: &str,
) {
    let ids: Vec<String> = pending
        .iter()
        .filter(|(_, (owner, _))| owner == node_id)
        .map(|(id, _)| id.clone())
        .collect();
    for id in ids {
        if let Some((_, tx)) = pending.remove(&id) {
            let _ = tx.send(ClassifyToolResult {
                request_id: id,
                ok: false,
                response_text: String::new(),
                model_used: String::new(),
                error: Some(reason.to_owned()),
            });
        }
    }
}

fn release_entry_turns(guard: &mut State, entry: ConnectedNodeEntry) -> Vec<OrphanedNodeTurn> {
    fail_pending_classifications_for_node(
        &mut guard.pending_classifications,
        &entry.node_id,
        "runner node disconnected",
    );
    let mut orphaned = Vec::with_capacity(entry.leased_turns.len());
    for turn_id in entry.leased_turns {
        if let Some(removed) = guard.leases.remove(&turn_id) {
            orphaned.push(orphan_of(&entry.node_id, removed));
        }
    }
    orphaned.sort_by(|a, b| a.turn_id.cmp(&b.turn_id));
    orphaned
}

/// A tool call starting ends the text segment streaming before it.
fn is_tool_start(item: &TurnEventItem) -> bool {
    matches!(
        &item.event,
        RunnerTurnEvent::RunEvent { event_type, .. }
            if event_type == "tool_call" || event_type == "tool_use"
    )
}

/// Whether text is still streaming in the turn's current segment after
/// `items`, given whether it was before them.
fn text_open_after(mut open: bool, items: &[TurnEventItem], preview: &mut Option<String>) -> bool {
    const MAX_PREVIEW_TEXT: usize = 256 * 1024;
    for item in items {
        match &item.event {
            RunnerTurnEvent::TextDelta { delta } if !delta.is_empty() => {
                open = true;
                if let Some(text) = preview {
                    if text.len().saturating_add(delta.len()) <= MAX_PREVIEW_TEXT {
                        text.push_str(delta);
                    } else {
                        *preview = None;
                    }
                }
            }
            _ if is_tool_start(item) => {
                open = false;
                *preview = Some(String::new());
            }
            _ => {}
        }
    }
    open
}

/// Publishes a batch's live frames. `text_open` says text streamed since the
/// turn's last tool call; the next tool call then sends an empty
/// `reset: true` delta first, as the legacy runner's `ChatDeltaStreamer`
/// does, so the client closes that line as its own work note instead of
/// running the next one into it.
fn publish_turn_event_items(
    hub: &Hub,
    turn_id: &str,
    run_id: &str,
    chat_id: Option<&str>,
    batch_seq: u64,
    items: &[TurnEventItem],
    mut text_open: bool,
) {
    let chat_str = chat_id.unwrap_or_default().to_owned();
    let effective_run_id = if run_id.is_empty() {
        turn_id.to_owned()
    } else {
        run_id.to_owned()
    };
    let delta_ids = if chat_str.is_empty() {
        vec![effective_run_id.clone()]
    } else {
        vec![chat_str.clone()]
    };
    let now_rfc = format_rfc3339_micros(Utc::now());

    for item in items {
        let seq_val = if item.seq > 0 { item.seq } else { batch_seq };
        if is_tool_start(item) && std::mem::take(&mut text_open) {
            hub.publish_ephemeral(&ChatDeltaEvent {
                r#type: CHAT_DELTA_TYPE.to_owned(),
                ids: delta_ids.clone(),
                chat_id: chat_str.clone(),
                run_id: effective_run_id.clone(),
                turn_id: turn_id.to_owned(),
                seq: i64::try_from(seq_val).unwrap_or(i64::MAX),
                delta: String::new(),
                reset: true,
                done: false,
            });
        }
        match &item.event {
            // Published live exactly as `run_events` stores it, as the legacy
            // runner did: clients merge live `run.event` frames with the
            // stored list by payload, and read it with the same fold.
            RunnerTurnEvent::RunEvent {
                event_type,
                payload,
            } if !event_type.trim().is_empty() => {
                let raw_str = serde_json::to_string(payload).unwrap_or_else(|_| "{}".to_owned());
                if let Ok(payload) = RawValue::from_string(raw_str) {
                    hub.publish_ephemeral(&RunEventPush {
                        r#type: RUN_EVENT_TYPE.to_owned(),
                        ids: vec![effective_run_id.clone()],
                        run_id: effective_run_id.clone(),
                        chat_id: chat_str.clone(),
                        event_type: event_type.clone(),
                        at: item.timestamp.clone().unwrap_or_else(|| now_rfc.clone()),
                        payload,
                    });
                }
            }
            RunnerTurnEvent::TextDelta { delta } => {
                if !delta.is_empty() {
                    text_open = true;
                }
                hub.publish_ephemeral(&ChatDeltaEvent {
                    r#type: CHAT_DELTA_TYPE.to_owned(),
                    ids: delta_ids.clone(),
                    chat_id: chat_str.clone(),
                    run_id: effective_run_id.clone(),
                    turn_id: turn_id.to_owned(),
                    seq: i64::try_from(seq_val).unwrap_or(i64::MAX),
                    delta: delta.clone(),
                    reset: false,
                    done: false,
                });
            }
            // The node's normalized summaries (`ToolCall` with `call_id`,
            // `Lifecycle` with `activity:<phase>`, `ThinkingDelta`, …) stay
            // server-side. Each one has a canonical `RunEvent` twin published
            // above; pushing both would hand clients a second, differently
            // shaped copy of every event that never dedupes against the
            // stored one (open tool calls that never close, phases that flip
            // whenever the stored list refreshes).
            _ => {}
        }
    }
}

fn format_rfc3339(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn format_rfc3339_micros(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    use vesper_node_proto::{TunnelOpen, TunnelProtocol};

    fn sample_reg(node_id: &str, ws_id: Uuid) -> NodeRegistration {
        NodeRegistration {
            node_id: node_id.into(),
            workspace_id: ws_id,
            name: "Studio M2 Ultra".into(),
            hostname: "studio.local".into(),
            os: "macos".into(),
            arch: "aarch64".into(),
            backends: vec!["claude-code".into(), "codex".into()],
            capabilities: vec!["apple_hv".into()],
            slot_limit: 2,
            active_slots: 0,
            power_state: NodePowerState::Ac,
            ac_only: true,
            admin_state: NodeAdminState::Active,
            tailscale_addrs: vec!["100.64.0.10".into()],
            disk_stats: NodeDiskStats {
                total_bytes: 1_000_000,
                available_bytes: 750_000,
                cache_bytes: 50_000,
                workspace_bytes: 20_000,
            },
            sandbox_kind: Default::default(),
            resources: Default::default(),
            version: "0.2.0".into(),
            running_turn_ids: Vec::new(),
            pinned_chat_id: None,
        }
    }

    fn sample_spec(turn_id: &str, run_id: &str, ws_id: Uuid, chat_id: Uuid) -> PreparedTurnSpec {
        PreparedTurnSpec {
            turn_id: turn_id.into(),
            run_id: run_id.into(),
            workspace_id: ws_id.to_string(),
            chat_id: Some(chat_id.to_string()),
            seq: 1,
            backend: "claude-code".into(),
            prompt: "Run tests".into(),
            ..PreparedTurnSpec::default()
        }
    }

    #[test]
    fn host_isolation_backend_keeps_node_harness_agnostic() {
        let snap = |backends: &[&str]| ConnectedNodeSnapshot {
            node_id: "n".into(),
            workspace_id: Uuid::now_v7(),
            name: "n".into(),
            hostname: "h".into(),
            os: "macos".into(),
            arch: "aarch64".into(),
            backends: backends.iter().map(|b| (*b).to_string()).collect(),
            capabilities: Vec::new(),
            slot_limit: 2,
            active_slots: 0,
            leased_turns: 0,
            power_state: NodePowerState::Ac,
            ac_only: false,
            admin_state: NodeAdminState::Active,
            tailscale_addrs: Vec::new(),
            disk_stats: NodeDiskStats::default(),
            sandbox_kind: Default::default(),
            resources: Default::default(),
            version: "0".into(),
            last_heartbeat_at: Utc::now(),
            pinned_chat_id: None,
        };
        // "host" alone is an isolation driver, not a harness: accept any harness.
        assert!(snap(&["host"]).supports_backend("claude-code"));
        assert!(snap(&["host"]).supports_backend("codex"));
        // With harnesses listed alongside "host", only those harnesses match.
        let mixed = snap(&["claude-code", "host"]);
        assert!(mixed.supports_backend("claude-code"));
        assert!(!mixed.supports_backend("codex"));
        assert!(!mixed.supports_backend("host"));
    }

    #[test]
    fn takeovers_of_a_live_session_are_counted_and_expire() {
        let coord = NodeLeaseCoordinator::new();
        let ws_id = Uuid::now_v7();

        // The first session, and one after the previous ended, replace none.
        let first = coord.register_node(sample_reg("node-t", ws_id)).unwrap();
        assert_eq!(first.recent_takeovers, 0);
        assert_eq!(coord.connection_id("node-t"), Some(first.connection_id));

        // Each session that registers over a live one counts.
        let second = coord.register_node(sample_reg("node-t", ws_id)).unwrap();
        assert_eq!(second.recent_takeovers, 1);
        let third = coord.register_node(sample_reg("node-t", ws_id)).unwrap();
        assert_eq!(third.recent_takeovers, 2);
        assert_eq!(coord.recent_takeovers("node-t"), 2);
        assert_eq!(coord.recent_takeovers("node-u"), 0);
        assert_eq!(coord.connection_id("node-t"), Some(third.connection_id));
        // The superseded sessions ending leave the newest one in place.
        assert!(
            coord
                .unregister_connection("node-t", first.connection_id)
                .is_empty()
        );
        assert_eq!(coord.connection_id("node-t"), Some(third.connection_id));

        coord.unregister_connection("node-t", third.connection_id);
        assert_eq!(coord.connection_id("node-t"), None);
        let fresh = coord.register_node(sample_reg("node-t", ws_id)).unwrap();
        assert_eq!(fresh.recent_takeovers, 0);
        // Other nodes have their own history.
        assert_eq!(
            coord
                .register_node(sample_reg("node-u", ws_id))
                .unwrap()
                .recent_takeovers,
            0
        );

        // Takeovers older than the window no longer count, and are dropped.
        let mut history = HashMap::new();
        let old = Instant::now() - NODE_TAKEOVER_WINDOW - Duration::from_secs(1);
        history.insert("node-v".to_owned(), VecDeque::from([old, old]));
        assert_eq!(record_takeover(&mut history, "node-v", true), 1);
        assert_eq!(record_takeover(&mut history, "node-w", false), 0);
        assert!(!history.contains_key("node-w"));
    }

    #[tokio::test]
    async fn register_heartbeat_assign_dedup_events_steer_cancel_and_complete() {
        let coord = NodeLeaseCoordinator::new();
        let ws_id = Uuid::now_v7();
        let chat_id = Uuid::now_v7();
        let hub = Hub::new();
        let mut sub = hub.subscribe().unwrap();
        let first_sse = sub.next().await.unwrap();
        assert!(first_sse.contains("\"reset\""));

        // 1. Register node -> Welcome frame & connected snapshot.
        let mut handle = coord.register_node(sample_reg("node-1", ws_id)).unwrap();
        assert!(coord.is_node_connected("node-1"));
        assert!(matches!(
            handle.welcome,
            ServerFrame::Welcome {
                protocol_version: RUNNER_NODE_PROTOCOL_VERSION,
                ref node_id,
                admin_state: NodeAdminState::Active,
                ..
            } if node_id == "node-1"
        ));
        assert_eq!(coord.connected_nodes(ws_id).len(), 1);

        // 2. Heartbeat updates telemetry and returns HeartbeatAck.
        let hb_ack = coord
            .handle_heartbeat(NodeHeartbeatInput {
                node_id: "node-1".into(),
                active_slots: 0,
                slot_limit: 2,
                power_state: NodePowerState::Ac,
                ac_only: true,
                disk_stats: NodeDiskStats {
                    available_bytes: 700_000,
                    ..NodeDiskStats::default()
                },
                resources: Default::default(),
                running_turn_ids: Vec::new(),
                tailscale_addrs: vec!["100.64.0.10".into()],
                capabilities: Vec::new(),
            })
            .unwrap();
        assert!(matches!(
            hb_ack,
            ServerFrame::HeartbeatAck {
                admin_state: NodeAdminState::Active,
                ac_only: true,
                ..
            }
        ));

        // 3. Assign turn -> delivers AssignTurn frame.
        let spec = sample_spec("turn-1", "run-1", ws_id, chat_id);
        let lease_id = coord.assign_turn("node-1", spec.clone(), 45).await.unwrap();
        let assigned_frame = handle.rx.recv().await.unwrap();
        assert_eq!(
            assigned_frame,
            ServerFrame::AssignTurn {
                lease_id: lease_id.clone(),
                lease_ttl_secs: 45,
                spec: Box::new(spec),
            }
        );

        // Duplicate assignment of same turn_id fails.
        assert_eq!(
            coord
                .assign_turn("node-1", sample_spec("turn-1", "run-1", ws_id, chat_id), 45)
                .await
                .err(),
            Some(NodeLeaseError::TurnAlreadyAssigned("turn-1".into()))
        );

        coord
            .handle_lease_accept("node-1", "turn-1", "run-1", &lease_id)
            .unwrap();

        // 4. Monotonic TurnEvents batch_seq deduplication:
        // batch_seq=1 publishes to Hub; duplicate batch_seq=1 acks idempotently WITHOUT re-publishing!
        // A node sends each harness event twice (canonical `RunEvent` + normalized summary);
        // only the canonical one is published, so it matches the stored copy.
        let items = vec![
            TurnEventItem::new(
                1,
                RunnerTurnEvent::TextDelta {
                    delta: "Hello mesh".into(),
                },
            ),
            TurnEventItem::new(
                2,
                RunnerTurnEvent::RunEvent {
                    event_type: "tool_call".into(),
                    payload: json!({"id": "c1", "tool": "Bash", "input": {"command": "cargo test"}}),
                },
            ),
            TurnEventItem::new(
                3,
                RunnerTurnEvent::ToolCall {
                    call_id: "c1".into(),
                    tool: "Bash".into(),
                    input: json!({"command": "cargo test"}),
                },
            ),
        ];
        let ack1 = coord.handle_turn_events(&hub, "node-1", "turn-1", &lease_id, 1, &items);
        assert_eq!(
            ack1,
            ServerFrame::TurnEventsAck {
                turn_id: "turn-1".into(),
                batch_seq: 1,
                accepted: true,
            }
        );
        let sse_delta = sub.next().await.unwrap();
        assert!(sse_delta.contains("\"chat.delta\""));
        assert!(sse_delta.contains("Hello mesh"));
        // The tool call closes the line streamed before it.
        let sse_reset = sub.next().await.unwrap();
        assert!(sse_reset.contains("\"chat.delta\""));
        assert!(sse_reset.contains("\"reset\":true"));
        let sse_tool = sub.next().await.unwrap();
        let tool_push: serde_json::Value = serde_json::from_str(
            sse_tool
                .lines()
                .find_map(|l| l.strip_prefix("data: "))
                .expect("SSE data line"),
        )
        .unwrap();
        assert_eq!(tool_push["type"], "run.event");
        assert_eq!(tool_push["event_type"], "tool_call");
        assert_eq!(
            tool_push["payload"],
            json!({"id": "c1", "tool": "Bash", "input": {"command": "cargo test"}}),
            "the live payload is the canonical one run_events stores"
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(30), sub.next())
                .await
                .is_err(),
            "the normalized ToolCall summary must not be published as a second copy"
        );

        // Replay batch_seq=1 -> still acked with accepted=true, zero extra SSE frames!
        let ack_dup = coord.handle_turn_events(&hub, "node-1", "turn-1", &lease_id, 1, &items);
        assert_eq!(
            ack_dup,
            ServerFrame::TurnEventsAck {
                turn_id: "turn-1".into(),
                batch_seq: 1,
                accepted: true,
            }
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(30), sub.next())
                .await
                .is_err(),
            "duplicate batch_seq must not publish duplicate SSE events"
        );

        // Wrong lease_id is rejected with accepted=false.
        let ack_bad = coord.handle_turn_events(&hub, "node-1", "turn-1", "wrong-lease", 2, &items);
        assert_eq!(
            ack_bad,
            ServerFrame::TurnEventsAck {
                turn_id: "turn-1".into(),
                batch_seq: 2,
                accepted: false,
            }
        );

        // 5. Steer, Cancel, Drain, and raw ServerFrame routing.
        coord
            .steer_turn("turn-1", "Check edge cases".into())
            .await
            .unwrap();
        assert_eq!(
            handle.rx.recv().await.unwrap(),
            ServerFrame::SteerTurn {
                turn_id: "turn-1".into(),
                lease_id: lease_id.clone(),
                message: "Check edge cases".into(),
            }
        );

        coord
            .cancel_turn("turn-1", Some("user cancelled".into()))
            .await
            .unwrap();
        assert_eq!(
            handle.rx.recv().await.unwrap(),
            ServerFrame::CancelTurn {
                turn_id: "turn-1".into(),
                lease_id: lease_id.clone(),
                reason: Some("user cancelled".into()),
            }
        );

        coord
            .send_server_frame(
                "node-1",
                ServerFrame::TunnelOpen(TunnelOpen {
                    tunnel_id: "tun-1".into(),
                    workload_id: None,
                    run_id: Some("run-1".into()),
                    protocol: TunnelProtocol::Http,
                    target_host: "127.0.0.1".into(),
                    target_port: 8080,
                    path: Some("/".into()),
                }),
            )
            .await
            .unwrap();
        assert!(matches!(
            handle.rx.recv().await.unwrap(),
            ServerFrame::TunnelOpen(_)
        ));

        // 6. Checkpoint and TurnComplete settle and free the slot.
        let cp = coord
            .handle_turn_checkpoint(
                "node-1",
                "turn-1",
                "run-1",
                &lease_id,
                Some("vesper/cp/run-1".into()),
                Some("deadbeef".into()),
                None,
            )
            .unwrap();
        assert_eq!(cp.checkpoint_branch.as_deref(), Some("vesper/cp/run-1"));

        let settled = coord
            .handle_turn_complete(
                Some(&hub),
                CompleteNodeTurnInput {
                    node_id: "node-1".into(),
                    turn_id: "turn-1".into(),
                    run_id: "run-1".into(),
                    lease_id: lease_id.clone(),
                    session_id: Some("sess-99".into()),
                    exit_code: Some(0),
                    usage: RunnerTurnUsage {
                        input_tokens: 100,
                        output_tokens: 50,
                        ..RunnerTurnUsage::default()
                    },
                    final_text: "All tests pass.".into(),
                    checkpoint_branch: Some("vesper/cp/run-1".into()),
                    error: None,
                },
            )
            .unwrap();
        assert_eq!(settled.final_text, "All tests pass.");
        assert_eq!(coord.connected_node("node-1").unwrap().leased_turns, 0);
    }

    #[tokio::test]
    async fn lease_reject_and_disconnect_cleanup_report_orphaned_turns() {
        let coord = NodeLeaseCoordinator::new();
        let ws_id = Uuid::now_v7();
        let chat_id = Uuid::now_v7();

        let handle = coord.register_node(sample_reg("node-2", ws_id)).unwrap();
        let lease_a = coord
            .assign_turn("node-2", sample_spec("turn-a", "run-a", ws_id, chat_id), 30)
            .await
            .unwrap();
        let lease_b = coord
            .assign_turn("node-2", sample_spec("turn-b", "run-b", ws_id, chat_id), 30)
            .await
            .unwrap();

        // Slot limit is 2, so a 3rd turn is rejected with NoCapacity.
        assert_eq!(
            coord
                .assign_turn("node-2", sample_spec("turn-c", "run-c", ws_id, chat_id), 30)
                .await
                .err(),
            Some(NodeLeaseError::NoCapacity("node-2".into()))
        );

        // Rejecting turn-a frees its slot and returns rejection metadata.
        let rejected = coord
            .handle_lease_reject(
                "node-2",
                "turn-a",
                "run-a",
                &lease_a,
                "battery low".into(),
                true,
            )
            .unwrap();
        assert!(rejected.retryable);
        assert_eq!(rejected.turn_id, "turn-a");
        assert_eq!(coord.connected_node("node-2").unwrap().leased_turns, 1);

        // Drain transitions node state to Draining and blocks new assignments.
        coord
            .send_drain(
                "node-2",
                NodeAdminState::Draining,
                Some(30),
                Some("maintenance".into()),
            )
            .await
            .unwrap();
        assert_eq!(
            coord
                .assign_turn("node-2", sample_spec("turn-c", "run-c", ws_id, chat_id), 30)
                .await
                .err(),
            Some(NodeLeaseError::NodeDraining("node-2".into()))
        );

        // Disconnect returns remaining in-flight turn-b as orphaned.
        let orphaned = coord.unregister_connection("node-2", handle.connection_id);
        assert_eq!(
            orphaned,
            vec![OrphanedNodeTurn {
                node_id: "node-2".into(),
                turn_id: "turn-b".into(),
                run_id: "run-b".into(),
                chat_id: Some(chat_id.to_string()),
                lease_id: lease_b,
                accepted: false,
            }]
        );
        assert!(!coord.is_node_connected("node-2"));
    }

    #[tokio::test]
    async fn reconnect_keeps_only_reported_leases_and_ignores_stale_disconnect() {
        let coord = NodeLeaseCoordinator::new();
        let ws_id = Uuid::now_v7();
        let chat_id = Uuid::now_v7();

        let h1 = coord.register_node(sample_reg("node-r", ws_id)).unwrap();
        let lease_keep = coord
            .assign_turn(
                "node-r",
                sample_spec("turn-keep", "run-1", ws_id, chat_id),
                45,
            )
            .await
            .unwrap();
        let lease_drop = coord
            .assign_turn(
                "node-r",
                sample_spec("turn-lost", "run-2", ws_id, chat_id),
                45,
            )
            .await
            .unwrap();

        // Reconnect reporting only `turn-keep` (with its lease id) still running;
        // bare `running_turn_ids` and a wrong lease id keep nothing.
        let mut reconnect_reg = sample_reg("node-r", ws_id);
        reconnect_reg.running_turn_ids = vec!["turn-lost".into()];
        let reported = vec![
            RunningLease {
                turn_id: "turn-keep".into(),
                lease_id: lease_keep.clone(),
            },
            RunningLease {
                turn_id: "turn-lost".into(),
                lease_id: "forged".into(),
            },
        ];
        let h2 = coord
            .register_node_with_leases(reconnect_reg, &reported, Vec::new())
            .unwrap();
        assert_eq!(h2.orphaned_turns.len(), 1);
        assert_eq!(h2.orphaned_turns[0].turn_id, "turn-lost");
        assert_eq!(h2.orphaned_turns[0].lease_id, lease_drop);
        assert!(coord.is_turn_assigned("turn-keep"));
        assert!(!coord.is_turn_assigned("turn-lost"));
        assert_eq!(coord.connected_node("node-r").unwrap().leased_turns, 1);

        // Stale connection h1 closing after h2 registered must not evict h2!
        assert!(
            coord
                .unregister_connection("node-r", h1.connection_id)
                .is_empty()
        );
        assert!(coord.is_node_connected("node-r"));
        assert!(coord.is_turn_assigned("turn-keep"));
    }

    #[tokio::test]
    async fn node_claims_never_mint_leases_only_verified_adoption_does() {
        let coord = NodeLeaseCoordinator::new();
        let ws_id = Uuid::now_v7();
        let _h = coord.register_node(sample_reg("node-f", ws_id)).unwrap();

        // A heartbeat naming any turn id leases nothing.
        coord
            .handle_heartbeat(NodeHeartbeatInput {
                node_id: "node-f".into(),
                active_slots: 1,
                slot_limit: 2,
                power_state: NodePowerState::Ac,
                ac_only: false,
                disk_stats: NodeDiskStats::default(),
                resources: Default::default(),
                running_turn_ids: vec!["victim-turn".into()],
                tailscale_addrs: Vec::new(),
                capabilities: Vec::new(),
            })
            .unwrap();
        assert!(!coord.is_turn_assigned("victim-turn"));
        assert!(coord.node_leased_turn_ids("node-f").is_empty());
        assert!(!coord.node_holds_run("node-f", "victim-run"));

        // Reported leases are triaged; unknown ones need verification.
        let reported = vec![RunningLease {
            turn_id: "turn-v".into(),
            lease_id: "nlease_orig".into(),
        }];
        let triage = coord.triage_reported_leases("node-f", &reported);
        assert_eq!(triage.unknown, reported);
        assert!(triage.conflicting.is_empty());

        // A verified lease is re-created with its original id and DB facts.
        let rejected = coord.adopt_leases(
            "node-f",
            vec![AdoptableLease {
                turn_id: "turn-v".into(),
                lease_id: "nlease_orig".into(),
                run_id: "run-v".into(),
                chat_id: Some("chat-v".into()),
                workspace_id: ws_id,
            }],
        );
        assert!(rejected.is_empty());
        assert!(coord.node_holds_run("node-f", "run-v"));
        assert_eq!(coord.connected_node("node-f").unwrap().leased_turns, 1);
        assert_eq!(
            coord.node_accepted_leases("node-f"),
            vec![("turn-v".to_owned(), "run-v".to_owned())]
        );
        assert!(
            coord
                .triage_reported_leases("node-f", &reported)
                .unknown
                .is_empty()
        );

        // Another node reporting the same turn conflicts; adopting it is refused.
        let _g = coord.register_node(sample_reg("node-g", ws_id)).unwrap();
        let triage_g = coord.triage_reported_leases("node-g", &reported);
        assert_eq!(triage_g.conflicting, reported);
        let refused = coord.adopt_leases(
            "node-g",
            vec![AdoptableLease {
                turn_id: "turn-v".into(),
                lease_id: "nlease_orig".into(),
                run_id: "run-v".into(),
                chat_id: None,
                workspace_id: ws_id,
            }],
        );
        assert_eq!(refused, reported);
        assert!(!coord.node_holds_run("node-g", "run-v"));
    }

    #[tokio::test]
    async fn frames_are_bound_to_the_holding_node_and_the_leased_run() {
        let coord = NodeLeaseCoordinator::new();
        let hub = Hub::new();
        let ws_id = Uuid::now_v7();
        let chat_id = Uuid::now_v7();
        let _a = coord.register_node(sample_reg("node-a", ws_id)).unwrap();
        let _b = coord.register_node(sample_reg("node-b", ws_id)).unwrap();
        let lease = coord
            .assign_turn("node-a", sample_spec("turn-1", "run-1", ws_id, chat_id), 45)
            .await
            .unwrap();

        // Another node cannot accept, stream into, checkpoint or complete it.
        assert!(matches!(
            coord.handle_lease_accept("node-b", "turn-1", "run-1", &lease),
            Err(NodeLeaseError::InvalidLease { .. })
        ));
        assert_eq!(
            coord.handle_turn_events(&hub, "node-b", "turn-1", &lease, 1, &[]),
            turn_events_ack("turn-1", 1, false)
        );
        // The holder cannot redirect it to another run.
        assert!(matches!(
            coord.handle_lease_accept("node-a", "turn-1", "victim-run", &lease),
            Err(NodeLeaseError::RunMismatch { .. })
        ));
        assert!(matches!(
            coord.handle_turn_checkpoint(
                "node-a",
                "turn-1",
                "victim-run",
                &lease,
                Some("b".into()),
                None,
                None
            ),
            Err(NodeLeaseError::RunMismatch { .. })
        ));
        let accepted = coord
            .handle_lease_accept("node-a", "turn-1", "run-1", &lease)
            .unwrap();
        assert_eq!(accepted.run_id, "run-1");
        assert_eq!(accepted.workspace_id, ws_id);
        assert_eq!(accepted.lease_ttl_secs, 45);

        let complete = |node: &str, run: &str| CompleteNodeTurnInput {
            node_id: node.into(),
            turn_id: "turn-1".into(),
            run_id: run.into(),
            lease_id: lease.clone(),
            session_id: None,
            exit_code: Some(0),
            usage: RunnerTurnUsage::default(),
            final_text: "done".into(),
            checkpoint_branch: None,
            error: None,
        };
        assert!(matches!(
            coord.begin_turn_complete(complete("node-b", "run-1")),
            Err(NodeLeaseError::InvalidLease { .. })
        ));
        assert!(matches!(
            coord.begin_turn_complete(complete("node-a", "victim-run")),
            Err(NodeLeaseError::RunMismatch { .. })
        ));

        // Two-phase settlement keeps the lease until it is finished.
        let settled = coord.begin_turn_complete(complete("node-a", "")).unwrap();
        assert_eq!(settled.run_id, "run-1", "run comes from the lease");
        assert_eq!(
            settled.chat_id.as_deref(),
            Some(chat_id.to_string().as_str())
        );
        assert!(matches!(
            coord.begin_turn_complete(complete("node-a", "run-1")),
            Err(NodeLeaseError::SettlementInProgress(_))
        ));
        coord.abort_turn_complete("turn-1", &lease);
        assert!(coord.is_turn_assigned("turn-1"));
        let settled = coord
            .begin_turn_complete(complete("node-a", "run-1"))
            .unwrap();
        coord.finish_turn_complete(None, &settled);
        assert!(!coord.is_turn_assigned("turn-1"));
        assert_eq!(coord.connected_node("node-a").unwrap().leased_turns, 0);
    }

    #[tokio::test]
    async fn deferred_turn_events_roll_back_when_storing_fails() {
        let coord = NodeLeaseCoordinator::new();
        let ws_id = Uuid::now_v7();
        let chat_id = Uuid::now_v7();
        let _a = coord.register_node(sample_reg("node-a", ws_id)).unwrap();
        let lease = coord
            .assign_turn("node-a", sample_spec("turn-1", "run-1", ws_id, chat_id), 45)
            .await
            .unwrap();
        assert!(matches!(
            coord.begin_turn_events("node-a", "turn-1", &lease, 1),
            TurnEventsDecision::New { ref run_id, .. } if run_id == "run-1"
        ));
        assert_eq!(
            coord.begin_turn_events("node-a", "turn-1", &lease, 1),
            TurnEventsDecision::Duplicate
        );
        coord.rollback_turn_events("turn-1", &lease, 1);
        assert!(matches!(
            coord.begin_turn_events("node-a", "turn-1", &lease, 1),
            TurnEventsDecision::New { .. }
        ));
        assert_eq!(
            coord.begin_turn_events("node-b", "turn-1", &lease, 2),
            TurnEventsDecision::InvalidLease
        );
    }

    #[tokio::test]
    async fn unaccepted_leases_expire_and_free_their_slot() {
        let coord = NodeLeaseCoordinator::new();
        let ws_id = Uuid::now_v7();
        let chat_id = Uuid::now_v7();
        let _a = coord.register_node(sample_reg("node-a", ws_id)).unwrap();
        // ttl 1s: still fresh right away.
        let lease = coord
            .assign_turn("node-a", sample_spec("turn-1", "run-1", ws_id, chat_id), 1)
            .await
            .unwrap();
        let accepted_lease = coord
            .assign_turn("node-a", sample_spec("turn-2", "run-2", ws_id, chat_id), 1)
            .await
            .unwrap();
        coord
            .handle_lease_accept("node-a", "turn-2", "run-2", &accepted_lease)
            .unwrap();
        assert!(coord.expire_unaccepted_leases(Some("node-a")).is_empty());
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert!(coord.expire_unaccepted_leases(Some("node-b")).is_empty());
        let expired = coord.expire_unaccepted_leases(Some("node-a"));
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].turn_id, "turn-1");
        assert_eq!(expired[0].lease_id, lease);
        assert!(!expired[0].accepted);
        assert!(!coord.is_turn_assigned("turn-1"));
        assert!(
            coord.is_turn_assigned("turn-2"),
            "accepted leases never expire here"
        );
        assert_eq!(coord.connected_node("node-a").unwrap().leased_turns, 1);
    }

    #[tokio::test]
    async fn a_stalled_node_never_blocks_assignment() {
        let coord = NodeLeaseCoordinator::new();
        let ws_id = Uuid::now_v7();
        let chat_id = Uuid::now_v7();
        let mut reg = sample_reg("node-s", ws_id);
        reg.slot_limit = 1_000;
        // Nobody reads this node's channel.
        let _h = coord.register_node(reg).unwrap();
        for i in 0..SERVER_CHANNEL_CAPACITY {
            coord
                .send_drain("node-s", NodeAdminState::Active, None, Some(format!("{i}")))
                .await
                .unwrap();
        }
        let res = tokio::time::timeout(
            Duration::from_millis(500),
            coord.assign_turn("node-s", sample_spec("turn-x", "run-x", ws_id, chat_id), 45),
        )
        .await
        .expect("assign_turn must not block on a full channel");
        assert_eq!(res, Err(NodeLeaseError::NoCapacity("node-s".into())));
        assert!(!coord.is_turn_assigned("turn-x"));
        assert_eq!(coord.connected_node("node-s").unwrap().leased_turns, 0);
        assert_eq!(
            coord
                .send_drain("node-s", NodeAdminState::Active, None, None)
                .await,
            Err(NodeLeaseError::NoCapacity("node-s".into()))
        );
        // Broadcasts skip the full node instead of waiting.
        tokio::time::timeout(
            Duration::from_millis(500),
            coord.broadcast_nixpkgs_rev(ws_id, "rev".into()),
        )
        .await
        .expect("broadcast must not block");
    }

    #[test]
    fn reported_leases_are_trimmed_deduplicated_and_capped() {
        let many: Vec<RunningLease> = (0..2 + MAX_EXTRA_REPORTED_LEASES + 40)
            .map(|i| RunningLease {
                turn_id: format!(" t{i} "),
                lease_id: format!("l{i}"),
            })
            .chain([
                RunningLease {
                    turn_id: "t0".into(),
                    lease_id: "dup".into(),
                },
                RunningLease {
                    turn_id: String::new(),
                    lease_id: "x".into(),
                },
            ])
            .collect();
        let capped = cap_reported_leases(&many, 2);
        assert_eq!(capped.len(), 2 + MAX_EXTRA_REPORTED_LEASES);
        assert_eq!(capped[0].turn_id, "t0");
        assert_eq!(capped[0].lease_id, "l0");
    }

    #[tokio::test]
    async fn leased_turn_ids_lists_assigned_turns() {
        let coord = NodeLeaseCoordinator::new();
        let ws_id = Uuid::now_v7();
        let chat_id = Uuid::now_v7();
        let _h = coord.register_node(sample_reg("node-l", ws_id)).unwrap();
        assert!(coord.leased_turn_ids().is_empty());
        coord
            .assign_turn("node-l", sample_spec("turn-a", "run-1", ws_id, chat_id), 45)
            .await
            .unwrap();
        assert_eq!(coord.leased_turn_ids(), vec!["turn-a".to_owned()]);
        assert_eq!(coord.leased_run_ids(), vec!["run-1".to_owned()]);
    }

    #[tokio::test]
    async fn tool_call_after_text_sends_reset_across_batches() {
        let coord = NodeLeaseCoordinator::new();
        let ws_id = Uuid::now_v7();
        let chat_id = Uuid::now_v7();
        let hub = Hub::new();
        let mut sub = hub.subscribe().unwrap();
        let _hello = sub.next().await.unwrap();
        let mut handle = coord.register_node(sample_reg("node-s", ws_id)).unwrap();
        let lease_id = coord
            .assign_turn("node-s", sample_spec("turn-s", "run-s", ws_id, chat_id), 45)
            .await
            .unwrap();
        let _assigned = handle.rx.recv().await.unwrap();
        coord
            .handle_lease_accept("node-s", "turn-s", "run-s", &lease_id)
            .unwrap();

        let text = |seq, s: &str| {
            TurnEventItem::new(
                seq,
                RunnerTurnEvent::TextDelta {
                    delta: s.to_owned(),
                },
            )
        };
        let tool = |seq, id: &str| {
            TurnEventItem::new(
                seq,
                RunnerTurnEvent::RunEvent {
                    event_type: "tool_call".into(),
                    payload: json!({"id": id, "tool": "Read"}),
                },
            )
        };
        let data = |frame: String| -> serde_json::Value {
            serde_json::from_str(
                frame
                    .lines()
                    .find_map(|l| l.strip_prefix("data: "))
                    .expect("SSE data line"),
            )
            .unwrap()
        };
        // A tool call before any text: nothing to close.
        coord.handle_turn_events(&hub, "node-s", "turn-s", &lease_id, 1, &[tool(1, "c0")]);
        assert_eq!(data(sub.next().await.unwrap())["type"], "run.event");

        // Text ends one batch; the tool call opening the next batch closes it.
        coord.handle_turn_events(
            &hub,
            "node-s",
            "turn-s",
            &lease_id,
            2,
            &[text(2, "Checking the branch.")],
        );
        assert_eq!(
            coord.live_preview_text(ws_id, chat_id, "turn-s").as_deref(),
            Some("Checking the branch.")
        );
        assert!(
            coord
                .live_preview_text(Uuid::nil(), chat_id, "turn-s")
                .is_none()
        );
        assert!(
            coord
                .live_preview_text(ws_id, Uuid::nil(), "turn-s")
                .is_none()
        );
        assert_eq!(
            data(sub.next().await.unwrap())["delta"],
            "Checking the branch."
        );
        coord.handle_turn_events(
            &hub,
            "node-s",
            "turn-s",
            &lease_id,
            3,
            &[tool(3, "c1"), tool(4, "c2")],
        );
        assert_eq!(
            coord.live_preview_text(ws_id, chat_id, "turn-s").as_deref(),
            Some("")
        );
        let reset = data(sub.next().await.unwrap());
        assert_eq!(reset["type"], "chat.delta");
        assert_eq!(reset["reset"], true);
        assert_eq!(reset["seq"], 3, "it sorts after the text it closes");
        // Only the first of back-to-back tool calls sends one.
        assert_eq!(data(sub.next().await.unwrap())["type"], "run.event");
        assert_eq!(data(sub.next().await.unwrap())["type"], "run.event");
        assert!(
            tokio::time::timeout(Duration::from_millis(30), sub.next())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn blob_read_scope_follows_leases_and_uploads() {
        use vesper_node_proto::AttachmentDigest;

        let coord = NodeLeaseCoordinator::new();
        let ws_id = Uuid::now_v7();
        let chat_id = Uuid::now_v7();
        let _ha = coord.register_node(sample_reg("node-a", ws_id)).unwrap();
        let _hb = coord.register_node(sample_reg("node-b", ws_id)).unwrap();

        let attached = "AB".repeat(32);
        let attached_lower = attached.to_ascii_lowercase();
        let mut spec = sample_spec("turn-a", "run-a", ws_id, chat_id);
        spec.attachment_digests = vec![
            AttachmentDigest {
                sha256: format!(" {attached} "),
                ..AttachmentDigest::default()
            },
            AttachmentDigest {
                sha256: "not-a-digest".into(),
                ..AttachmentDigest::default()
            },
        ];
        let lease_id = coord.assign_turn("node-a", spec, 45).await.unwrap();

        // Attachment digests of the leased spec are readable by the holder only.
        assert!(coord.node_lease_grants_blob("node-a", &attached_lower));
        assert!(coord.node_lease_grants_blob("node-a", &attached));
        assert!(!coord.node_lease_grants_blob("node-b", &attached_lower));
        assert!(!coord.node_lease_grants_blob("node-a", &"cd".repeat(32)));
        assert!(!coord.node_lease_grants_blob("node-a", "not-a-digest"));
        assert_eq!(coord.node_leased_turn_ids("node-a"), vec!["turn-a"]);
        assert!(coord.node_leased_turn_ids("node-b").is_empty());

        // Uploads join the holder's lease scope; a node without leases grants nothing.
        let uploaded = "ef".repeat(32);
        assert_eq!(coord.grant_node_blob("node-b", &uploaded, None), 0);
        assert!(!coord.node_lease_grants_blob("node-b", &uploaded));
        assert_eq!(coord.grant_node_blob("node-a", "bogus", None), 0);
        assert_eq!(coord.grant_node_blob("node-a", &uploaded, Some("run-a")), 1);
        assert!(coord.node_lease_grants_blob("node-a", &uploaded));

        // A run hint narrows the grant to the matching lease.
        coord
            .assign_turn(
                "node-a",
                sample_spec("turn-a2", "run-a2", ws_id, chat_id),
                45,
            )
            .await
            .unwrap();
        let hinted = "12".repeat(32);
        assert_eq!(coord.grant_node_blob("node-a", &hinted, Some("run-a2")), 1);
        let unhinted = "34".repeat(32);
        assert_eq!(coord.grant_node_blob("node-a", &unhinted, Some("other")), 2);

        // Settling the lease drops its grants.
        coord
            .handle_turn_complete(
                None,
                CompleteNodeTurnInput {
                    node_id: "node-a".into(),
                    turn_id: "turn-a".into(),
                    run_id: "run-a".into(),
                    lease_id,
                    session_id: None,
                    exit_code: Some(0),
                    usage: RunnerTurnUsage::default(),
                    final_text: String::new(),
                    checkpoint_branch: None,
                    error: None,
                },
            )
            .unwrap();
        assert!(!coord.node_lease_grants_blob("node-a", &attached_lower));
        assert!(!coord.node_lease_grants_blob("node-a", &uploaded));
        assert!(coord.node_lease_grants_blob("node-a", &hinted));
        assert!(coord.node_lease_grants_blob("node-a", &unhinted));

        // Disconnecting the node drops the rest.
        let _ = coord.unregister_node("node-a");
        assert!(!coord.node_lease_grants_blob("node-a", &hinted));
    }

    #[tokio::test]
    async fn classify_tool_rpc_routes_and_fails_closed_on_disconnect_or_spoof() {
        let coord = Arc::new(NodeLeaseCoordinator::new());
        let ws_id = Uuid::now_v7();
        let mut reg = sample_reg("node-c", ws_id);
        reg.capabilities = vec![
            NODE_FEATURE_TOOL_CLASSIFIER.to_owned(),
            vesper_node_proto::harness_caps::harness_capability("claude-code"),
        ];
        let mut handle = coord.register_node(reg).unwrap();
        assert_eq!(
            coord.pick_tool_classifier_node(ws_id, "run-1", "claude-code"),
            Some("node-c".to_owned())
        );

        let req = ClassifyToolRequest {
            request_id: "req-ok".into(),
            run_id: "run-1".into(),
            harness: "claude-code".into(),
            model: "haiku".into(),
            effort: "low".into(),
            system_prompt: "sys".into(),
            user_prompt: "usr".into(),
            timeout_ms: 2_000,
            credentials: Default::default(),
        };
        let coord_bg = Arc::clone(&coord);
        let task = tokio::spawn(async move {
            coord_bg
                .classify_tool("node-c", req, Duration::from_secs(2))
                .await
                .unwrap()
        });
        let Some(ServerFrame::ClassifyTool(got)) = handle.rx.recv().await else {
            panic!("expected ClassifyTool");
        };
        // Cross-node spoof is rejected.
        assert!(!coord.complete_classify_tool(
            "other-node",
            ClassifyToolResult {
                request_id: got.request_id.clone(),
                ok: true,
                response_text: "spoof".into(),
                model_used: "m".into(),
                error: None,
            }
        ));
        assert!(coord.complete_classify_tool(
            "node-c",
            ClassifyToolResult {
                request_id: got.request_id,
                ok: true,
                response_text: r#"{"decision":"allow","reason":"ok"}"#.into(),
                model_used: "haiku".into(),
                error: None,
            }
        ));
        let res = task.await.unwrap();
        assert!(res.ok);
        assert_eq!(res.model_used, "haiku");

        // Disconnect fails pending call immediately.
        let req2 = ClassifyToolRequest {
            request_id: "req-dc".into(),
            run_id: "run-1".into(),
            harness: "claude-code".into(),
            model: "haiku".into(),
            effort: "low".into(),
            system_prompt: "sys".into(),
            user_prompt: "usr".into(),
            timeout_ms: 5_000,
            credentials: Default::default(),
        };
        let coord_bg = Arc::clone(&coord);
        let task = tokio::spawn(async move {
            coord_bg
                .classify_tool("node-c", req2, Duration::from_secs(5))
                .await
                .unwrap()
        });
        let _ = handle.rx.recv().await.unwrap();
        coord.unregister_node("node-c");
        let dc_res = task.await.unwrap();
        assert!(!dc_res.ok);
        assert!(
            dc_res
                .error
                .as_deref()
                .unwrap_or("")
                .contains("disconnected")
        );
    }
}
