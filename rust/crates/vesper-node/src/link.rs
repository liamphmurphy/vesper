//! Outbound WebSocket Node Link client (`NodeLinkClient`), dynamic AC/battery
//! power probing (`detect_host_power_state`), and `WorkloadRegistry` for Zero-DB
//! Plane 2 compute nodes (`WS /api/v1/runner-nodes/ws`).
//!
//! Handles `NodeHello` / `Welcome` handshake, periodic `Heartbeat` frames,
//! `AssignTurn` task spawning with `CancelTurn` (`CancellationToken`) and
//! `SteerTurn` channels, monotonic `batch_seq` `TurnEvents` buffering and
//! automatic unacked batch replay across WebSocket reconnects, `TurnCheckpoint`
//! and `TurnComplete` settlement, non-blocking mid-turn `TurnJobRequest`
//! execution, `ManageWorkload` lifecycle supervision via [`WorkloadRegistry`],
//! `DrainNode` graceful eviction, and multiplexed reverse loopback TCP tunnels
//! (`TunnelOpen`, binary `TunnelDataHeader`, and `TunnelClose`).

use std::collections::{BTreeMap, VecDeque};
use std::net::IpAddr;
#[cfg(any(target_os = "linux", test))]
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use bytes::Bytes;
use chrono::Utc;
use futures_util::{SinkExt as _, StreamExt as _};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_util::sync::CancellationToken;
use url::Url;
use vesper_node_proto::{
    ClassifyToolRequest, ClassifyToolResult, ClientFrame, DEFAULT_NODE_HEARTBEAT_INTERVAL_SECS,
    ISOLATION_MICROVM, NODE_CLOSE_SUPERSEDED, NODE_FEATURE_REFRESHED_LOGINS,
    NODE_FEATURE_REFRESHED_LOGINS_ACK, NODE_FEATURE_TOOL_CLASSIFIER,
    NODE_FEATURE_TURN_COMPLETE_ACK, NodeAdminState, NodeDiskStats, NodeJobEvent, NodeJobRequest,
    NodeJobResult, NodePowerState, NodeResourceStats, NodeSandboxKind, PreparedTurnSpec,
    RUNNER_NODE_PROTOCOL_VERSION, RUNNER_NODE_WS_PATH, RefreshedLogin, RefreshedLoginOutcome,
    RefreshedLoginStatus, RunningLease, ServerFrame, TunnelClose, TunnelDataHeader, TunnelOpen,
    TurnEventItem, TurnJobEvent, TurnJobKind, TurnJobRequest, TurnJobResult, WorkloadAction,
    WorkloadSpec, WorkloadState, isolation_class, normalize_isolation,
};
use vesper_node_proto::{RunnerTurnEvent, RunnerTurnUsage};

use crate::enroll::{default_node_backends, detect_hostname, validate_node_token};
use crate::error::NodeError;
pub use crate::executor::{
    BoxTurnFuture, NodeSandboxMode, ProcessTurnExecutor, ProcessTurnExecutorConfig,
    TurnExecutionContext, TurnExecutor, TurnSettlement,
};
use crate::jobs::{NodeConfigHandler, NodeJobContext, NodeJobRegistry, WorkloadHandler};

/// The error a server `Close` frame ends the session with: fatal
/// [`NodeError::Superseded`] for [`NODE_CLOSE_SUPERSEDED`], otherwise a
/// reconnectable [`NodeError::WebSocket`] naming the code and reason.
fn close_frame_error(frame: Option<&CloseFrame>) -> NodeError {
    let Some(frame) = frame else {
        return NodeError::WebSocket("server closed WebSocket".into());
    };
    let code = u16::from(frame.code);
    let reason = frame.reason.as_str();
    if code == NODE_CLOSE_SUPERSEDED {
        return NodeError::Superseded(if reason.is_empty() {
            "another session of this node connected".to_owned()
        } else {
            reason.to_owned()
        });
    }
    if reason.is_empty() {
        NodeError::WebSocket(format!("server closed WebSocket ({code})"))
    } else {
        NodeError::WebSocket(format!("server closed WebSocket ({code}: {reason})"))
    }
}

/// Parses Linux `/sys/class/power_supply` directory entries into [`NodePowerState`].
#[cfg(any(target_os = "linux", test))]
#[must_use]
pub(crate) fn probe_sysfs_power_supply(power_supply_dir: &Path) -> NodePowerState {
    let Ok(entries) = std::fs::read_dir(power_supply_dir) else {
        return NodePowerState::Unknown;
    };

    let mut saw_mains_online = false;
    let mut saw_mains_offline = false;
    let mut saw_battery_discharging = false;
    let mut saw_battery_plugged = false;

    for entry in entries.flatten() {
        let dir = entry.path();
        let Ok(supply_type_raw) = std::fs::read_to_string(dir.join("type")) else {
            continue;
        };
        let supply_type = supply_type_raw.trim();
        if supply_type.eq_ignore_ascii_case("Mains") {
            if let Ok(online_raw) = std::fs::read_to_string(dir.join("online")) {
                match online_raw.trim() {
                    "1" => saw_mains_online = true,
                    "0" => saw_mains_offline = true,
                    _ => {}
                }
            }
        } else if supply_type.eq_ignore_ascii_case("Battery")
            && let Ok(status_raw) = std::fs::read_to_string(dir.join("status"))
        {
            let status = status_raw.trim();
            if status.eq_ignore_ascii_case("Discharging") {
                saw_battery_discharging = true;
            } else if status.eq_ignore_ascii_case("Charging")
                || status.eq_ignore_ascii_case("Full")
                || status.eq_ignore_ascii_case("Not charging")
            {
                saw_battery_plugged = true;
            }
        }
    }

    if saw_mains_online {
        NodePowerState::Ac
    } else if saw_battery_discharging || saw_mains_offline {
        NodePowerState::Battery
    } else if saw_battery_plugged {
        NodePowerState::Ac
    } else {
        NodePowerState::Unknown
    }
}

/// Parses `pmset -g batt` stdout on macOS into [`NodePowerState`].
#[must_use]
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(crate) fn parse_pmset_batt_output(output: &str) -> NodePowerState {
    if output.contains("Battery Power") {
        NodePowerState::Battery
    } else if output.contains("AC Power") {
        NodePowerState::Ac
    } else {
        NodePowerState::Unknown
    }
}

/// Dynamically probes the host's current AC/battery power state.
///
/// Checks `RUNNER_POWER_STATE` (`"ac"` / `"battery"` / `"unknown"`) first, then
/// inspects `/sys/class/power_supply` on Linux or `pmset -g batt` on macOS,
/// falling back to [`NodePowerState::Unknown`].
#[must_use]
pub fn detect_host_power_state() -> NodePowerState {
    if let Ok(raw) = std::env::var("RUNNER_POWER_STATE") {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ac" => return NodePowerState::Ac,
            "battery" => return NodePowerState::Battery,
            "unknown" => return NodePowerState::Unknown,
            _ => {}
        }
    }

    #[cfg(target_os = "linux")]
    {
        probe_sysfs_power_supply(Path::new("/sys/class/power_supply"))
    }

    #[cfg(target_os = "macos")]
    {
        match std::process::Command::new("pmset")
            .args(["-g", "batt"])
            .output()
        {
            Ok(out) if out.status.success() => {
                let txt = String::from_utf8_lossy(&out.stdout);
                parse_pmset_batt_output(&txt)
            }
            _ => NodePowerState::Unknown,
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        NodePowerState::Unknown
    }
}

/// Tracked runtime record for a managed auxiliary workload inside [`WorkloadRegistry`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkloadEntry {
    pub spec: WorkloadSpec,
    pub state: WorkloadState,
    pub endpoints: BTreeMap<String, String>,
    pub message: Option<String>,
}

impl WorkloadEntry {
    #[must_use]
    pub fn to_status_frame(&self) -> ClientFrame {
        ClientFrame::WorkloadStatus {
            workload_id: self.spec.workload_id.clone(),
            kind: self.spec.kind,
            state: self.state,
            endpoints: self.endpoints.clone(),
            message: self.message.clone(),
        }
    }
}

#[derive(Debug, Default)]
struct WorkloadRegistryInner {
    entries: BTreeMap<String, WorkloadEntry>,
    registered_endpoints: BTreeMap<String, BTreeMap<String, String>>,
}

/// Thread-safe registry tracking active auxiliary workloads, lifecycle states,
/// and exposed loopback endpoints on a compute node.
#[derive(Debug, Clone, Default)]
pub struct WorkloadRegistry {
    inner: Arc<RwLock<WorkloadRegistryInner>>,
}

impl WorkloadRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers or updates a named endpoint (e.g. `"http"` -> `"127.0.0.1:8080"` or
    /// `"8080"` -> `"127.0.0.1:8080"`) for `workload_id`.
    ///
    /// If `workload_id` is already managed in the registry, updates its endpoints
    /// in place and returns its updated [`ClientFrame::WorkloadStatus`]. If called
    /// before `ManageWorkload(Start)` arrives, retains the endpoint mapping so it is
    /// included when the workload starts.
    pub fn register_workload_endpoint(
        &self,
        workload_id: &str,
        name: impl Into<String>,
        endpoint: impl Into<String>,
    ) -> Option<ClientFrame> {
        let id = workload_id.trim();
        if id.is_empty() {
            return None;
        }
        let endpoint_name = name.into();
        let endpoint_val = endpoint.into();

        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        guard
            .registered_endpoints
            .entry(id.to_string())
            .or_default()
            .insert(endpoint_name.clone(), endpoint_val.clone());

        if let Some(entry) = guard.entries.get_mut(id) {
            entry.endpoints.insert(endpoint_name, endpoint_val);
            return Some(entry.to_status_frame());
        }
        None
    }

    /// Records what a [`WorkloadHandler`] actually did for `spec`, so tunnels and status
    /// queries follow the real state rather than the requested action.
    pub fn record_workload_status(
        &self,
        spec: WorkloadSpec,
        state: WorkloadState,
        endpoints: BTreeMap<String, String>,
        message: Option<String>,
    ) {
        let id = spec.workload_id.trim().to_string();
        if id.is_empty() {
            return;
        }
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if state == WorkloadState::Stopped {
            guard.registered_endpoints.remove(&id);
        }
        guard.entries.insert(
            id,
            WorkloadEntry {
                spec,
                state,
                endpoints,
                message,
            },
        );
    }

    /// Applies a [`WorkloadAction`] (`Start`, `Restart`, or `Stop`) for `spec`
    /// and returns the resulting [`ClientFrame::WorkloadStatus`].
    pub fn handle_manage_workload(
        &self,
        action: WorkloadAction,
        spec: WorkloadSpec,
    ) -> ClientFrame {
        let id = spec.workload_id.trim().to_string();
        if id.is_empty() {
            return ClientFrame::WorkloadStatus {
                workload_id: spec.workload_id,
                kind: spec.kind,
                state: WorkloadState::Failed,
                endpoints: BTreeMap::new(),
                message: Some("workload_id must not be empty".to_string()),
            };
        }

        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        match action {
            WorkloadAction::Start | WorkloadAction::Restart => {
                // Nothing here launches workloads (a node with a handler never reaches this),
                // so claiming Running would be a lie the control plane then records.
                let entry = WorkloadEntry {
                    spec,
                    state: WorkloadState::Failed,
                    endpoints: BTreeMap::new(),
                    message: Some("no workload handler on this node".to_string()),
                };
                let frame = entry.to_status_frame();
                guard.entries.insert(id, entry);
                frame
            }
            WorkloadAction::Stop => {
                guard.registered_endpoints.remove(&id);
                let entry = WorkloadEntry {
                    spec,
                    state: WorkloadState::Stopped,
                    endpoints: BTreeMap::new(),
                    message: Some("workload stopped".to_string()),
                };
                let frame = entry.to_status_frame();
                guard.entries.insert(id, entry);
                frame
            }
        }
    }

    /// Returns a snapshot of `workload_id` if present in the registry.
    #[must_use]
    pub fn get(&self, workload_id: &str) -> Option<WorkloadEntry> {
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        guard.entries.get(workload_id.trim()).cloned()
    }

    /// Lists all workloads currently in `Starting` or `Running` state.
    #[must_use]
    pub fn list_active(&self) -> Vec<WorkloadEntry> {
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        guard
            .entries
            .values()
            .filter(|e| matches!(e.state, WorkloadState::Starting | WorkloadState::Running))
            .cloned()
            .collect()
    }
}

/// Encodes a [`TunnelDataHeader`] and binary payload slice into a single WebSocket
/// binary frame (`[4-byte big-endian header JSON length][UTF-8 header JSON][payload]`).
pub fn encode_tunnel_binary_frame(
    header: &TunnelDataHeader,
    payload: &[u8],
) -> Result<Vec<u8>, NodeError> {
    let expected_len = usize::try_from(header.byte_len).unwrap_or(usize::MAX);
    if payload.len() != expected_len {
        return Err(NodeError::InvalidInput(format!(
            "TunnelDataHeader byte_len ({}) does not match payload length ({})",
            header.byte_len,
            payload.len()
        )));
    }
    let hdr_json = serde_json::to_vec(header)?;
    let hdr_len = u32::try_from(hdr_json.len())
        .map_err(|_| NodeError::InvalidInput("TunnelDataHeader JSON exceeds u32".into()))?;
    let mut frame = Vec::with_capacity(4 + hdr_json.len() + payload.len());
    frame.extend_from_slice(&hdr_len.to_be_bytes());
    frame.extend_from_slice(&hdr_json);
    frame.extend_from_slice(payload);
    Ok(frame)
}

/// Decodes a WebSocket binary tunnel frame produced by either 4-byte big-endian
/// length-prefixed JSON (`[u32_be][TunnelDataHeader JSON][payload]`) or
/// newline-delimited JSON (`[TunnelDataHeader JSON]\n[payload]`).
pub fn decode_tunnel_binary_frame(raw: &[u8]) -> Result<(TunnelDataHeader, Bytes), NodeError> {
    if raw.is_empty() {
        return Err(NodeError::Protocol("empty binary tunnel frame".into()));
    }
    let (hdr_slice, payload_slice) = if raw.first() == Some(&b'{') {
        let nl = raw.iter().position(|&b| b == b'\n').ok_or_else(|| {
            NodeError::Protocol("missing newline after TunnelDataHeader JSON".into())
        })?;
        (&raw[..nl], &raw[nl + 1..])
    } else {
        if raw.len() < 4 {
            return Err(NodeError::Protocol(
                "binary tunnel frame shorter than 4-byte length prefix".into(),
            ));
        }
        let hdr_len = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize;
        let payload_start = 4usize
            .checked_add(hdr_len)
            .ok_or_else(|| NodeError::Protocol("TunnelDataHeader length overflow".into()))?;
        if raw.len() < payload_start {
            return Err(NodeError::Protocol(
                "binary tunnel frame truncated inside TunnelDataHeader".into(),
            ));
        }
        (&raw[4..payload_start], &raw[payload_start..])
    };

    let header: TunnelDataHeader = serde_json::from_slice(hdr_slice)?;
    let expected_len = usize::try_from(header.byte_len).unwrap_or(usize::MAX);
    if payload_slice.len() != expected_len {
        return Err(NodeError::Protocol(format!(
            "binary tunnel payload length mismatch: header byte_len={} vs actual={}",
            header.byte_len,
            payload_slice.len()
        )));
    }
    Ok((header, Bytes::copy_from_slice(payload_slice)))
}

/// Returns `true` strictly when `host` resolves syntactically to a local loopback
/// address (`127.0.0.0/8`, `::1`, `[::1]`, or `localhost`), blocking SSRF to
/// link-local metadata services or LAN addresses.
#[must_use]
pub fn is_loopback_target_host(host: &str) -> bool {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    trimmed.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Converts an HTTP(S) or WS(S) control-plane base URL into the canonical
/// `ws(s)://.../api/v1/runner-nodes/ws` endpoint URL.
pub fn build_node_ws_url(server_url: &str) -> Result<Url, NodeError> {
    let trimmed = server_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(NodeError::InvalidInput(
            "server_url must not be empty".into(),
        ));
    }
    let mut parsed = Url::parse(trimmed)?;
    let ws_scheme = match parsed.scheme() {
        "http" | "ws" => "ws",
        "https" | "wss" => "wss",
        other => {
            return Err(NodeError::InvalidInput(format!(
                "unsupported server_url scheme {other:?} (expected http, https, ws, or wss)"
            )));
        }
    };
    parsed
        .set_scheme(ws_scheme)
        .map_err(|()| NodeError::InvalidInput("failed to set WebSocket URL scheme".into()))?;

    let base_path = parsed.path().trim_end_matches('/');
    if base_path.ends_with(RUNNER_NODE_WS_PATH) {
        return Ok(parsed);
    }
    let joined_path = format!("{base_path}{RUNNER_NODE_WS_PATH}");
    parsed.set_path(&joined_path);
    Ok(parsed)
}

/// Why a node running `node_isolation` must refuse a turn that asks for
/// `spec_isolation` (`None` when they match). Empty means microvm. A host
/// node runs both `host` and `contained` turns (the executor picks the
/// sandbox per turn from the spec).
#[must_use]
pub fn isolation_mismatch(node_isolation: &str, spec_isolation: &str) -> Option<String> {
    let have = isolation_class(node_isolation);
    let want = isolation_class(spec_isolation);
    (have != want).then(|| {
        format!(
            "isolation mismatch: this node runs {have} turns; the turn needs {}",
            normalize_isolation(spec_isolation)
        )
    })
}

/// Configuration for [`NodeLinkClient`].
#[derive(Debug, Clone)]
pub struct NodeLinkConfig {
    pub server_url: String,
    pub node_token: String,
    pub node_id: String,
    pub name: String,
    pub hostname: String,
    pub os: String,
    pub arch: String,
    pub backends: Vec<String>,
    pub capabilities: Vec<String>,
    pub slot_limit: u32,
    pub power_state: NodePowerState,
    pub ac_only: bool,
    pub tailscale_addrs: Vec<String>,
    pub disk_stats: NodeDiskStats,
    pub sandbox_kind: NodeSandboxKind,
    pub resources: NodeResourceStats,
    /// When `true`, refresh `resources` on every heartbeat via
    /// [`crate::collect_host_resources`].
    pub auto_refresh_resources: bool,
    pub version: String,
    pub reconnect_delay: Duration,
    pub max_reconnect_delay: Duration,
    pub heartbeat_override: Option<Duration>,
    pub pinned_chat_id: Option<String>,
    /// Isolation this node runs turns in: `ISOLATION_MICROVM` (sandboxed) or
    /// `ISOLATION_HOST` (on the machine: `host` and `contained` turns).
    /// Turns of the other class are rejected.
    pub isolation: String,
}

impl NodeLinkConfig {
    #[must_use]
    pub fn new(
        server_url: impl Into<String>,
        node_token: impl Into<String>,
        node_id: impl Into<String>,
    ) -> Self {
        let hostname = detect_hostname();
        let id = node_id.into();
        Self {
            server_url: server_url.into(),
            node_token: node_token.into(),
            name: id.clone(),
            node_id: id,
            hostname,
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            backends: default_node_backends(),
            capabilities: Vec::new(),
            slot_limit: 4,
            power_state: NodePowerState::Unknown,
            ac_only: false,
            tailscale_addrs: Vec::new(),
            disk_stats: NodeDiskStats::default(),
            sandbox_kind: NodeSandboxKind::Unknown,
            resources: NodeResourceStats::default(),
            auto_refresh_resources: false,
            version: env!("CARGO_PKG_VERSION").to_string(),
            reconnect_delay: Duration::from_millis(200),
            max_reconnect_delay: Duration::from_secs(5),
            heartbeat_override: None,
            pinned_chat_id: None,
            isolation: ISOLATION_MICROVM.to_string(),
        }
    }

    #[must_use]
    pub fn with_pinned_chat_id(mut self, chat_id: impl Into<String>) -> Self {
        let trimmed = chat_id.into().trim().to_owned();
        self.pinned_chat_id = (!trimmed.is_empty()).then_some(trimmed);
        self
    }

    #[must_use]
    pub fn with_slot_limit(mut self, slot_limit: u32) -> Self {
        self.slot_limit = slot_limit;
        self
    }

    #[must_use]
    pub fn with_reconnect_delay(mut self, initial: Duration, max: Duration) -> Self {
        self.reconnect_delay = initial;
        self.max_reconnect_delay = max.max(initial);
        self
    }

    #[must_use]
    pub fn with_heartbeat_override(mut self, interval: Duration) -> Self {
        self.heartbeat_override = Some(interval);
        self
    }
}

struct ActiveTurnHandle {
    lease_id: String,
    cancel: CancellationToken,
    /// Cancelled with the turn and also when it ends normally: in-turn
    /// subagents never outlive their parent turn.
    subagents_cancel: CancellationToken,
    steer_tx: mpsc::UnboundedSender<String>,
}

/// Most unacknowledged `TurnEvents` batches kept per turn; past it the
/// oldest are dropped so a server that never acks cannot grow memory forever.
const MAX_UNACKED_BATCHES_PER_TURN: usize = 2048;
/// A batch the server keeps rejecting is retired after this many rejections.
const MAX_BATCH_REJECTIONS: u32 = 5;
/// Most turns whose completion may wait for a `TurnCompleteAck` at once.
const MAX_UNACKED_COMPLETIONS: usize = 256;

struct TurnBatchBuffer {
    next_batch_seq: u64,
    next_item_seq: u64,
    completed: bool,
    unacked_batches: BTreeMap<u64, ClientFrame>,
    /// Rejections seen per unacked batch.
    rejections: BTreeMap<u64, u32>,
    /// Rejected batches to resend on the next heartbeat tick.
    resend: std::collections::BTreeSet<u64>,
}

impl TurnBatchBuffer {
    fn new() -> Self {
        Self {
            next_batch_seq: 1,
            next_item_seq: 1,
            completed: false,
            unacked_batches: BTreeMap::new(),
            rejections: BTreeMap::new(),
            resend: std::collections::BTreeSet::new(),
        }
    }

    fn retire(&mut self, batch_seq: u64) {
        self.unacked_batches.remove(&batch_seq);
        self.rejections.remove(&batch_seq);
        self.resend.remove(&batch_seq);
    }

    /// Points every buffered batch at `lease_id` (the server re-assigned the
    /// turn under a new lease).
    fn relabel(&mut self, lease_id: &str) {
        for frame in self.unacked_batches.values_mut() {
            if let ClientFrame::TurnEvents { lease_id: l, .. } = frame {
                lease_id.clone_into(l);
            }
        }
    }

    fn record_events(
        &mut self,
        turn_id: &str,
        lease_id: &str,
        events: Vec<RunnerTurnEvent>,
    ) -> Option<ClientFrame> {
        if events.is_empty() {
            return None;
        }
        let batch_seq = self.next_batch_seq;
        self.next_batch_seq = self.next_batch_seq.saturating_add(1);
        let now_iso = Utc::now().to_rfc3339();
        let mut items = Vec::with_capacity(events.len());
        for ev in events {
            let seq = self.next_item_seq;
            self.next_item_seq = self.next_item_seq.saturating_add(1);
            items.push(TurnEventItem {
                seq,
                timestamp: Some(now_iso.clone()),
                event: ev,
            });
        }
        let frame = ClientFrame::TurnEvents {
            turn_id: turn_id.to_string(),
            lease_id: lease_id.to_string(),
            batch_seq,
            items,
        };
        self.unacked_batches.insert(batch_seq, frame.clone());
        while self.unacked_batches.len() > MAX_UNACKED_BATCHES_PER_TURN {
            if let Some((&oldest, _)) = self.unacked_batches.first_key_value() {
                tracing::warn!(
                    turn_id,
                    batch_seq = oldest,
                    "dropping unacked turn event batch"
                );
                self.retire(oldest);
            }
        }
        Some(frame)
    }

    /// Applies a `TurnEventsAck`. A rejected batch is retired when its lease
    /// is no longer the turn's (`lease_live` false), or after
    /// [`MAX_BATCH_REJECTIONS`]; otherwise it is resent on the next heartbeat
    /// (the server could not store it, or has not re-adopted the lease yet).
    fn ack(&mut self, batch_seq: u64, accepted: bool, lease_live: impl Fn(&str) -> bool) {
        if accepted {
            self.retire(batch_seq);
            return;
        }
        let Some(ClientFrame::TurnEvents { lease_id, .. }) = self.unacked_batches.get(&batch_seq)
        else {
            return;
        };
        if !lease_live(lease_id) {
            self.retire(batch_seq);
            return;
        }
        let count = self.rejections.entry(batch_seq).or_insert(0);
        *count += 1;
        if *count >= MAX_BATCH_REJECTIONS {
            tracing::warn!(
                batch_seq,
                "server keeps rejecting a turn event batch; dropping it"
            );
            self.retire(batch_seq);
        } else {
            self.resend.insert(batch_seq);
        }
    }

    fn take_resends(&mut self) -> Vec<ClientFrame> {
        let seqs = std::mem::take(&mut self.resend);
        seqs.iter()
            .filter_map(|seq| self.unacked_batches.get(seq).cloned())
            .collect()
    }

    fn can_retire(&self) -> bool {
        self.completed && self.unacked_batches.is_empty()
    }
}

/// Frames buffered per tunnel between the link loop and the tunnel's TCP writer.
const TUNNEL_INBOUND_CAPACITY: usize = 256;
/// Unsent `TunnelBinary` chunks a single tunnel's TCP reader may have queued towards the link.
const TUNNEL_OUTBOUND_CHUNKS: usize = 64;

struct ActiveTunnelHandle {
    inbound_tx: mpsc::Sender<(TunnelDataHeader, Bytes)>,
    cancel: CancellationToken,
}

struct ActiveNodeJobHandle {
    cancel: CancellationToken,
    input_tx: mpsc::UnboundedSender<serde_json::Value>,
}

enum InternalMsg {
    Embedded(vesper_node_proto::EmbeddedTurnRequest),
    TurnEvent {
        turn_id: String,
        lease_id: String,
        event: RunnerTurnEvent,
    },
    TurnSettled {
        turn_id: String,
        run_id: String,
        lease_id: String,
        result: Result<TurnSettlement, NodeError>,
    },
    JobEvent(TurnJobEvent),
    JobResult(TurnJobResult),
    NodeJobEvent(NodeJobEvent),
    NodeJobResult(NodeJobResult),
    ClassifyToolResult(ClassifyToolResult),
    WorkloadStatus(ClientFrame),
    TunnelText(ClientFrame),
    /// A tunnel data frame; the permit (if any) is released once the frame is written to the
    /// WebSocket, bounding how much a single tunnel can queue.
    TunnelBinary(Vec<u8>, Option<tokio::sync::OwnedSemaphorePermit>),
    TunnelClosed {
        tunnel_id: String,
    },
}

tokio::task_local! {
    static TURN_LINK: mpsc::UnboundedSender<InternalMsg>;
}

/// Send only on the link that assigned this turn or job.
pub fn request_embedded_service(request: vesper_node_proto::EmbeddedTurnRequest) -> bool {
    TURN_LINK
        .try_with(|tx| tx.send(InternalMsg::Embedded(request)).is_ok())
        .unwrap_or(false)
}

/// A turn's settlement frames (`TurnCheckpoint` + `TurnComplete`) kept until
/// the server acknowledges them with `TurnCompleteAck`.
struct UnackedCompletion {
    lease_id: String,
    frames: Vec<ClientFrame>,
    /// When the frames were last sent, for the periodic resend.
    last_sent: std::time::Instant,
}

/// How long an unacknowledged settlement waits before it is resent within
/// the same session (the server keeps the lease and waits for a resend when
/// it couldn't persist the completion).
const COMPLETION_RESEND_AFTER: Duration = Duration::from_secs(15);

/// How long a shutdown waits for the executor to read back its VMs' logins
/// before the link's last send. Inside the Mac app's grace period for a
/// runner (`ContributedRunnerSupervisor`), with room left to stop the VMs.
const SHUTDOWN_LOGIN_COLLECT_BUDGET: Duration = Duration::from_secs(5);

struct SessionState {
    preparation: Option<tokio::task::JoinHandle<()>>,
    pending_preparation: Option<Box<PreparedTurnSpec>>,
    active_turns: BTreeMap<String, ActiveTurnHandle>,
    active_turn_jobs: std::collections::BTreeSet<String>,
    active_node_jobs: BTreeMap<String, ActiveNodeJobHandle>,
    turn_buffers: BTreeMap<String, TurnBatchBuffer>,
    pending_settlements: VecDeque<ClientFrame>,
    /// Whether the current server advertised [`NODE_FEATURE_TURN_COMPLETE_ACK`].
    server_acks_completions: bool,
    /// The current server's workspace, when it advertised
    /// [`NODE_FEATURE_REFRESHED_LOGINS`]: rotated logins go to it every
    /// heartbeat instead of waiting for a settled turn.
    login_workspace: Option<String>,
    /// Whether the current server advertised
    /// [`NODE_FEATURE_REFRESHED_LOGINS_ACK`].
    server_acks_logins: bool,
    next_login_seq: u64,
    /// Rotated logins sent in a numbered `RefreshedLogins` whose outcome
    /// hasn't arrived. Handed back to the executor when the session ends, so
    /// the next connection sends them again.
    unacked_logins: BTreeMap<u64, Vec<RefreshedLogin>>,
    unacked_completions: BTreeMap<String, UnackedCompletion>,
    admin_state: NodeAdminState,
    /// True until the first `Welcome` of this process completes.
    fresh_boot: bool,
    drained_tx: watch::Sender<bool>,
    active_slots_tx: watch::Sender<u32>,
}

impl SessionState {
    fn new(drained_tx: watch::Sender<bool>, active_slots_tx: watch::Sender<u32>) -> Self {
        Self {
            preparation: None,
            pending_preparation: None,
            active_turns: BTreeMap::new(),
            active_turn_jobs: std::collections::BTreeSet::new(),
            active_node_jobs: BTreeMap::new(),
            turn_buffers: BTreeMap::new(),
            pending_settlements: VecDeque::new(),
            server_acks_completions: false,
            login_workspace: None,
            server_acks_logins: false,
            next_login_seq: 0,
            unacked_logins: BTreeMap::new(),
            unacked_completions: BTreeMap::new(),
            admin_state: NodeAdminState::Active,
            fresh_boot: true,
            drained_tx,
            active_slots_tx,
        }
    }

    async fn stop_preparation(&mut self) {
        self.pending_preparation = None;
        if let Some(task) = self.preparation.take() {
            task.abort();
            let _ = task.await;
        }
    }

    /// True once a draining node has finished every turn, mid/post-turn job,
    /// and node job, flushed its pending settlements, and received
    /// `TurnCompleteAck` for every settled turn (when supported by the server).
    fn is_drained(&self) -> bool {
        self.admin_state == NodeAdminState::Draining
            && self.active_turns.is_empty()
            && self.active_turn_jobs.is_empty()
            && self.active_node_jobs.is_empty()
            && self.pending_settlements.is_empty()
            && (!self.server_acks_completions || self.unacked_completions.is_empty())
    }

    fn sync_gauges(&self) {
        let slots = u32::try_from(self.active_turns.len()).unwrap_or(u32::MAX);
        let _ = self.active_slots_tx.send(slots);
        let drained = self.is_drained();
        self.drained_tx.send_if_modified(|cur| {
            if *cur == drained {
                false
            } else {
                *cur = drained;
                true
            }
        });
    }

    /// Follows the server's admin state both ways: a node set back to active
    /// after a drain must take turns again on this same session.
    fn set_admin_state(&mut self, admin_state: NodeAdminState) {
        self.admin_state = admin_state;
        self.sync_gauges();
    }

    /// The lease id the server currently knows `turn_id` by (it changes when
    /// the server re-assigns a running turn), falling back to `fallback`.
    fn current_lease_id(&self, turn_id: &str, fallback: &str) -> String {
        self.active_turns
            .get(turn_id)
            .map_or_else(|| fallback.to_string(), |t| t.lease_id.clone())
    }

    /// Leases this node still holds: running turns plus settled turns whose
    /// completion the server has not acknowledged yet.
    fn running_leases(&self) -> Vec<RunningLease> {
        let mut out: Vec<RunningLease> = self
            .active_turns
            .iter()
            .map(|(turn_id, h)| RunningLease {
                turn_id: turn_id.clone(),
                lease_id: h.lease_id.clone(),
            })
            .collect();
        out.extend(
            self.unacked_completions
                .iter()
                .filter(|(turn_id, _)| !self.active_turns.contains_key(*turn_id))
                .map(|(turn_id, c)| RunningLease {
                    turn_id: turn_id.clone(),
                    lease_id: c.lease_id.clone(),
                }),
        );
        out
    }

    fn enqueue_turn_event(
        &mut self,
        turn_id: &str,
        lease_id: &str,
        event: RunnerTurnEvent,
    ) -> Option<ClientFrame> {
        let lease_id = self.current_lease_id(turn_id, lease_id);
        let buf = self
            .turn_buffers
            .entry(turn_id.to_string())
            .or_insert_with(TurnBatchBuffer::new);
        buf.record_events(turn_id, &lease_id, vec![event])
    }

    fn handle_turn_events_ack(&mut self, turn_id: &str, batch_seq: u64, accepted: bool) {
        let live: Vec<String> = [
            self.active_turns.get(turn_id).map(|t| t.lease_id.clone()),
            self.unacked_completions
                .get(turn_id)
                .map(|c| c.lease_id.clone()),
        ]
        .into_iter()
        .flatten()
        .collect();
        if let Some(buf) = self.turn_buffers.get_mut(turn_id) {
            buf.ack(batch_seq, accepted, |l| live.iter().any(|x| x == l));
            if buf.can_retire() {
                self.turn_buffers.remove(turn_id);
            }
        }
    }

    /// Batches the server rejected since the last tick, to resend.
    fn take_batch_resends(&mut self) -> Vec<ClientFrame> {
        self.turn_buffers
            .values_mut()
            .flat_map(TurnBatchBuffer::take_resends)
            .collect()
    }

    /// Settlement frames still waiting for a `TurnCompleteAck`, in turn order.
    fn unacked_completion_frames(&self) -> Vec<ClientFrame> {
        self.unacked_completions
            .values()
            .flat_map(|c| c.frames.iter().cloned())
            .collect()
    }

    /// Settlement frames unacknowledged for [`COMPLETION_RESEND_AFTER`],
    /// marked as sent again now.
    fn take_due_completion_resends(&mut self, now: std::time::Instant) -> Vec<ClientFrame> {
        if !self.server_acks_completions {
            return Vec::new();
        }
        let mut out = Vec::new();
        for c in self.unacked_completions.values_mut() {
            if now.duration_since(c.last_sent) >= COMPLETION_RESEND_AFTER {
                c.last_sent = now;
                out.extend(c.frames.iter().cloned());
            }
        }
        out
    }

    /// Holds a sent settlement frame for re-delivery until acknowledged.
    fn hold_for_ack(&mut self, frame: &ClientFrame) {
        let (turn_id, lease_id) = match frame {
            ClientFrame::TurnCheckpoint {
                turn_id, lease_id, ..
            }
            | ClientFrame::TurnComplete {
                turn_id, lease_id, ..
            } => (turn_id, lease_id),
            _ => return,
        };
        let entry = self
            .unacked_completions
            .entry(turn_id.clone())
            .or_insert_with(|| UnackedCompletion {
                lease_id: lease_id.clone(),
                frames: Vec::new(),
                last_sent: std::time::Instant::now(),
            });
        if entry.lease_id != *lease_id {
            entry.lease_id.clone_from(lease_id);
            entry.frames.clear();
        }
        if !entry.frames.contains(frame) {
            entry.frames.push(frame.clone());
        }
        while self.unacked_completions.len() > MAX_UNACKED_COMPLETIONS {
            if let Some(oldest) = self.unacked_completions.keys().next().cloned() {
                tracing::warn!(turn_id = %oldest, "dropping unacknowledged turn completion");
                self.unacked_completions.remove(&oldest);
            }
        }
    }

    fn enqueue_turn_settlement(
        &mut self,
        turn_id: String,
        run_id: String,
        lease_id: String,
        result: Result<TurnSettlement, NodeError>,
    ) {
        let lease_id = self.current_lease_id(&turn_id, &lease_id);
        if let Some(turn) = self.active_turns.remove(&turn_id) {
            turn.subagents_cancel.cancel();
        }
        if let Some(buf) = self.turn_buffers.get_mut(&turn_id) {
            buf.completed = true;
            if buf.can_retire() {
                self.turn_buffers.remove(&turn_id);
            }
        }

        let settlement = match result {
            Ok(s) => s,
            Err(NodeError::Cancelled) => TurnSettlement {
                session_id: None,
                exit_code: Some(130),
                usage: RunnerTurnUsage::default(),
                final_text: String::new(),
                checkpoint_branch: None,
                commit_sha: None,
                checkpoint_error: None,
                error: Some("cancelled".to_string()),
                refreshed_logins: Vec::new(),
            },
            Err(err) => TurnSettlement {
                session_id: None,
                exit_code: Some(1),
                usage: RunnerTurnUsage::default(),
                final_text: String::new(),
                checkpoint_branch: None,
                commit_sha: None,
                checkpoint_error: None,
                error: Some(err.to_string()),
                refreshed_logins: Vec::new(),
            },
        };

        if settlement.commit_sha.is_some() || settlement.checkpoint_error.is_some() {
            self.pending_settlements
                .push_back(ClientFrame::TurnCheckpoint {
                    turn_id: turn_id.clone(),
                    run_id: run_id.clone(),
                    lease_id: lease_id.clone(),
                    checkpoint_branch: settlement.checkpoint_branch.clone(),
                    commit_sha: settlement.commit_sha,
                    error: settlement.checkpoint_error,
                });
        }
        self.pending_settlements
            .push_back(ClientFrame::TurnComplete {
                turn_id,
                run_id,
                lease_id,
                session_id: settlement.session_id,
                exit_code: settlement.exit_code,
                usage: settlement.usage,
                final_text: settlement.final_text,
                checkpoint_branch: settlement.checkpoint_branch,
                error: settlement.error,
                refreshed_logins: settlement.refreshed_logins,
            });

        self.sync_gauges();
    }
}

/// Concurrent sidecar tool classification calls permitted on one node,
/// independent of turn `slot_limit` so a blocked turn never deadlocks.
pub const MAX_CONCURRENT_CLASSIFIER_CALLS: usize = 4;

/// Outbound WebSocket Node Link client connecting Plane 2 compute runners to Plane 1.
pub struct NodeLinkClient {
    config: NodeLinkConfig,
    ws_url: Url,
    executor: Arc<dyn TurnExecutor>,
    classifier_semaphore: Arc<tokio::sync::Semaphore>,
    workloads: WorkloadRegistry,
    workload_handler: Option<Arc<dyn WorkloadHandler>>,
    job_registry: NodeJobRegistry,
    config_handler: Option<NodeConfigHandler>,
    drained_tx: watch::Sender<bool>,
    active_slots_tx: watch::Sender<u32>,
}

impl NodeLinkClient {
    pub fn new(config: NodeLinkConfig, executor: Arc<dyn TurnExecutor>) -> Result<Self, NodeError> {
        let mut cfg = config;
        cfg.node_token = validate_node_token(&cfg.node_token)?;
        if cfg.node_id.trim().is_empty() {
            return Err(NodeError::InvalidInput("node_id must not be empty".into()));
        }
        if cfg.name.trim().is_empty() {
            cfg.name = cfg.node_id.clone();
        }
        let ws_url = build_node_ws_url(&cfg.server_url)?;
        let (drained_tx, _) = watch::channel(false);
        let (active_slots_tx, _) = watch::channel(0u32);
        Ok(Self {
            config: cfg,
            ws_url,
            executor,
            classifier_semaphore: Arc::new(tokio::sync::Semaphore::new(
                MAX_CONCURRENT_CLASSIFIER_CALLS,
            )),
            workloads: WorkloadRegistry::new(),
            workload_handler: None,
            job_registry: NodeJobRegistry::new(),
            config_handler: None,
            drained_tx,
            active_slots_tx,
        })
    }

    #[must_use]
    pub fn with_job_registry(mut self, registry: NodeJobRegistry) -> Self {
        for cap in registry.capabilities() {
            if !self.config.capabilities.iter().any(|c| c == &cap) {
                self.config.capabilities.push(cap);
            }
        }
        self.job_registry = registry;
        self
    }

    #[must_use]
    pub fn with_workload_handler(mut self, handler: Arc<dyn WorkloadHandler>) -> Self {
        self.workload_handler = Some(handler);
        self
    }

    #[must_use]
    pub fn with_config_handler(mut self, handler: NodeConfigHandler) -> Self {
        self.config_handler = Some(handler);
        self
    }

    /// Returns a reference to this node's [`WorkloadRegistry`].
    #[must_use]
    pub fn workloads(&self) -> &WorkloadRegistry {
        &self.workloads
    }

    /// Registers or updates an exposed loopback endpoint on a managed workload.
    pub fn register_workload_endpoint(
        &self,
        workload_id: &str,
        name: impl Into<String>,
        endpoint: impl Into<String>,
    ) -> Option<ClientFrame> {
        self.workloads
            .register_workload_endpoint(workload_id, name, endpoint)
    }

    /// Applies a [`WorkloadAction`] (`Start`, `Restart`, or `Stop`) to this node's
    /// [`WorkloadRegistry`] and returns the corresponding [`ClientFrame::WorkloadStatus`].
    pub fn handle_manage_workload(
        &self,
        action: WorkloadAction,
        spec: WorkloadSpec,
    ) -> ClientFrame {
        self.workloads.handle_manage_workload(action, spec)
    }

    /// Resolved WebSocket endpoint URL (`ws(s)://.../api/v1/runner-nodes/ws`).
    #[must_use]
    pub fn ws_url(&self) -> &Url {
        &self.ws_url
    }

    /// Capabilities sent in `NodeHello`/`Heartbeat`: the configured ones plus
    /// the protocol features this node implements.
    fn advertised_capabilities(&self) -> Vec<String> {
        let mut caps = self.config.capabilities.clone();
        if self.config.isolation == ISOLATION_MICROVM && self.config.pinned_chat_id.is_none() {
            caps.push(vesper_node_proto::NODE_FEATURE_PREPARE_CHAT.into());
        }
        if (self.config.isolation == ISOLATION_MICROVM
            || crate::git::detect_verified_git_lfs_binary().is_some())
            && !caps
                .iter()
                .any(|c| c == vesper_node_proto::NODE_CAP_GIT_LFS)
        {
            caps.push(vesper_node_proto::NODE_CAP_GIT_LFS.to_string());
        }
        if !caps.iter().any(|c| c == NODE_FEATURE_TURN_COMPLETE_ACK) {
            caps.push(NODE_FEATURE_TURN_COMPLETE_ACK.to_string());
        }
        if self.executor.supports_tool_classifier()
            && !caps.iter().any(|c| c == NODE_FEATURE_TOOL_CLASSIFIER)
        {
            caps.push(NODE_FEATURE_TOOL_CLASSIFIER.to_string());
        }
        for isolation in self.executor.plan_write_guard_isolations() {
            let cap = vesper_node_proto::plan_write_guard_capability(isolation);
            if !caps.contains(&cap) {
                caps.push(cap);
            }
        }
        caps
    }

    fn effective_power_state(&self) -> NodePowerState {
        let has_env_override = std::env::var("RUNNER_POWER_STATE")
            .ok()
            .is_some_and(|v| !v.trim().is_empty());
        if has_env_override || self.config.power_state == NodePowerState::Unknown {
            let probed = detect_host_power_state();
            if probed != NodePowerState::Unknown {
                return probed;
            }
        }
        self.config.power_state
    }

    /// Runs the outbound WebSocket Node Link loop with automatic reconnect and
    /// unacked `TurnEvents` replay until `shutdown` is cancelled.
    pub async fn run_until_shutdown(&self, shutdown: CancellationToken) -> Result<(), NodeError> {
        let (internal_tx, mut internal_rx) = mpsc::unbounded_channel::<InternalMsg>();
        let mut state = SessionState::new(self.drained_tx.clone(), self.active_slots_tx.clone());
        let mut backoff = self.config.reconnect_delay;

        loop {
            if shutdown.is_cancelled() {
                cancel_all_turns(&mut state);
                return Ok(());
            }

            // Drain any turn events/completions that arrived while offline before
            // computing `NodeHello.active_slots`.
            drain_offline_internal_msgs(&mut state, &mut internal_rx);

            let connect_res = self
                .run_single_connection(&mut state, &internal_tx, &mut internal_rx, &shutdown)
                .await;

            state.stop_preparation().await;
            self.executor.clear_idle_sessions();
            if let Some(handler) = &self.workload_handler {
                handler.disconnected().await;
            }
            match connect_res {
                Ok(()) => {
                    cancel_all_turns(&mut state);
                    return Ok(());
                }
                Err(NodeError::Auth(msg)) => {
                    cancel_all_turns(&mut state);
                    return Err(NodeError::Auth(msg));
                }
                Err(NodeError::Superseded(msg)) => {
                    // Reconnecting would take the session back from the other
                    // runner, which then does the same a few seconds later:
                    // every turn and gate on either would keep being cut.
                    tracing::error!(
                        node_id = %self.config.node_id,
                        reason = %msg,
                        "another runner took over this node's session; stopping. \
                         Is a second runner using this node's data dir or node.key?"
                    );
                    cancel_all_turns(&mut state);
                    return Err(NodeError::Superseded(msg));
                }
                Err(err) => {
                    if shutdown.is_cancelled() {
                        cancel_all_turns(&mut state);
                        return Ok(());
                    }
                    tracing::warn!(
                        node_id = %self.config.node_id,
                        err = %err,
                        backoff_ms = backoff.as_millis(),
                        "node link disconnected; reconnecting"
                    );
                    tokio::select! {
                        () = shutdown.cancelled() => {
                            cancel_all_turns(&mut state);
                            return Ok(());
                        }
                        () = tokio::time::sleep(backoff) => {}
                    }
                    backoff = (backoff.saturating_mul(2)).min(self.config.max_reconnect_delay);
                }
            }
        }
    }

    async fn run_single_connection(
        &self,
        state: &mut SessionState,
        internal_tx: &mpsc::UnboundedSender<InternalMsg>,
        internal_rx: &mut mpsc::UnboundedReceiver<InternalMsg>,
        shutdown: &CancellationToken,
    ) -> Result<(), NodeError> {
        let mut request = self.ws_url.as_str().into_client_request()?;
        let auth_header =
            http::HeaderValue::from_str(&format!("Bearer {}", self.config.node_token))
                .map_err(|_| NodeError::Auth("invalid characters in bearer token".into()))?;
        request
            .headers_mut()
            .insert(http::header::AUTHORIZATION, auth_header);

        let (ws_stream, _) = match tokio_tungstenite::connect_async(request).await {
            Ok(pair) => pair,
            Err(tokio_tungstenite::tungstenite::Error::Http(resp))
                if resp.status() == http::StatusCode::UNAUTHORIZED
                    || resp.status() == http::StatusCode::FORBIDDEN =>
            {
                return Err(NodeError::Auth(format!(
                    "node link WebSocket upgrade rejected ({})",
                    resp.status()
                )));
            }
            Err(other) => return Err(NodeError::from(other)),
        };

        let (mut ws_write, mut ws_read) = ws_stream.split();

        let active_slots = u32::try_from(state.active_turns.len()).unwrap_or(u32::MAX);
        let hello = ClientFrame::NodeHello {
            protocol_version: RUNNER_NODE_PROTOCOL_VERSION,
            node_id: self.config.node_id.clone(),
            name: self.config.name.clone(),
            hostname: self.config.hostname.clone(),
            os: self.config.os.clone(),
            arch: self.config.arch.clone(),
            backends: self.config.backends.clone(),
            capabilities: self.advertised_capabilities(),
            slot_limit: self.config.slot_limit,
            active_slots,
            power_state: self.effective_power_state(),
            ac_only: self.config.ac_only,
            tailscale_addrs: self.config.tailscale_addrs.clone(),
            disk_stats: self.config.disk_stats.clone(),
            sandbox_kind: self.config.sandbox_kind,
            resources: if self.config.auto_refresh_resources {
                crate::collect_host_resources()
            } else {
                self.config.resources.clone()
            },
            version: self.config.version.clone(),
            pinned_chat_id: self.config.pinned_chat_id.clone(),
            running_leases: state.running_leases(),
            fresh_boot: state.fresh_boot,
        };
        send_client_frame(&mut ws_write, &hello).await?;

        let welcome = tokio::time::timeout(Duration::from_secs(15), async {
            while let Some(msg_res) = ws_read.next().await {
                match msg_res? {
                    Message::Text(txt) => {
                        let frame: ServerFrame = serde_json::from_str(&txt)?;
                        return Ok::<ServerFrame, NodeError>(frame);
                    }
                    Message::Ping(payload) => {
                        ws_write.send(Message::Pong(payload)).await?;
                    }
                    Message::Close(_) => {
                        return Err(NodeError::WebSocket(
                            "server closed connection before Welcome".into(),
                        ));
                    }
                    _ => {}
                }
            }
            Err(NodeError::WebSocket(
                "connection closed awaiting Welcome".into(),
            ))
        })
        .await
        .map_err(|_| NodeError::Protocol("timed out awaiting ServerFrame::Welcome".into()))??;

        let hb_secs = match welcome {
            ServerFrame::Welcome {
                protocol_version: _,
                node_id: _,
                workspace_id,
                admin_state,
                heartbeat_interval_secs,
                lease_ttl_secs: _,
                server_time: _,
                features,
            } => {
                state.server_acks_completions =
                    features.iter().any(|f| f == NODE_FEATURE_TURN_COMPLETE_ACK);
                state.login_workspace = features
                    .iter()
                    .any(|f| f == NODE_FEATURE_REFRESHED_LOGINS)
                    .then_some(workspace_id);
                state.server_acks_logins = features
                    .iter()
                    .any(|f| f == NODE_FEATURE_REFRESHED_LOGINS_ACK);
                state.set_admin_state(admin_state);
                // Only the initial handshake of a newly started process is a
                // fresh boot; subsequent in-process WebSocket reconnects keep
                // any admin-triggered draining state sticky.
                state.fresh_boot = false;
                if heartbeat_interval_secs == 0 {
                    DEFAULT_NODE_HEARTBEAT_INTERVAL_SECS
                } else {
                    heartbeat_interval_secs
                }
            }
            other => {
                // Only the variant name: frames like `AssignTurn` or
                // `NodeJobRequest` carry credentials.
                return Err(NodeError::Protocol(format!(
                    "expected ServerFrame::Welcome after NodeHello, got {}",
                    other.kind_name()
                )));
            }
        };

        self.job_registry
            .generation
            .fetch_add(1, std::sync::atomic::Ordering::Release);

        // Drain any events produced while awaiting Welcome before replaying unacked batches.
        drain_offline_internal_msgs(state, internal_rx);

        // If turns are actively running across a reconnect, report active turn IDs immediately.
        if !state.active_turns.is_empty() {
            let hb = self.build_heartbeat(state);
            send_client_frame(&mut ws_write, &hb).await?;
        }

        // Replay all unacknowledged TurnEvents batches in deterministic monotonic order!
        let mut replay_frames = Vec::new();
        for buf in state.turn_buffers.values() {
            for frame in buf.unacked_batches.values() {
                replay_frames.push(frame.clone());
            }
        }
        for frame in replay_frames {
            send_client_frame(&mut ws_write, &frame).await?;
        }
        for buf in state.turn_buffers.values_mut() {
            buf.resend.clear();
        }

        // Re-deliver settlements the previous server session never
        // acknowledged (their leases were reported in NodeHello, so the
        // server can re-adopt and settle them). An older server that does not
        // ack completions gets them once more and they are dropped.
        for frame in state.unacked_completion_frames() {
            send_client_frame(&mut ws_write, &frame).await?;
        }
        if !state.server_acks_completions {
            state.unacked_completions.clear();
        }

        // Flush any TurnCheckpoint / TurnComplete / TurnJobResult settlements buffered while disconnected.
        flush_pending_settlements(&mut ws_write, state).await?;
        self.send_refreshed_logins(state, &mut ws_write).await?;

        let hb_period = self
            .config
            .heartbeat_override
            .unwrap_or_else(|| Duration::from_secs(hb_secs.max(1)));
        let mut heartbeat = tokio::time::interval(hb_period);
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        heartbeat.tick().await;

        let mut tunnels: BTreeMap<String, ActiveTunnelHandle> = BTreeMap::new();

        let loop_res: Result<(), NodeError> = async {
            loop {
                tokio::select! {
                    () = shutdown.cancelled() => {
                        self.close_for_shutdown(state, &mut ws_write).await;
                        return Ok(());
                    }
                    _ = heartbeat.tick() => {
                        let hb = self.build_heartbeat(state);
                        send_client_frame(&mut ws_write, &hb).await?;
                        self.send_refreshed_logins(state, &mut ws_write).await?;
                        for frame in state.take_batch_resends() {
                            send_client_frame(&mut ws_write, &frame).await?;
                        }
                        for frame in state.take_due_completion_resends(std::time::Instant::now()) {
                            send_client_frame(&mut ws_write, &frame).await?;
                        }
                    }
                    Some(_) = futures_util::future::OptionFuture::from(state.preparation.as_mut()) => {
                        state.preparation = None;
                        if let Some(spec) = state.pending_preparation.take() {
                            // Recheck idle state, power, isolation and eligibility.
                            self.prepare_chat(state, spec, shutdown);
                        }
                    }
                    maybe_internal = internal_rx.recv() => {
                        if let Some(msg) = maybe_internal {
                            let was_drained = state.is_drained();
                            handle_internal_msg(msg, state, &mut tunnels, &mut ws_write).await?;
                            if !was_drained && state.is_drained() {
                                let hb = self.build_heartbeat(state);
                                send_client_frame(&mut ws_write, &hb).await?;
                            }
                        }
                    }
                    maybe_ws = ws_read.next() => {
                        match maybe_ws {
                            Some(Ok(Message::Text(txt))) => {
                                // A frame this node does not understand (a newer
                                // server) is skipped, never fatal to the link.
                                let Some(frame) = parse_server_frame(&txt) else {
                                    continue;
                                };
                                self.handle_server_frame(
                                    frame,
                                    state,
                                    &mut tunnels,
                                    internal_tx,
                                    shutdown,
                                    &mut ws_write,
                                )
                                .await?;
                            }
                            Some(Ok(Message::Binary(bin))) => {
                                match decode_tunnel_binary_frame(&bin) {
                                    Ok((hdr, payload)) => {
                                        // Never await a per-tunnel send here: a stalled local
                                        // TCP peer must not block heartbeats or other tunnels.
                                        // On overflow the tunnel is closed instead.
                                        let tunnel_id = hdr.tunnel_id.clone();
                                        if dispatch_tunnel_inbound(&tunnels, hdr, payload)
                                            == TunnelDispatch::Overflow
                                        {
                                            if let Some(tun) = tunnels.remove(&tunnel_id) {
                                                tun.cancel.cancel();
                                            }
                                            send_client_frame(
                                                &mut ws_write,
                                                &ClientFrame::TunnelClose(TunnelClose {
                                                    tunnel_id,
                                                    reason: Some("inbound_overflow".into()),
                                                }),
                                            )
                                            .await?;
                                        }
                                    }
                                    Err(err) => {
                                        tracing::warn!(err = %err, "ignoring malformed binary tunnel frame");
                                    }
                                }
                            }
                            Some(Ok(Message::Ping(payload))) => {
                                ws_write.send(Message::Pong(payload)).await?;
                            }
                            Some(Ok(Message::Pong(_))) => {}
                            Some(Ok(Message::Close(frame))) => {
                                return Err(close_frame_error(frame.as_ref()));
                            }
                            None => {
                                return Err(NodeError::WebSocket("server closed WebSocket".into()));
                            }
                            Some(Ok(Message::Frame(_))) => {}
                            Some(Err(err)) => {
                                return Err(NodeError::from(err));
                            }
                        }
                    }
                }
            }
        }
        .await;

        for (_, tun) in tunnels {
            tun.cancel.cancel();
        }
        for (_, logins) in std::mem::take(&mut state.unacked_logins) {
            self.executor.return_refreshed_logins(logins);
        }

        loop_res
    }

    /// Sends the plan logins the executor's VMs rotated since the last send,
    /// when the server saves them. A send that fails hands them back, so the
    /// next connection (or settled turn) still carries them.
    async fn send_refreshed_logins<S>(
        &self,
        state: &mut SessionState,
        ws_write: &mut S,
    ) -> Result<(), NodeError>
    where
        S: futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
    {
        let Some(workspace_id) = state.login_workspace.as_deref() else {
            return Ok(());
        };
        let logins = self.executor.take_refreshed_logins(workspace_id);
        if logins.is_empty() {
            return Ok(());
        }
        let seq = state.server_acks_logins.then(|| {
            state.next_login_seq += 1;
            state.next_login_seq
        });
        let frame = ClientFrame::RefreshedLogins {
            logins: logins.clone(),
            seq,
        };
        match (send_client_frame(ws_write, &frame).await, seq) {
            (Err(err), _) => {
                self.executor.return_refreshed_logins(logins);
                Err(err)
            }
            (Ok(()), Some(seq)) => {
                state.unacked_logins.insert(seq, logins);
                Ok(())
            }
            (Ok(()), None) => Ok(()),
        }
    }

    /// Ends the session for a shutdown: reads back the logins of the VMs still
    /// running, sends every rotated login that hasn't gone yet, then `Close`.
    /// The runner stops its VMs only after the link is gone, so this is the
    /// last moment a rotation can still reach the server; a refresh token is
    /// single-use, and one left behind signs the harness out on restart.
    /// Bounded, so a wedged VM can't hold the shutdown past its grace period.
    async fn close_for_shutdown<S>(&self, state: &mut SessionState, ws_write: &mut S)
    where
        S: futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
    {
        if tokio::time::timeout(
            SHUTDOWN_LOGIN_COLLECT_BUDGET,
            self.executor.collect_logins_before_shutdown(),
        )
        .await
        .is_err()
        {
            tracing::warn!(
                node_id = %self.config.node_id,
                "reading back VM logins on shutdown timed out; sending what was read"
            );
        }
        if let Err(err) = self.send_refreshed_logins(state, ws_write).await {
            tracing::warn!(
                node_id = %self.config.node_id,
                %err,
                "send rotated logins on shutdown failed; they are lost with this process"
            );
        }
        let _ = ws_write.send(Message::Close(None)).await;
    }

    /// Settles the logins of numbered `RefreshedLogins` `seq`. A failed save
    /// (or one the server didn't report) goes back to the executor for the
    /// next send. A refused one is logged: this node's VMs keep using it, but
    /// the server still holds a login it has spent, so the harness is signed
    /// out once this process's memory of the rotation is gone.
    fn handle_refreshed_logins_ack(
        &self,
        state: &mut SessionState,
        seq: u64,
        outcomes: &[RefreshedLoginOutcome],
    ) {
        let Some(logins) = state.unacked_logins.remove(&seq) else {
            return;
        };
        let mut resend = Vec::new();
        for login in logins {
            let outcome = outcomes
                .iter()
                .find(|o| o.harness == login.harness && o.scope == login.scope);
            match outcome.map(|o| (o.status, o.reason.as_deref())) {
                Some((RefreshedLoginStatus::Saved | RefreshedLoginStatus::Stale, _)) => {}
                Some((RefreshedLoginStatus::Refused, reason)) => tracing::warn!(
                    node_id = %self.config.node_id,
                    harness = %login.harness,
                    reason = reason.unwrap_or("unspecified"),
                    "the control plane refused a rotated plan login; this harness needs a \
                     fresh sign-in once this runner restarts"
                ),
                Some((RefreshedLoginStatus::Failed, _)) | None => resend.push(login),
            }
        }
        if !resend.is_empty() {
            self.executor.return_refreshed_logins(resend);
        }
    }

    fn build_heartbeat(&self, state: &SessionState) -> ClientFrame {
        let mut active_slots = u32::try_from(state.active_turns.len()).unwrap_or(u32::MAX);
        if state.admin_state == NodeAdminState::Draining && !state.is_drained() {
            active_slots = active_slots.max(1);
        }
        let running_turn_ids = state.active_turns.keys().cloned().collect();
        ClientFrame::Heartbeat {
            node_id: self.config.node_id.clone(),
            active_slots,
            slot_limit: self.config.slot_limit,
            power_state: self.effective_power_state(),
            ac_only: self.config.ac_only,
            disk_stats: self.config.disk_stats.clone(),
            resources: if self.config.auto_refresh_resources {
                crate::collect_host_resources()
            } else {
                self.config.resources.clone()
            },
            running_turn_ids,
            tailscale_addrs: self.config.tailscale_addrs.clone(),
            capabilities: self.advertised_capabilities(),
            running_leases: state.running_leases(),
        }
    }

    fn prepare_chat(
        &self,
        state: &mut SessionState,
        spec: Box<PreparedTurnSpec>,
        session_cancel: &CancellationToken,
    ) {
        // Never queue preparation behind work or run it outside the
        // isolated backend. Real assignments always have priority.
        if state.admin_state == NodeAdminState::Active
            && state.active_turns.is_empty()
            && (!self.config.ac_only || self.effective_power_state() != NodePowerState::Battery)
            && isolation_mismatch(&self.config.isolation, &spec.isolation).is_none()
            && spec.isolation == vesper_node_proto::ISOLATION_MICROVM
            && spec.instant_chat
            && spec.chat_id.is_some()
            && spec.seq > 0
            && spec.prompt.is_empty()
            && spec.warm_prompt.is_none()
            && spec.attachment_digests.is_empty()
            && spec.repo_checkouts.is_empty()
            && !spec.hydrate_from_checkpoint
        {
            // A new selection can arrive during the blank tab's handshake.
            // Keep only the latest eligible hint, never a queue of launches.
            if state.preparation.is_some() {
                state.pending_preparation = Some(spec);
                return;
            }
            let executor = self.executor.clone();
            let cancel = session_cancel.child_token();
            state.preparation = Some(tokio::spawn(async move {
                let ctx = TurnExecutionContext {
                    lease_id: String::new(),
                    spec: *spec,
                    cancel,
                    event_tx: mpsc::unbounded_channel().0,
                    steer_rx: mpsc::unbounded_channel().1,
                };
                let _ =
                    tokio::time::timeout(Duration::from_secs(15), executor.prepare_chat(ctx)).await;
            }));
        }
    }

    async fn handle_server_frame<S>(
        &self,
        frame: ServerFrame,
        state: &mut SessionState,
        tunnels: &mut BTreeMap<String, ActiveTunnelHandle>,
        internal_tx: &mpsc::UnboundedSender<InternalMsg>,
        session_cancel: &CancellationToken,
        ws_write: &mut S,
    ) -> Result<(), NodeError>
    where
        S: futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
    {
        match frame {
            ServerFrame::Welcome { admin_state, .. }
            | ServerFrame::HeartbeatAck { admin_state, .. } => {
                if admin_state == NodeAdminState::Draining {
                    state.stop_preparation().await;
                }
                state.set_admin_state(admin_state);
                Ok(())
            }
            ServerFrame::PrepareChat { spec } => {
                self.prepare_chat(state, spec, session_cancel);
                Ok(())
            }
            ServerFrame::AssignTurn {
                lease_id,
                lease_ttl_secs: _,
                spec,
            } => {
                state.stop_preparation().await;
                self.handle_assign_turn(lease_id, *spec, state, internal_tx, ws_write)
                    .await
            }
            ServerFrame::TurnEventsAck {
                turn_id,
                batch_seq,
                accepted,
            } => {
                state.handle_turn_events_ack(&turn_id, batch_seq, accepted);
                Ok(())
            }
            ServerFrame::RefreshedLoginsAck { seq, outcomes } => {
                self.handle_refreshed_logins_ack(state, seq, &outcomes);
                Ok(())
            }
            ServerFrame::TurnCompleteAck { turn_id, lease_id } => {
                let was_drained = state.is_drained();
                if state
                    .unacked_completions
                    .get(&turn_id)
                    .is_some_and(|c| c.lease_id == lease_id)
                {
                    state.unacked_completions.remove(&turn_id);
                    state.sync_gauges();
                }
                if !was_drained && state.is_drained() {
                    let hb = self.build_heartbeat(state);
                    send_client_frame(ws_write, &hb).await?;
                }
                Ok(())
            }
            ServerFrame::SteerTurn {
                turn_id,
                lease_id,
                message,
            } => {
                if let Some(active) = state.active_turns.get(&turn_id)
                    && (lease_id.is_empty() || active.lease_id == lease_id)
                {
                    let _ = active.steer_tx.send(message);
                }
                Ok(())
            }
            ServerFrame::CancelTurn {
                turn_id,
                lease_id,
                reason: _,
            } => {
                if let Some(active) = state.active_turns.get(&turn_id)
                    && (lease_id.is_empty() || active.lease_id == lease_id)
                {
                    active.cancel.cancel();
                }
                Ok(())
            }
            ServerFrame::ManageWorkload { action, spec } => {
                if let Some(handler) = self.workload_handler.as_ref().map(Arc::clone) {
                    let tx = internal_tx.clone();
                    let workload_id = spec.workload_id.clone();
                    let kind = spec.kind;
                    let registry = self.workloads.clone();
                    tokio::spawn(async move {
                        let outcome = handler.manage(action, spec.clone()).await;
                        let frame = ClientFrame::WorkloadStatus {
                            workload_id: workload_id.clone(),
                            kind,
                            state: outcome.state,
                            endpoints: outcome.endpoints.clone(),
                            message: outcome.message.clone(),
                        };
                        let mut spec = spec;
                        spec.config = serde_json::Value::Null;
                        spec.env.clear();
                        registry.record_workload_status(
                            spec,
                            outcome.state,
                            outcome.endpoints.clone(),
                            outcome.message.clone(),
                        );
                        for (k, v) in outcome.endpoints {
                            let _ = registry.register_workload_endpoint(&workload_id, k, v);
                        }
                        let _ = tx.send(InternalMsg::WorkloadStatus(frame));
                    });
                    Ok(())
                } else {
                    let status = self.handle_manage_workload(action, spec);
                    send_client_frame(ws_write, &status).await
                }
            }
            ServerFrame::DrainNode {
                admin_state,
                grace_period_secs: _,
                reason: _,
            } => {
                if admin_state == NodeAdminState::Draining {
                    state.stop_preparation().await;
                }
                state.set_admin_state(admin_state);
                Ok(())
            }
            ServerFrame::TunnelOpen(open) => {
                spawn_reverse_loopback_tunnel(open, &self.workloads, tunnels, internal_tx, ws_write)
                    .await
            }
            ServerFrame::TunnelClose(close) => {
                if let Some(tun) = tunnels.remove(&close.tunnel_id) {
                    tun.cancel.cancel();
                }
                Ok(())
            }
            ServerFrame::TurnJobRequest(req) => {
                self.spawn_turn_job(req, state, internal_tx, session_cancel);
                Ok(())
            }
            ServerFrame::NodeJobRequest(req) => {
                self.spawn_node_job(req, state, internal_tx, session_cancel);
                Ok(())
            }
            ServerFrame::NodeJobInput(input) => {
                if let Some(active) = state.active_node_jobs.get(&input.job_id) {
                    let _ = active.input_tx.send(input.payload);
                }
                Ok(())
            }
            ServerFrame::NodeJobCancel(cancel) => {
                if let Some(active) = state.active_node_jobs.get(&cancel.job_id) {
                    active.cancel.cancel();
                }
                Ok(())
            }
            ServerFrame::UpdateConfig { nixpkgs_rev } => {
                if let Some(handler) = &self.config_handler {
                    handler(nixpkgs_rev);
                }
                Ok(())
            }
            ServerFrame::PolicyDecision { .. } => Ok(()),
            ServerFrame::ClassifyTool(req) => {
                self.spawn_classify_tool(req, internal_tx, session_cancel);
                Ok(())
            }
        }
    }

    fn spawn_classify_tool(
        &self,
        req: ClassifyToolRequest,
        internal_tx: &mpsc::UnboundedSender<InternalMsg>,
        session_cancel: &CancellationToken,
    ) {
        let executor = Arc::clone(&self.executor);
        let semaphore = Arc::clone(&self.classifier_semaphore);
        let tx = internal_tx.clone();
        let cancel = session_cancel.child_token();
        tokio::spawn(async move {
            let permit = tokio::select! {
                () = cancel.cancelled() => {
                    let _ = tx.send(InternalMsg::ClassifyToolResult(ClassifyToolResult {
                        request_id: req.request_id,
                        ok: false,
                        response_text: String::new(),
                        model_used: req.model,
                        error: Some("node session cancelled".to_owned()),
                    }));
                    return;
                }
                p = semaphore.acquire_owned() => match p {
                    Ok(p) => p,
                    Err(_) => {
                        let _ = tx.send(InternalMsg::ClassifyToolResult(ClassifyToolResult {
                            request_id: req.request_id,
                            ok: false,
                            response_text: String::new(),
                            model_used: req.model,
                            error: Some("classifier semaphore closed".to_owned()),
                        }));
                        return;
                    }
                }
            };
            let res = executor.classify_tool(req, cancel).await;
            drop(permit);
            let _ = tx.send(InternalMsg::ClassifyToolResult(res));
        });
    }

    fn spawn_node_job(
        &self,
        req: NodeJobRequest,
        state: &mut SessionState,
        internal_tx: &mpsc::UnboundedSender<InternalMsg>,
        session_cancel: &CancellationToken,
    ) {
        let Some(handler) = self.job_registry.get(req.kind) else {
            let _ = internal_tx.send(InternalMsg::NodeJobResult(NodeJobResult {
                job_id: req.job_id,
                kind: req.kind,
                ok: false,
                output: serde_json::Value::Null,
                error: Some(format!(
                    "node does not support job kind {}",
                    req.kind.capability()
                )),
            }));
            return;
        };

        let job_id = req.job_id.clone();
        let job_cancel = CancellationToken::new();
        let (input_tx, input_rx) = mpsc::unbounded_channel();
        state.active_node_jobs.insert(
            job_id.clone(),
            ActiveNodeJobHandle {
                cancel: job_cancel.clone(),
                input_tx,
            },
        );
        state.sync_gauges();

        let shutdown_tok = session_cancel.clone();
        let bridge_cancel = job_cancel.clone();
        let cancel_watcher = tokio::spawn(async move {
            shutdown_tok.cancelled().await;
            bridge_cancel.cancel();
        });

        let (event_tx, mut event_rx) = mpsc::unbounded_channel();
        let tx_events = internal_tx.clone();
        let forward_task = tokio::spawn(async move {
            while let Some(ev) = event_rx.recv().await {
                let _ = tx_events.send(InternalMsg::NodeJobEvent(ev));
            }
        });

        let tx_done = internal_tx.clone();
        let kind = req.kind;
        tokio::spawn(async move {
            let ctx = NodeJobContext::new(job_id, kind, job_cancel, input_rx, event_tx);
            let res = handler.handle(ctx, req).await;
            cancel_watcher.abort();
            let _ = forward_task.await;
            let _ = tx_done.send(InternalMsg::NodeJobResult(res));
        });
    }

    fn spawn_turn_job(
        &self,
        req: TurnJobRequest,
        state: &mut SessionState,
        internal_tx: &mpsc::UnboundedSender<InternalMsg>,
        session_cancel: &CancellationToken,
    ) {
        let executor = Arc::clone(&self.executor);
        let tx = internal_tx.clone();
        let job_cancel = CancellationToken::new();

        let shutdown_tok = session_cancel.clone();
        let parent = req
            .turn_id
            .as_deref()
            .and_then(|tid| state.active_turns.get(tid));
        let turn_tok = if req.kind == TurnJobKind::Subagent && req.turn_id.is_some() {
            let Some(parent) = parent else {
                // Its parent turn already ended here: a subagent must not
                // start without it (nothing would ever stop it). A job
                // naming no parent turn runs as before, until the session
                // ends.
                let _ = internal_tx.send(InternalMsg::JobResult(TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: req.kind,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some("parent turn ended before the subagent started".to_string()),
                }));
                return;
            };
            Some(parent.subagents_cancel.clone())
        } else {
            parent.map(|h| h.cancel.clone())
        };
        let bridge_cancel = job_cancel.clone();
        let cancel_watcher = tokio::spawn(async move {
            match turn_tok {
                Some(t_cancel) => {
                    tokio::select! {
                        () = shutdown_tok.cancelled() => bridge_cancel.cancel(),
                        () = t_cancel.cancelled() => bridge_cancel.cancel(),
                    }
                }
                None => {
                    shutdown_tok.cancelled().await;
                    bridge_cancel.cancel();
                }
            }
        });

        state.active_turn_jobs.insert(req.job_id.clone());
        state.sync_gauges();

        tokio::spawn(async move {
            let (job_ev_tx, mut job_ev_rx) = mpsc::unbounded_channel::<RunnerTurnEvent>();
            let job_id = req.job_id.clone();
            let run_id = req.run_id.clone();
            let kind = req.kind;
            let ev_forwarder = {
                let tx = tx.clone();
                tokio::spawn(async move {
                    while let Some(event) = job_ev_rx.recv().await {
                        let _ = tx.send(InternalMsg::JobEvent(TurnJobEvent {
                            job_id: job_id.clone(),
                            run_id: run_id.clone(),
                            kind,
                            event,
                        }));
                    }
                })
            };
            let res = TURN_LINK
                .scope(
                    tx.clone(),
                    executor.execute_turn_job(req, job_cancel, job_ev_tx),
                )
                .await;
            let _ = ev_forwarder.await;
            cancel_watcher.abort();
            let _ = tx.send(InternalMsg::JobResult(res));
        });
    }

    async fn handle_assign_turn<S>(
        &self,
        lease_id: String,
        spec: PreparedTurnSpec,
        state: &mut SessionState,
        internal_tx: &mpsc::UnboundedSender<InternalMsg>,
        ws_write: &mut S,
    ) -> Result<(), NodeError>
    where
        S: futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
    {
        let turn_id = spec.turn_id.clone();
        let run_id = spec.run_id.clone();
        let workspace_host_path =
            if !lease_id.starts_with("subagent-") && spec.parent_workspace_run_id.is_none() {
                self.executor.workspace_host_path(&run_id)
            } else {
                None
            };

        if let Some(active) = state.active_turns.get_mut(&turn_id) {
            // Idempotent re-assignment of a turn already running here (the
            // server lost its lease and assigned it again): it takes no new
            // slot, and from now on the turn reports under the new lease.
            if active.lease_id != lease_id {
                active.lease_id.clone_from(&lease_id);
                if let Some(buf) = state.turn_buffers.get_mut(&turn_id) {
                    buf.relabel(&lease_id);
                }
            }
            let accept = ClientFrame::LeaseAccept {
                turn_id,
                run_id,
                lease_id,
                workspace_host_path,
            };
            return send_client_frame(ws_write, &accept).await;
        }

        if state.admin_state == NodeAdminState::Draining {
            let reject = ClientFrame::LeaseReject {
                turn_id,
                run_id,
                lease_id,
                reason: "node is draining".to_string(),
                retryable: true,
            };
            return send_client_frame(ws_write, &reject).await;
        }

        if self.config.ac_only && self.effective_power_state() == NodePowerState::Battery {
            let reject = ClientFrame::LeaseReject {
                turn_id,
                run_id,
                lease_id,
                reason: "node running on battery with ac_only policy".to_string(),
                retryable: true,
            };
            return send_client_frame(ws_write, &reject).await;
        }

        let current_slots = u32::try_from(state.active_turns.len()).unwrap_or(u32::MAX);
        if current_slots >= self.config.slot_limit {
            let reject = ClientFrame::LeaseReject {
                turn_id,
                run_id,
                lease_id,
                reason: "node at slot_limit capacity".to_string(),
                retryable: true,
            };
            return send_client_frame(ws_write, &reject).await;
        }

        if let Some(reason) = isolation_mismatch(&self.config.isolation, &spec.isolation) {
            let reject = ClientFrame::LeaseReject {
                turn_id,
                run_id,
                lease_id,
                reason,
                retryable: true,
            };
            return send_client_frame(ws_write, &reject).await;
        }

        let accept = ClientFrame::LeaseAccept {
            turn_id: turn_id.clone(),
            run_id: run_id.clone(),
            lease_id: lease_id.clone(),
            workspace_host_path,
        };
        send_client_frame(ws_write, &accept).await?;

        let cancel = CancellationToken::new();
        let (steer_tx, steer_rx) = mpsc::unbounded_channel::<String>();
        let (event_tx, mut event_rx) = mpsc::unbounded_channel::<RunnerTurnEvent>();

        state.active_turns.insert(
            turn_id.clone(),
            ActiveTurnHandle {
                lease_id: lease_id.clone(),
                cancel: cancel.clone(),
                subagents_cancel: cancel.child_token(),
                steer_tx,
            },
        );
        state
            .turn_buffers
            .entry(turn_id.clone())
            .or_insert_with(TurnBatchBuffer::new);
        state.sync_gauges();

        let executor = Arc::clone(&self.executor);
        let tx = internal_tx.clone();
        let turn_id_task = turn_id.clone();
        let lease_id_task = lease_id.clone();

        tokio::spawn(async move {
            let exec_ctx = TurnExecutionContext {
                lease_id: lease_id_task.clone(),
                spec,
                cancel,
                steer_rx,
                event_tx,
            };

            let tx_events = tx.clone();
            let tid_ev = turn_id_task.clone();
            let lid_ev = lease_id_task.clone();
            let forward_task = tokio::spawn(async move {
                while let Some(event) = event_rx.recv().await {
                    let _ = tx_events.send(InternalMsg::TurnEvent {
                        turn_id: tid_ev.clone(),
                        lease_id: lid_ev.clone(),
                        event,
                    });
                }
            });

            let result = TURN_LINK
                .scope(tx.clone(), executor.execute_turn(exec_ctx))
                .await;
            let _ = forward_task.await;

            let _ = tx.send(InternalMsg::TurnSettled {
                turn_id: turn_id_task,
                run_id,
                lease_id: lease_id_task,
                result,
            });
        });

        Ok(())
    }
}

fn cancel_all_turns(state: &mut SessionState) {
    let turns = std::mem::take(&mut state.active_turns);
    for (_, handle) in turns {
        handle.cancel.cancel();
    }
    state.sync_gauges();
}

fn drain_offline_internal_msgs(
    state: &mut SessionState,
    internal_rx: &mut mpsc::UnboundedReceiver<InternalMsg>,
) {
    while let Ok(msg) = internal_rx.try_recv() {
        match msg {
            InternalMsg::TurnEvent {
                turn_id,
                lease_id,
                event,
            } => {
                let _ = state.enqueue_turn_event(&turn_id, &lease_id, event);
            }
            InternalMsg::TurnSettled {
                turn_id,
                run_id,
                lease_id,
                result,
            } => {
                state.enqueue_turn_settlement(turn_id, run_id, lease_id, result);
            }
            InternalMsg::JobEvent(_) => {}
            InternalMsg::JobResult(res) => {
                state.active_turn_jobs.remove(&res.job_id);
                state
                    .pending_settlements
                    .push_back(ClientFrame::TurnJobResult(res));
                state.sync_gauges();
            }
            InternalMsg::NodeJobEvent(_) => {}
            InternalMsg::NodeJobResult(res) => {
                state.active_node_jobs.remove(&res.job_id);
                state
                    .pending_settlements
                    .push_back(ClientFrame::NodeJobResult(res));
                state.sync_gauges();
            }
            InternalMsg::ClassifyToolResult(_) => {}
            InternalMsg::Embedded(req) => state
                .pending_settlements
                .push_back(ClientFrame::EmbeddedTurnRequest(req)),
            InternalMsg::WorkloadStatus(frame) => {
                state.pending_settlements.push_back(frame);
            }
            InternalMsg::TunnelText(_)
            | InternalMsg::TunnelBinary(..)
            | InternalMsg::TunnelClosed { .. } => {}
        }
    }
}

async fn handle_internal_msg<S>(
    msg: InternalMsg,
    state: &mut SessionState,
    tunnels: &mut BTreeMap<String, ActiveTunnelHandle>,
    ws_write: &mut S,
) -> Result<(), NodeError>
where
    S: futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    match msg {
        InternalMsg::TurnEvent {
            turn_id,
            lease_id,
            event,
        } => {
            if let Some(frame) = state.enqueue_turn_event(&turn_id, &lease_id, event) {
                send_client_frame(ws_write, &frame).await?;
            }
            Ok(())
        }
        InternalMsg::TurnSettled {
            turn_id,
            run_id,
            lease_id,
            result,
        } => {
            state.enqueue_turn_settlement(turn_id, run_id, lease_id, result);
            flush_pending_settlements(ws_write, state).await
        }
        InternalMsg::JobEvent(ev) => {
            send_client_frame(ws_write, &ClientFrame::TurnJobEvent(ev)).await
        }
        InternalMsg::JobResult(res) => {
            state.active_turn_jobs.remove(&res.job_id);
            state
                .pending_settlements
                .push_back(ClientFrame::TurnJobResult(res));
            flush_pending_settlements(ws_write, state).await
        }
        InternalMsg::NodeJobEvent(ev) => {
            send_client_frame(ws_write, &ClientFrame::NodeJobEvent(ev)).await
        }
        InternalMsg::NodeJobResult(res) => {
            state.active_node_jobs.remove(&res.job_id);
            state
                .pending_settlements
                .push_back(ClientFrame::NodeJobResult(res));
            flush_pending_settlements(ws_write, state).await
        }
        InternalMsg::ClassifyToolResult(res) => {
            send_client_frame(ws_write, &ClientFrame::ClassifyToolResult(res)).await
        }
        InternalMsg::Embedded(req) => {
            send_client_frame(ws_write, &ClientFrame::EmbeddedTurnRequest(req)).await
        }
        InternalMsg::WorkloadStatus(frame) => send_client_frame(ws_write, &frame).await,
        InternalMsg::TunnelText(frame) => send_client_frame(ws_write, &frame).await,
        InternalMsg::TunnelBinary(bytes, _permit) => {
            ws_write.send(Message::Binary(Bytes::from(bytes))).await?;
            Ok(())
        }
        InternalMsg::TunnelClosed { tunnel_id } => {
            tunnels.remove(&tunnel_id);
            Ok(())
        }
    }
}

async fn flush_pending_settlements<S>(
    ws_write: &mut S,
    state: &mut SessionState,
) -> Result<(), NodeError>
where
    S: futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    while let Some(frame) = state.pending_settlements.front() {
        send_client_frame(ws_write, frame).await?;
        if let Some(sent) = state.pending_settlements.pop_front()
            && state.server_acks_completions
        {
            // Kept until the server acknowledges it; resent after a reconnect.
            state.hold_for_ack(&sent);
        }
    }
    state.sync_gauges();
    Ok(())
}

/// Parses a server frame, logging (by its `type` only) and skipping frames
/// this node does not understand.
fn parse_server_frame(txt: &str) -> Option<ServerFrame> {
    match serde_json::from_str::<ServerFrame>(txt) {
        Ok(frame) => Some(frame),
        Err(err) => {
            let kind = serde_json::from_str::<serde_json::Value>(txt)
                .ok()
                .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(str::to_owned))
                .unwrap_or_else(|| "<unparseable>".to_owned());
            tracing::warn!(frame_type = %kind, %err, "ignoring unsupported server frame");
            None
        }
    }
}

async fn send_client_frame<S>(ws_write: &mut S, frame: &ClientFrame) -> Result<(), NodeError>
where
    S: futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    let raw = serde_json::to_string(frame)?;
    ws_write.send(Message::Text(raw.into())).await?;
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum TunnelDispatch {
    Delivered,
    Unknown,
    Overflow,
}

/// Hands an inbound frame to its tunnel's bounded queue without waiting.
fn dispatch_tunnel_inbound(
    tunnels: &BTreeMap<String, ActiveTunnelHandle>,
    hdr: TunnelDataHeader,
    payload: Bytes,
) -> TunnelDispatch {
    let Some(tun) = tunnels.get(&hdr.tunnel_id) else {
        return TunnelDispatch::Unknown;
    };
    match tun.inbound_tx.try_send((hdr, payload)) {
        Ok(()) => TunnelDispatch::Delivered,
        Err(mpsc::error::TrySendError::Full(_)) => TunnelDispatch::Overflow,
        Err(mpsc::error::TrySendError::Closed(_)) => TunnelDispatch::Unknown,
    }
}

fn endpoint_port(endpoint: &str) -> Option<u16> {
    let trimmed = endpoint.trim();
    let no_scheme = trimmed.split_once("://").map_or(trimmed, |(_, rest)| rest);
    let host_port = no_scheme.split('/').next().unwrap_or(no_scheme);
    host_port.rsplit(':').next()?.parse().ok()
}

/// Defence in depth for `TunnelOpen`: when the target workload is one this node manages, the
/// port must be one of its registered endpoints and the workload must be running. Workloads the
/// registry does not know (started outside `ManageWorkload`) fall back to the loopback check.
fn tunnel_target_allowed(registry: &WorkloadRegistry, open: &TunnelOpen) -> Result<(), String> {
    let Some(wid) = open.workload_id.as_deref().map(str::trim) else {
        return Ok(());
    };
    let entry = [
        wid.to_owned(),
        format!("playground:{wid}"),
        format!("desktop:{wid}"),
        format!("customapp:{wid}"),
    ]
    .iter()
    .find_map(|id| registry.get(id));
    let Some(entry) = entry else {
        return Ok(());
    };
    if !matches!(
        entry.state,
        WorkloadState::Starting | WorkloadState::Running
    ) {
        return Err(format!("workload {wid} is not running"));
    }
    let allowed = entry
        .endpoints
        .values()
        .any(|ep| endpoint_port(ep) == Some(open.target_port))
        || entry.endpoints.contains_key(&open.target_port.to_string());
    if allowed {
        Ok(())
    } else {
        Err(format!(
            "port {} is not an endpoint of workload {wid}",
            open.target_port
        ))
    }
}

async fn spawn_reverse_loopback_tunnel<S>(
    open: TunnelOpen,
    registry: &WorkloadRegistry,
    tunnels: &mut BTreeMap<String, ActiveTunnelHandle>,
    internal_tx: &mpsc::UnboundedSender<InternalMsg>,
    ws_write: &mut S,
) -> Result<(), NodeError>
where
    S: futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    let tunnel_id = open.tunnel_id.clone();
    let refusal = if !is_loopback_target_host(&open.target_host) || open.target_port == 0 {
        Some(format!(
            "refused non-loopback or invalid tunnel target {}:{}",
            open.target_host, open.target_port
        ))
    } else if tunnels.contains_key(&tunnel_id) {
        Some(format!("tunnel id {tunnel_id:?} is already open"))
    } else {
        tunnel_target_allowed(registry, &open).err()
    };
    if let Some(error) = refusal {
        let reject = ClientFrame::TunnelOpenAck {
            tunnel_id,
            accepted: false,
            error: Some(error),
        };
        return send_client_frame(ws_write, &reject).await;
    }

    let clean_host = open
        .target_host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    let target_port = open.target_port;

    let (inbound_tx, mut inbound_rx) =
        mpsc::channel::<(TunnelDataHeader, Bytes)>(TUNNEL_INBOUND_CAPACITY);
    let cancel = CancellationToken::new();
    tunnels.insert(
        tunnel_id.clone(),
        ActiveTunnelHandle {
            inbound_tx,
            cancel: cancel.clone(),
        },
    );

    // The connect (up to 5s) runs in the tunnel's own task so it never stalls the link loop.
    let tx_reader = internal_tx.clone();
    tokio::spawn(async move {
        let connect_res = tokio::select! {
            () = cancel.cancelled() => None,
            res = tokio::time::timeout(
                Duration::from_secs(5),
                TcpStream::connect((clean_host.as_str(), target_port)),
            ) => Some(res),
        };
        let stream = match connect_res {
            None => {
                let _ = tx_reader.send(InternalMsg::TunnelClosed { tunnel_id });
                return;
            }
            Some(Ok(Ok(s))) => s,
            Some(Ok(Err(err))) => {
                let _ = tx_reader.send(InternalMsg::TunnelText(ClientFrame::TunnelOpenAck {
                    tunnel_id: tunnel_id.clone(),
                    accepted: false,
                    error: Some(err.to_string()),
                }));
                let _ = tx_reader.send(InternalMsg::TunnelClosed { tunnel_id });
                return;
            }
            Some(Err(_)) => {
                let _ = tx_reader.send(InternalMsg::TunnelText(ClientFrame::TunnelOpenAck {
                    tunnel_id: tunnel_id.clone(),
                    accepted: false,
                    error: Some("loopback TCP connect timed out".to_string()),
                }));
                let _ = tx_reader.send(InternalMsg::TunnelClosed { tunnel_id });
                return;
            }
        };

        // Same channel as the data frames below, so the ack always precedes them.
        let _ = tx_reader.send(InternalMsg::TunnelText(ClientFrame::TunnelOpenAck {
            tunnel_id: tunnel_id.clone(),
            accepted: true,
            error: None,
        }));

        let (mut tcp_read, mut tcp_write) = stream.into_split();

        let cancel_writer = cancel.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = cancel_writer.cancelled() => {
                        // Flush what the control plane already sent before shutting down.
                        while let Ok((hdr, bytes)) = inbound_rx.try_recv() {
                            if !bytes.is_empty() && tcp_write.write_all(&bytes).await.is_err() {
                                break;
                            }
                            if hdr.eof {
                                break;
                            }
                        }
                        let _ = tcp_write.shutdown().await;
                        break;
                    }
                    maybe_chunk = inbound_rx.recv() => {
                        match maybe_chunk {
                            Some((hdr, bytes)) => {
                                if !bytes.is_empty() && tcp_write.write_all(&bytes).await.is_err() {
                                    break;
                                }
                                let _ = tcp_write.flush().await;
                                if hdr.eof {
                                    let _ = tcp_write.shutdown().await;
                                    break;
                                }
                            }
                            None => {
                                let _ = tcp_write.shutdown().await;
                                break;
                            }
                        }
                    }
                }
            }
        });

        let budget = Arc::new(tokio::sync::Semaphore::new(TUNNEL_OUTBOUND_CHUNKS));
        // Control-plane frames for this tunnel start at 0 and node frames likewise.
        let mut seq: u64 = 0;
        let mut buf = vec![0u8; 32 * 1024];
        let mut close_reason = "eof".to_string();

        loop {
            // Backpressure: wait for a free slot before reading more from the TCP peer.
            let permit = tokio::select! {
                () = cancel.cancelled() => {
                    close_reason = "cancelled".to_string();
                    break;
                }
                p = Arc::clone(&budget).acquire_owned() => match p {
                    Ok(p) => p,
                    Err(_) => break,
                },
            };
            tokio::select! {
                () = cancel.cancelled() => {
                    close_reason = "cancelled".to_string();
                    break;
                }
                read_res = tcp_read.read(&mut buf) => {
                    match read_res {
                        Ok(0) => {
                            let hdr = TunnelDataHeader {
                                tunnel_id: tunnel_id.clone(),
                                seq,
                                byte_len: 0,
                                eof: true,
                            };
                            if let Ok(bin) = encode_tunnel_binary_frame(&hdr, &[]) {
                                let _ = tx_reader.send(InternalMsg::TunnelBinary(bin, Some(permit)));
                            }
                            break;
                        }
                        Ok(n) => {
                            let byte_len = u32::try_from(n).unwrap_or(u32::MAX);
                            let hdr = TunnelDataHeader {
                                tunnel_id: tunnel_id.clone(),
                                seq,
                                byte_len,
                                eof: false,
                            };
                            seq = seq.saturating_add(1);
                            if let Ok(bin) = encode_tunnel_binary_frame(&hdr, &buf[..n]) {
                                let _ = tx_reader.send(InternalMsg::TunnelBinary(bin, Some(permit)));
                            }
                        }
                        Err(err) => {
                            close_reason = err.to_string();
                            break;
                        }
                    }
                }
            }
        }

        let _ = tx_reader.send(InternalMsg::TunnelText(ClientFrame::TunnelClose(
            TunnelClose {
                tunnel_id: tunnel_id.clone(),
                reason: Some(close_reason),
            },
        )));
        let _ = tx_reader.send(InternalMsg::TunnelClosed { tunnel_id });
    });

    Ok(())
}

#[cfg(test)]
mod tunnel_tests {
    use super::*;

    fn open(workload_id: Option<&str>, port: u16) -> TunnelOpen {
        TunnelOpen {
            tunnel_id: "t1".into(),
            workload_id: workload_id.map(ToOwned::to_owned),
            run_id: None,
            protocol: vesper_node_proto::TunnelProtocol::Tcp,
            target_host: "127.0.0.1".into(),
            target_port: port,
            path: None,
        }
    }

    fn spec(id: &str, ports: Vec<u16>) -> WorkloadSpec {
        WorkloadSpec {
            workload_id: id.into(),
            workspace_id: "ws".into(),
            kind: vesper_node_proto::WorkloadKind::DesktopVm,
            run_id: None,
            config: serde_json::json!({}),
            env: BTreeMap::new(),
            exposed_ports: ports,
        }
    }

    #[test]
    fn tunnel_target_limited_to_registered_workload_ports() {
        let reg = WorkloadRegistry::new();
        reg.record_workload_status(
            spec("desktop:d1", vec![5900]),
            WorkloadState::Running,
            BTreeMap::from([("5900".to_owned(), "127.0.0.1:5900".to_owned())]),
            None,
        );

        assert!(tunnel_target_allowed(&reg, &open(Some("desktop:d1"), 5900)).is_ok());
        // Bare id resolves through the `desktop:` prefix too.
        assert!(tunnel_target_allowed(&reg, &open(Some("d1"), 5900)).is_ok());
        assert!(tunnel_target_allowed(&reg, &open(Some("desktop:d1"), 22)).is_err());
        // Workloads the registry doesn't manage keep the plain loopback rule.
        assert!(tunnel_target_allowed(&reg, &open(Some("unmanaged"), 22)).is_ok());
        assert!(tunnel_target_allowed(&reg, &open(None, 22)).is_ok());

        reg.handle_manage_workload(WorkloadAction::Stop, spec("desktop:d1", vec![]));
        assert!(tunnel_target_allowed(&reg, &open(Some("desktop:d1"), 5900)).is_err());
    }

    #[tokio::test]
    async fn tunnel_inbound_overflow_is_reported_not_awaited() {
        let (tx, _rx) = mpsc::channel(2);
        let mut tunnels = BTreeMap::new();
        tunnels.insert(
            "t1".to_string(),
            ActiveTunnelHandle {
                inbound_tx: tx,
                cancel: CancellationToken::new(),
            },
        );
        let hdr = |seq| TunnelDataHeader {
            tunnel_id: "t1".into(),
            seq,
            byte_len: 1,
            eof: false,
        };
        let d = |seq| dispatch_tunnel_inbound(&tunnels, hdr(seq), Bytes::from_static(b"x"));
        assert_eq!(d(0), TunnelDispatch::Delivered);
        assert_eq!(d(1), TunnelDispatch::Delivered);
        assert_eq!(d(2), TunnelDispatch::Overflow);
        let other = TunnelDataHeader {
            tunnel_id: "nope".into(),
            seq: 0,
            byte_len: 0,
            eof: false,
        };
        assert_eq!(
            dispatch_tunnel_inbound(&tunnels, other, Bytes::new()),
            TunnelDispatch::Unknown
        );
    }
}

#[cfg(test)]
mod lease_state_tests {
    use super::*;

    fn session() -> SessionState {
        let (drained_tx, _) = watch::channel(false);
        let (slots_tx, _) = watch::channel(0);
        SessionState::new(drained_tx, slots_tx)
    }

    #[tokio::test]
    async fn node_set_back_to_active_after_drain_accepts_turns_again() {
        struct Parked;
        impl TurnExecutor for Parked {
            fn execute_turn<'a>(&'a self, _: TurnExecutionContext) -> BoxTurnFuture<'a> {
                Box::pin(std::future::pending())
            }
        }
        let node = NodeLinkClient::new(
            NodeLinkConfig::new("http://127.0.0.1", "vrn_drain_fixture", "node"),
            Arc::new(Parked),
        )
        .unwrap();
        let (drained_tx, drained_rx) = watch::channel(false);
        let (slots_tx, _) = watch::channel(0);
        let mut state = SessionState::new(drained_tx, slots_tx);
        let mut tunnels = BTreeMap::new();
        let (internal_tx, _internal_rx) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Message>();
        let mut ws = Box::pin(futures_util::sink::unfold(out_tx, |tx, msg| async move {
            let _ = tx.send(msg);
            Ok::<_, tokio_tungstenite::tungstenite::Error>(tx)
        }));

        let frames = [
            ServerFrame::DrainNode {
                admin_state: NodeAdminState::Draining,
                grace_period_secs: None,
                reason: None,
            },
            ServerFrame::HeartbeatAck {
                admin_state: NodeAdminState::Active,
                ac_only: false,
                lease_ttl_secs: 30,
                server_time: String::new(),
            },
            ServerFrame::AssignTurn {
                lease_id: "lease-1".into(),
                lease_ttl_secs: 30,
                spec: Box::new(PreparedTurnSpec {
                    run_id: "run-1".into(),
                    turn_id: "turn-1".into(),
                    seq: 1,
                    isolation: ISOLATION_MICROVM.into(),
                    ..Default::default()
                }),
            },
        ];
        for frame in frames {
            if matches!(frame, ServerFrame::AssignTurn { .. }) {
                assert!(
                    !*drained_rx.borrow(),
                    "undrained node still reports drained"
                );
            }
            node.handle_server_frame(
                frame,
                &mut state,
                &mut tunnels,
                &internal_tx,
                &cancel,
                &mut ws,
            )
            .await
            .unwrap();
        }
        let Ok(Message::Text(raw)) = out_rx.try_recv() else {
            panic!("the assignment got no reply");
        };
        let reply: ClientFrame = serde_json::from_str(&raw).unwrap();
        assert!(
            matches!(reply, ClientFrame::LeaseAccept { ref turn_id, .. } if turn_id == "turn-1"),
            "{reply:?}"
        );
        cancel.cancel();
    }

    /// Rotated logins go to a server that saves them as soon as the link
    /// sends anything, not with the next settled turn; an older server gets
    /// none (they ride `TurnComplete` as before); a failed send hands them
    /// back for the next connection.
    #[tokio::test]
    async fn rotated_logins_reach_a_server_that_saves_them_without_a_turn() {
        #[derive(Default)]
        struct Outbox {
            pending: std::sync::Mutex<Vec<vesper_node_proto::RefreshedLogin>>,
        }
        impl TurnExecutor for Outbox {
            fn execute_turn<'a>(&'a self, _: TurnExecutionContext) -> BoxTurnFuture<'a> {
                panic!("no turn expected")
            }
            fn take_refreshed_logins(&self, ws: &str) -> Vec<vesper_node_proto::RefreshedLogin> {
                assert_eq!(ws, "ws-1");
                std::mem::take(&mut *self.pending.lock().unwrap())
            }
            fn return_refreshed_logins(&self, logins: Vec<vesper_node_proto::RefreshedLogin>) {
                self.pending.lock().unwrap().extend(logins);
            }
        }
        let login = vesper_node_proto::RefreshedLogin {
            harness: "claude-code".into(),
            scope: "ws-1".into(),
            login: "rotated-login".into(),
        };
        let outbox = Arc::new(Outbox::default());
        outbox.pending.lock().unwrap().push(login.clone());
        let node = NodeLinkClient::new(
            NodeLinkConfig::new("http://127.0.0.1", "vrn_login_fixture", "node"),
            Arc::clone(&outbox) as Arc<dyn TurnExecutor>,
        )
        .unwrap();
        let mut state = session();
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Message>();
        let mut ws = Box::pin(futures_util::sink::unfold(out_tx, |tx, msg| async move {
            let _ = tx.send(msg);
            Ok::<_, tokio_tungstenite::tungstenite::Error>(tx)
        }));

        node.send_refreshed_logins(&mut state, &mut ws)
            .await
            .unwrap();
        assert!(out_rx.try_recv().is_err(), "an older server gets no frame");
        assert_eq!(
            outbox.pending.lock().unwrap().len(),
            1,
            "kept for TurnComplete"
        );

        state.login_workspace = Some("ws-1".into());
        node.send_refreshed_logins(&mut state, &mut ws)
            .await
            .unwrap();
        let Ok(Message::Text(raw)) = out_rx.try_recv() else {
            panic!("no RefreshedLogins frame");
        };
        assert_eq!(
            serde_json::from_str::<ClientFrame>(&raw).unwrap(),
            ClientFrame::RefreshedLogins {
                logins: vec![login.clone()],
                seq: None
            }
        );
        node.send_refreshed_logins(&mut state, &mut ws)
            .await
            .unwrap();
        assert!(out_rx.try_recv().is_err(), "each login is sent once");

        outbox.pending.lock().unwrap().push(login.clone());
        let mut broken = Box::pin(futures_util::sink::unfold((), |(), _msg: Message| async {
            Err::<(), _>(tokio_tungstenite::tungstenite::Error::ConnectionClosed)
        }));
        assert!(
            node.send_refreshed_logins(&mut state, &mut broken)
                .await
                .is_err()
        );
        assert_eq!(
            *outbox.pending.lock().unwrap(),
            vec![login.clone()],
            "a failed send hands the login back"
        );

        // A server that acknowledges logins gets numbered frames, and a login
        // stays the node's until its outcome arrives: a failed save is sent
        // again, a refused or saved one is settled.
        state.server_acks_logins = true;
        node.send_refreshed_logins(&mut state, &mut ws)
            .await
            .unwrap();
        let Ok(Message::Text(raw)) = out_rx.try_recv() else {
            panic!("no numbered RefreshedLogins frame");
        };
        let ClientFrame::RefreshedLogins { seq: Some(seq), .. } =
            serde_json::from_str::<ClientFrame>(&raw).unwrap()
        else {
            panic!("frame is not numbered: {raw}");
        };
        assert!(outbox.pending.lock().unwrap().is_empty());
        assert_eq!(state.unacked_logins.get(&seq), Some(&vec![login.clone()]));
        let outcome = |status| RefreshedLoginOutcome {
            harness: login.harness.clone(),
            scope: login.scope.clone(),
            status,
            reason: None,
        };
        node.handle_refreshed_logins_ack(&mut state, seq, &[outcome(RefreshedLoginStatus::Failed)]);
        assert!(state.unacked_logins.is_empty());
        assert_eq!(
            *outbox.pending.lock().unwrap(),
            vec![login.clone()],
            "a failed save goes back for the next send"
        );

        node.send_refreshed_logins(&mut state, &mut ws)
            .await
            .unwrap();
        let seq2 = *state.unacked_logins.keys().next().expect("numbered again");
        assert_ne!(seq2, seq, "each frame has its own number");
        node.handle_refreshed_logins_ack(&mut state, seq, &[outcome(RefreshedLoginStatus::Failed)]);
        assert!(
            outbox.pending.lock().unwrap().is_empty(),
            "an old frame's ack settles nothing"
        );
        node.handle_refreshed_logins_ack(
            &mut state,
            seq2,
            &[outcome(RefreshedLoginStatus::Refused)],
        );
        assert!(state.unacked_logins.is_empty());
        assert!(
            outbox.pending.lock().unwrap().is_empty(),
            "a refused login is not sent again"
        );

        node.send_refreshed_logins(&mut state, &mut ws)
            .await
            .unwrap();
        assert!(state.unacked_logins.is_empty(), "nothing left to send");
        outbox.pending.lock().unwrap().push(login.clone());
        node.send_refreshed_logins(&mut state, &mut ws)
            .await
            .unwrap();
        let seq3 = *state.unacked_logins.keys().next().expect("sent");
        node.handle_refreshed_logins_ack(&mut state, seq3, &[]);
        assert_eq!(
            *outbox.pending.lock().unwrap(),
            vec![login],
            "a login the server didn't report on is sent again"
        );
    }

    /// A shutdown reads back the running VMs' logins and sends them before
    /// `Close`: the VMs stop only after the link is gone, so a rotation left
    /// for the next heartbeat never reaches the server.
    #[tokio::test]
    async fn shutdown_sends_the_running_vms_logins_before_close() {
        #[derive(Default)]
        struct Running {
            in_vm: std::sync::Mutex<Option<vesper_node_proto::RefreshedLogin>>,
            pending: std::sync::Mutex<Vec<vesper_node_proto::RefreshedLogin>>,
        }
        impl TurnExecutor for Running {
            fn execute_turn<'a>(&'a self, _: TurnExecutionContext) -> BoxTurnFuture<'a> {
                panic!("no turn expected")
            }
            fn take_refreshed_logins(&self, _: &str) -> Vec<vesper_node_proto::RefreshedLogin> {
                std::mem::take(&mut *self.pending.lock().unwrap())
            }
            fn collect_logins_before_shutdown(
                &self,
            ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
                Box::pin(async {
                    let read = self.in_vm.lock().unwrap().take();
                    self.pending.lock().unwrap().extend(read);
                })
            }
        }
        let login = vesper_node_proto::RefreshedLogin {
            harness: "claude-code".into(),
            scope: "ws-1".into(),
            login: "rotated-in-the-vm".into(),
        };
        let exec = Arc::new(Running::default());
        *exec.in_vm.lock().unwrap() = Some(login.clone());
        let node = NodeLinkClient::new(
            NodeLinkConfig::new("http://127.0.0.1", "vrn_shutdown_fixture", "node"),
            Arc::clone(&exec) as Arc<dyn TurnExecutor>,
        )
        .unwrap();
        let mut state = session();
        state.login_workspace = Some("ws-1".into());
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Message>();
        let mut ws = Box::pin(futures_util::sink::unfold(out_tx, |tx, msg| async move {
            let _ = tx.send(msg);
            Ok::<_, tokio_tungstenite::tungstenite::Error>(tx)
        }));

        node.close_for_shutdown(&mut state, &mut ws).await;

        let Ok(Message::Text(raw)) = out_rx.try_recv() else {
            panic!("no RefreshedLogins frame before Close");
        };
        assert_eq!(
            serde_json::from_str::<ClientFrame>(&raw).unwrap(),
            ClientFrame::RefreshedLogins {
                logins: vec![login],
                seq: None
            }
        );
        assert!(
            matches!(out_rx.try_recv(), Ok(Message::Close(None))),
            "Close comes last"
        );
    }

    #[tokio::test]
    async fn latest_preparation_waits_for_the_idle_slot_and_real_work_clears_both() {
        struct Idle;
        impl TurnExecutor for Idle {
            fn execute_turn<'a>(&'a self, _: TurnExecutionContext) -> BoxTurnFuture<'a> {
                panic!("no turn expected")
            }
        }
        let node = NodeLinkClient::new(
            NodeLinkConfig::new("http://127.0.0.1", "vrn_prepare_fixture", "node"),
            Arc::new(Idle),
        )
        .unwrap();
        let mut state = session();
        let cancel = CancellationToken::new();
        let hint = |name: &str| {
            Box::new(PreparedTurnSpec {
                run_id: name.into(),
                chat_id: Some(name.into()),
                seq: 1,
                instant_chat: true,
                isolation: ISOLATION_MICROVM.into(),
                ..Default::default()
            })
        };
        node.prepare_chat(&mut state, hint("default"), &cancel);
        assert!(state.preparation.is_some());
        node.prepare_chat(&mut state, hint("persona"), &cancel);
        node.prepare_chat(&mut state, hint("effort"), &cancel);
        let mut bad = hint("invalid");
        bad.prompt = "unsent".into();
        node.prepare_chat(&mut state, bad, &cancel);
        assert_eq!(state.pending_preparation.as_ref().unwrap().run_id, "effort");
        state.stop_preparation().await;
        assert!(state.preparation.is_none() && state.pending_preparation.is_none());
        running(&mut state, "turn", "lease");
        node.prepare_chat(&mut state, hint("busy"), &cancel);
        assert!(state.preparation.is_none() && state.pending_preparation.is_none());
    }

    fn running(state: &mut SessionState, turn_id: &str, lease_id: &str) {
        let (steer_tx, _) = mpsc::unbounded_channel();
        state.active_turns.insert(
            turn_id.to_string(),
            ActiveTurnHandle {
                lease_id: lease_id.to_string(),
                cancel: CancellationToken::new(),
                subagents_cancel: CancellationToken::new(),
                steer_tx,
            },
        );
    }

    fn text(delta: &str) -> RunnerTurnEvent {
        RunnerTurnEvent::TextDelta {
            delta: delta.to_string(),
        }
    }

    fn lease_of(frame: &ClientFrame) -> &str {
        match frame {
            ClientFrame::TurnEvents { lease_id, .. }
            | ClientFrame::TurnComplete { lease_id, .. } => lease_id,
            _ => "",
        }
    }

    #[test]
    fn the_batch_buffer_is_bounded() {
        let mut buf = TurnBatchBuffer::new();
        for i in 0..(MAX_UNACKED_BATCHES_PER_TURN + 10) {
            buf.record_events("t1", "l1", vec![text(&i.to_string())]);
        }
        assert_eq!(buf.unacked_batches.len(), MAX_UNACKED_BATCHES_PER_TURN);
        // The oldest batches went first.
        assert_eq!(buf.unacked_batches.keys().next().copied(), Some(11));
    }

    #[test]
    fn rejected_batches_are_resent_then_retired() {
        let mut state = session();
        running(&mut state, "t1", "l1");
        state.enqueue_turn_event("t1", "l1", text("a"));

        // Rejected while the lease is live: resent on the next tick, until
        // the server has rejected it MAX_BATCH_REJECTIONS times.
        for _ in 1..MAX_BATCH_REJECTIONS {
            state.handle_turn_events_ack("t1", 1, false);
            assert_eq!(state.take_batch_resends().len(), 1);
            assert!(
                state.take_batch_resends().is_empty(),
                "resent once per tick"
            );
        }
        state.handle_turn_events_ack("t1", 1, false);
        assert!(state.take_batch_resends().is_empty());
        assert!(state.turn_buffers["t1"].unacked_batches.is_empty());

        // A batch of a lease this node no longer holds is retired at once.
        state.enqueue_turn_event("t1", "l1", text("b"));
        state.active_turns.remove("t1");
        state.handle_turn_events_ack("t1", 2, false);
        assert!(state.take_batch_resends().is_empty());
        assert!(state.turn_buffers["t1"].unacked_batches.is_empty());
    }

    #[test]
    fn a_reassigned_turn_reports_under_its_new_lease() {
        let mut state = session();
        running(&mut state, "t1", "old");
        state.enqueue_turn_event("t1", "old", text("a"));
        // What handle_assign_turn does on an idempotent re-assignment.
        if let Some(active) = state.active_turns.get_mut("t1") {
            active.lease_id = "new".into();
        }
        if let Some(buf) = state.turn_buffers.get_mut("t1") {
            buf.relabel("new");
        }
        // Executor messages still carry the lease the turn started under.
        let frame = state.enqueue_turn_event("t1", "old", text("b"));
        assert_eq!(frame.as_ref().map(lease_of), Some("new"));
        assert!(
            state.turn_buffers["t1"]
                .unacked_batches
                .values()
                .all(|f| lease_of(f) == "new")
        );
        assert_eq!(
            state.running_leases(),
            vec![RunningLease {
                turn_id: "t1".into(),
                lease_id: "new".into()
            }]
        );
        state.enqueue_turn_settlement(
            "t1".into(),
            "r1".into(),
            "old".into(),
            Err(NodeError::Cancelled),
        );
        assert_eq!(
            state.pending_settlements.back().map(lease_of),
            Some("new"),
            "the settlement names the current lease"
        );
    }

    #[test]
    fn completions_are_held_and_reported_until_acked() {
        let mut state = session();
        state.server_acks_completions = true;
        running(&mut state, "t1", "l1");
        state.enqueue_turn_settlement(
            "t1".into(),
            "r1".into(),
            "l1".into(),
            Err(NodeError::Cancelled),
        );
        let frame = state.pending_settlements.pop_front();
        assert!(matches!(frame, Some(ClientFrame::TurnComplete { .. })));
        if let Some(frame) = &frame {
            state.hold_for_ack(frame);
            state.hold_for_ack(frame);
        }
        assert_eq!(state.unacked_completion_frames().len(), 1, "held once");
        // Not yet due; due once COMPLETION_RESEND_AFTER has passed, then
        // not again until another interval.
        let now = std::time::Instant::now();
        assert!(state.take_due_completion_resends(now).is_empty());
        let later = now + COMPLETION_RESEND_AFTER + Duration::from_secs(1);
        assert_eq!(state.take_due_completion_resends(later).len(), 1);
        assert!(state.take_due_completion_resends(later).is_empty());
        // The node still reports the lease so a new server session can
        // re-adopt and settle it.
        assert_eq!(
            state.running_leases(),
            vec![RunningLease {
                turn_id: "t1".into(),
                lease_id: "l1".into()
            }]
        );
    }

    #[test]
    fn unknown_server_frames_are_skipped() {
        assert!(parse_server_frame(r#"{"type":"from_the_future","x":1}"#).is_none());
        assert!(parse_server_frame("not json").is_none());
        assert!(matches!(
            parse_server_frame(r#"{"type":"turn_complete_ack","turn_id":"t","lease_id":"l"}"#),
            Some(ServerFrame::TurnCompleteAck { .. })
        ));
    }

    #[test]
    fn drained_waits_for_pending_settlements_unacked_completions_and_active_jobs() {
        let mut state = session();
        let drained_rx = state.drained_tx.subscribe();
        state.server_acks_completions = true;
        running(&mut state, "t1", "l1");

        // Enter draining while t1 is still active: not drained.
        state.set_admin_state(NodeAdminState::Draining);
        assert!(!*drained_rx.borrow());

        // Turn settles into pending_settlements: active_turns is empty, but
        // settlement has neither been flushed nor acknowledged yet!
        state.enqueue_turn_settlement(
            "t1".into(),
            "r1".into(),
            "l1".into(),
            Ok(TurnSettlement {
                commit_sha: Some("abc123".into()),
                checkpoint_branch: Some("chat/cp".into()),
                ..TurnSettlement::default()
            }),
        );
        assert!(state.active_turns.is_empty());
        assert!(
            !*drained_rx.borrow(),
            "must not report drained before pending_settlements flush and TurnCompleteAck"
        );

        // Simulate flushing pending_settlements into unacked_completions.
        while let Some(sent) = state.pending_settlements.pop_front() {
            state.hold_for_ack(&sent);
        }
        state.sync_gauges();
        assert!(
            !*drained_rx.borrow(),
            "must not report drained while waiting for TurnCompleteAck"
        );

        // Simulate a post-turn PushStage job starting while draining.
        state.active_turn_jobs.insert("push-1".into());
        state.sync_gauges();

        // Server acks TurnComplete, but PushStage is still in flight -> still not drained!
        state.unacked_completions.remove("t1");
        state.sync_gauges();
        assert!(
            !*drained_rx.borrow(),
            "must not report drained while a TurnJobRequest (e.g. PushStage) is running"
        );

        // PushStage finishes and flushes -> NOW drained becomes true!
        state.active_turn_jobs.remove("push-1");
        state.sync_gauges();
        assert!(*drained_rx.borrow());

        // Returning the node to Active resets drained back to false.
        state.set_admin_state(NodeAdminState::Active);
        assert!(!*drained_rx.borrow());
    }
}

#[cfg(test)]
mod close_frame_tests {
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

    use super::*;

    fn frame(code: u16, reason: &str) -> CloseFrame {
        CloseFrame {
            code: CloseCode::from(code),
            reason: reason.into(),
        }
    }

    #[test]
    fn superseded_close_is_fatal_and_others_reconnect_with_their_code() {
        let superseded = close_frame_error(Some(&frame(
            NODE_CLOSE_SUPERSEDED,
            vesper_node_proto::NODE_CLOSE_SUPERSEDED_REASON,
        )));
        assert!(
            matches!(&superseded, NodeError::Superseded(r) if r.contains("another runner")),
            "{superseded:?}"
        );
        assert!(matches!(
            close_frame_error(Some(&frame(NODE_CLOSE_SUPERSEDED, ""))),
            NodeError::Superseded(_)
        ));

        let idle = close_frame_error(Some(&frame(1001, "idle timeout")));
        assert!(
            matches!(&idle, NodeError::WebSocket(m) if m == "server closed WebSocket (1001: idle timeout)"),
            "{idle:?}"
        );
        assert!(matches!(
            close_frame_error(None),
            NodeError::WebSocket(m) if m == "server closed WebSocket"
        ));
    }
}
