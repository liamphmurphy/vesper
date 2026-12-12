//! Outbound WebSocket Node Link client (`NodeLinkClient`) for Zero-DB Plane 2
//! compute nodes (`WS /api/v1/runner-nodes/ws`).
//!
//! Handles `NodeHello` / `Welcome` handshake, periodic `Heartbeat` frames,
//! `AssignTurn` task spawning with `CancelTurn` (`CancellationToken`) and
//! `SteerTurn` channels, monotonic `batch_seq` `TurnEvents` buffering and
//! automatic unacked batch replay across WebSocket reconnects, `TurnCheckpoint`
//! and `TurnComplete` settlement, `DrainNode` graceful eviction, and multiplexed
//! reverse loopback TCP tunnels (`TunnelOpen`, binary `TunnelDataHeader`, and
//! `TunnelClose`).

use std::collections::{BTreeMap, VecDeque};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use chrono::Utc;
use futures_util::{SinkExt as _, StreamExt as _};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_util::sync::CancellationToken;
use url::Url;
use vesper_proto::local_runner::{LocalTurnEvent, LocalTurnUsage};
use vesper_proto::runner_node::{
    ClientFrame, DEFAULT_NODE_HEARTBEAT_INTERVAL_SECS, NodeAdminState, NodeDiskStats,
    NodePowerState, PreparedTurnSpec, RUNNER_NODE_PROTOCOL_VERSION, RUNNER_NODE_WS_PATH,
    ServerFrame, TunnelClose, TunnelDataHeader, TunnelOpen, TurnEventItem, WorkloadState,
};

use crate::enroll::{default_node_backends, detect_hostname, validate_node_token};
use crate::error::NodeError;
pub use crate::executor::{
    BoxTurnFuture, ProcessTurnExecutor, ProcessTurnExecutorConfig, TurnExecutionContext,
    TurnExecutor, TurnSettlement,
};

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
    pub version: String,
    pub reconnect_delay: Duration,
    pub max_reconnect_delay: Duration,
    pub heartbeat_override: Option<Duration>,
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
            version: env!("CARGO_PKG_VERSION").to_string(),
            reconnect_delay: Duration::from_millis(200),
            max_reconnect_delay: Duration::from_secs(5),
            heartbeat_override: None,
        }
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
    steer_tx: mpsc::UnboundedSender<String>,
}

struct TurnBatchBuffer {
    next_batch_seq: u64,
    next_item_seq: u64,
    completed: bool,
    unacked_batches: BTreeMap<u64, ClientFrame>,
}

impl TurnBatchBuffer {
    fn new() -> Self {
        Self {
            next_batch_seq: 1,
            next_item_seq: 1,
            completed: false,
            unacked_batches: BTreeMap::new(),
        }
    }

    fn record_events(
        &mut self,
        turn_id: &str,
        lease_id: &str,
        events: Vec<LocalTurnEvent>,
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
        Some(frame)
    }

    fn ack(&mut self, batch_seq: u64, accepted: bool) {
        if accepted {
            self.unacked_batches.remove(&batch_seq);
        }
    }

    fn can_retire(&self) -> bool {
        self.completed && self.unacked_batches.is_empty()
    }
}

struct ActiveTunnelHandle {
    inbound_tx: mpsc::UnboundedSender<(TunnelDataHeader, Bytes)>,
    cancel: CancellationToken,
}

enum InternalMsg {
    TurnEvent {
        turn_id: String,
        lease_id: String,
        event: LocalTurnEvent,
    },
    TurnSettled {
        turn_id: String,
        run_id: String,
        lease_id: String,
        result: Result<TurnSettlement, NodeError>,
    },
    TunnelText(ClientFrame),
    TunnelBinary(Vec<u8>),
    TunnelClosed {
        tunnel_id: String,
    },
}

struct SessionState {
    active_turns: BTreeMap<String, ActiveTurnHandle>,
    turn_buffers: BTreeMap<String, TurnBatchBuffer>,
    pending_settlements: VecDeque<ClientFrame>,
    admin_state: NodeAdminState,
    draining: bool,
    drained_tx: watch::Sender<bool>,
    active_slots_tx: watch::Sender<u32>,
}

impl SessionState {
    fn new(drained_tx: watch::Sender<bool>, active_slots_tx: watch::Sender<u32>) -> Self {
        Self {
            active_turns: BTreeMap::new(),
            turn_buffers: BTreeMap::new(),
            pending_settlements: VecDeque::new(),
            admin_state: NodeAdminState::Active,
            draining: false,
            drained_tx,
            active_slots_tx,
        }
    }

    fn sync_gauges(&self) {
        let slots = u32::try_from(self.active_turns.len()).unwrap_or(u32::MAX);
        let _ = self.active_slots_tx.send(slots);
        if self.draining && self.active_turns.is_empty() {
            let _ = self.drained_tx.send(true);
        }
    }

    fn enqueue_turn_event(
        &mut self,
        turn_id: &str,
        lease_id: &str,
        event: LocalTurnEvent,
    ) -> Option<ClientFrame> {
        let buf = self
            .turn_buffers
            .entry(turn_id.to_string())
            .or_insert_with(TurnBatchBuffer::new);
        buf.record_events(turn_id, lease_id, vec![event])
    }

    fn enqueue_turn_settlement(
        &mut self,
        turn_id: String,
        run_id: String,
        lease_id: String,
        result: Result<TurnSettlement, NodeError>,
    ) {
        self.active_turns.remove(&turn_id);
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
                usage: LocalTurnUsage::default(),
                final_text: String::new(),
                checkpoint_branch: None,
                commit_sha: None,
                checkpoint_error: None,
                error: Some("cancelled".to_string()),
            },
            Err(err) => TurnSettlement {
                session_id: None,
                exit_code: Some(1),
                usage: LocalTurnUsage::default(),
                final_text: String::new(),
                checkpoint_branch: None,
                commit_sha: None,
                checkpoint_error: None,
                error: Some(err.to_string()),
            },
        };

        self.pending_settlements
            .push_back(ClientFrame::TurnCheckpoint {
                turn_id: turn_id.clone(),
                run_id: run_id.clone(),
                lease_id: lease_id.clone(),
                checkpoint_branch: settlement.checkpoint_branch.clone(),
                commit_sha: settlement.commit_sha,
                error: settlement.checkpoint_error,
            });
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
            });

        self.sync_gauges();
    }
}

/// Outbound WebSocket Node Link client connecting Plane 2 compute runners to Plane 1.
pub struct NodeLinkClient {
    config: NodeLinkConfig,
    ws_url: Url,
    executor: Arc<dyn TurnExecutor>,
    drained_tx: watch::Sender<bool>,
    drained_rx: watch::Receiver<bool>,
    active_slots_tx: watch::Sender<u32>,
    active_slots_rx: watch::Receiver<u32>,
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
        let (drained_tx, drained_rx) = watch::channel(false);
        let (active_slots_tx, active_slots_rx) = watch::channel(0u32);
        Ok(Self {
            config: cfg,
            ws_url,
            executor,
            drained_tx,
            drained_rx,
            active_slots_tx,
            active_slots_rx,
        })
    }

    /// Subscribes to drain completion (`true` once the node enters draining mode
    /// and `active_slots` reaches `0`).
    #[must_use]
    pub fn subscribe_drained(&self) -> watch::Receiver<bool> {
        self.drained_rx.clone()
    }

    /// Subscribes to the live active turn slot count on this node.
    #[must_use]
    pub fn subscribe_active_slots(&self) -> watch::Receiver<u32> {
        self.active_slots_rx.clone()
    }

    /// Resolved WebSocket endpoint URL (`ws(s)://.../api/v1/runner-nodes/ws`).
    #[must_use]
    pub fn ws_url(&self) -> &Url {
        &self.ws_url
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

            match connect_res {
                Ok(()) => {
                    cancel_all_turns(&mut state);
                    return Ok(());
                }
                Err(NodeError::Auth(msg)) => {
                    cancel_all_turns(&mut state);
                    return Err(NodeError::Auth(msg));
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
            capabilities: self.config.capabilities.clone(),
            slot_limit: self.config.slot_limit,
            active_slots,
            power_state: self.config.power_state,
            ac_only: self.config.ac_only,
            tailscale_addrs: self.config.tailscale_addrs.clone(),
            disk_stats: self.config.disk_stats.clone(),
            version: self.config.version.clone(),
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
                workspace_id: _,
                admin_state,
                heartbeat_interval_secs,
                lease_ttl_secs: _,
                server_time: _,
            } => {
                state.admin_state = admin_state;
                if admin_state == NodeAdminState::Draining {
                    state.draining = true;
                }
                state.sync_gauges();
                if heartbeat_interval_secs == 0 {
                    DEFAULT_NODE_HEARTBEAT_INTERVAL_SECS
                } else {
                    heartbeat_interval_secs
                }
            }
            other => {
                return Err(NodeError::Protocol(format!(
                    "expected ServerFrame::Welcome after NodeHello, got {other:?}"
                )));
            }
        };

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

        // Flush any TurnCheckpoint / TurnComplete settlements buffered while disconnected.
        flush_pending_settlements(&mut ws_write, state).await?;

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
                        let _ = ws_write.send(Message::Close(None)).await;
                        return Ok(());
                    }
                    _ = heartbeat.tick() => {
                        let hb = self.build_heartbeat(state);
                        send_client_frame(&mut ws_write, &hb).await?;
                    }
                    maybe_internal = internal_rx.recv() => {
                        if let Some(msg) = maybe_internal {
                            handle_internal_msg(msg, state, &mut tunnels, &mut ws_write).await?;
                        }
                    }
                    maybe_ws = ws_read.next() => {
                        match maybe_ws {
                            Some(Ok(Message::Text(txt))) => {
                                let frame: ServerFrame = serde_json::from_str(&txt)?;
                                self.handle_server_frame(
                                    frame,
                                    state,
                                    &mut tunnels,
                                    internal_tx,
                                    &mut ws_write,
                                )
                                .await?;
                            }
                            Some(Ok(Message::Binary(bin))) => {
                                match decode_tunnel_binary_frame(&bin) {
                                    Ok((hdr, payload)) => {
                                        if let Some(tun) = tunnels.get(&hdr.tunnel_id) {
                                            let _ = tun.inbound_tx.send((hdr, payload));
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
                            Some(Ok(Message::Close(_))) | None => {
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

        loop_res
    }

    fn build_heartbeat(&self, state: &SessionState) -> ClientFrame {
        let active_slots = u32::try_from(state.active_turns.len()).unwrap_or(u32::MAX);
        let running_turn_ids = state.active_turns.keys().cloned().collect();
        ClientFrame::Heartbeat {
            node_id: self.config.node_id.clone(),
            active_slots,
            slot_limit: self.config.slot_limit,
            power_state: self.config.power_state,
            ac_only: self.config.ac_only,
            disk_stats: self.config.disk_stats.clone(),
            running_turn_ids,
            tailscale_addrs: self.config.tailscale_addrs.clone(),
            capabilities: self.config.capabilities.clone(),
        }
    }

    async fn handle_server_frame<S>(
        &self,
        frame: ServerFrame,
        state: &mut SessionState,
        tunnels: &mut BTreeMap<String, ActiveTunnelHandle>,
        internal_tx: &mpsc::UnboundedSender<InternalMsg>,
        ws_write: &mut S,
    ) -> Result<(), NodeError>
    where
        S: futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
    {
        match frame {
            ServerFrame::Welcome { admin_state, .. }
            | ServerFrame::HeartbeatAck { admin_state, .. } => {
                state.admin_state = admin_state;
                if admin_state == NodeAdminState::Draining {
                    state.draining = true;
                }
                state.sync_gauges();
                Ok(())
            }
            ServerFrame::AssignTurn {
                lease_id,
                lease_ttl_secs: _,
                spec,
            } => {
                self.handle_assign_turn(lease_id, *spec, state, internal_tx, ws_write)
                    .await
            }
            ServerFrame::TurnEventsAck {
                turn_id,
                batch_seq,
                accepted,
            } => {
                if let Some(buf) = state.turn_buffers.get_mut(&turn_id) {
                    buf.ack(batch_seq, accepted);
                    if buf.can_retire() {
                        state.turn_buffers.remove(&turn_id);
                    }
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
            ServerFrame::ManageWorkload { action: _, spec } => {
                let status = ClientFrame::WorkloadStatus {
                    workload_id: spec.workload_id,
                    kind: spec.kind,
                    state: WorkloadState::Failed,
                    endpoints: BTreeMap::new(),
                    message: Some("workload supervisor not enabled on this node".to_string()),
                };
                send_client_frame(ws_write, &status).await
            }
            ServerFrame::DrainNode {
                admin_state,
                grace_period_secs: _,
                reason: _,
            } => {
                state.admin_state = admin_state;
                if admin_state == NodeAdminState::Draining {
                    state.draining = true;
                }
                state.sync_gauges();
                Ok(())
            }
            ServerFrame::TunnelOpen(open) => {
                spawn_reverse_loopback_tunnel(open, tunnels, internal_tx, ws_write).await
            }
            ServerFrame::TunnelClose(close) => {
                if let Some(tun) = tunnels.remove(&close.tunnel_id) {
                    tun.cancel.cancel();
                }
                Ok(())
            }
            ServerFrame::TurnJobRequest(req) => {
                let res = ClientFrame::TurnJobResult(vesper_proto::runner_node::TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: req.kind,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some("turn job handler not configured".to_string()),
                });
                send_client_frame(ws_write, &res).await
            }
        }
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

        if state.draining || state.admin_state == NodeAdminState::Draining {
            let reject = ClientFrame::LeaseReject {
                turn_id,
                run_id,
                lease_id,
                reason: "node is draining".to_string(),
                retryable: true,
            };
            return send_client_frame(ws_write, &reject).await;
        }

        if self.config.ac_only && self.config.power_state == NodePowerState::Battery {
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

        if state.active_turns.contains_key(&turn_id) {
            // Idempotent re-assignment for an already active turn on this node.
            let accept = ClientFrame::LeaseAccept {
                turn_id,
                run_id,
                lease_id,
            };
            return send_client_frame(ws_write, &accept).await;
        }

        let accept = ClientFrame::LeaseAccept {
            turn_id: turn_id.clone(),
            run_id: run_id.clone(),
            lease_id: lease_id.clone(),
        };
        send_client_frame(ws_write, &accept).await?;

        let cancel = CancellationToken::new();
        let (steer_tx, steer_rx) = mpsc::unbounded_channel::<String>();
        let (event_tx, mut event_rx) = mpsc::unbounded_channel::<LocalTurnEvent>();

        state.active_turns.insert(
            turn_id.clone(),
            ActiveTurnHandle {
                lease_id: lease_id.clone(),
                cancel: cancel.clone(),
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

            let result = executor.execute_turn(exec_ctx).await;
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
            InternalMsg::TunnelText(_)
            | InternalMsg::TunnelBinary(_)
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
        InternalMsg::TunnelText(frame) => send_client_frame(ws_write, &frame).await,
        InternalMsg::TunnelBinary(bytes) => {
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
        state.pending_settlements.pop_front();
    }
    Ok(())
}

async fn send_client_frame<S>(ws_write: &mut S, frame: &ClientFrame) -> Result<(), NodeError>
where
    S: futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    let raw = serde_json::to_string(frame)?;
    ws_write.send(Message::Text(raw.into())).await?;
    Ok(())
}

async fn spawn_reverse_loopback_tunnel<S>(
    open: TunnelOpen,
    tunnels: &mut BTreeMap<String, ActiveTunnelHandle>,
    internal_tx: &mpsc::UnboundedSender<InternalMsg>,
    ws_write: &mut S,
) -> Result<(), NodeError>
where
    S: futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    let tunnel_id = open.tunnel_id.clone();
    if !is_loopback_target_host(&open.target_host) || open.target_port == 0 {
        let reject = ClientFrame::TunnelOpenAck {
            tunnel_id,
            accepted: false,
            error: Some(format!(
                "refused non-loopback or invalid tunnel target {}:{}",
                open.target_host, open.target_port
            )),
        };
        return send_client_frame(ws_write, &reject).await;
    }

    let clean_host = open
        .target_host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    let connect_res = tokio::time::timeout(
        Duration::from_secs(5),
        TcpStream::connect((clean_host.as_str(), open.target_port)),
    )
    .await;

    let stream = match connect_res {
        Ok(Ok(s)) => s,
        Ok(Err(err)) => {
            let ack = ClientFrame::TunnelOpenAck {
                tunnel_id,
                accepted: false,
                error: Some(err.to_string()),
            };
            return send_client_frame(ws_write, &ack).await;
        }
        Err(_) => {
            let ack = ClientFrame::TunnelOpenAck {
                tunnel_id,
                accepted: false,
                error: Some("loopback TCP connect timed out".to_string()),
            };
            return send_client_frame(ws_write, &ack).await;
        }
    };

    let ack = ClientFrame::TunnelOpenAck {
        tunnel_id: tunnel_id.clone(),
        accepted: true,
        error: None,
    };
    send_client_frame(ws_write, &ack).await?;

    let (mut tcp_read, mut tcp_write) = stream.into_split();
    let (inbound_tx, mut inbound_rx) = mpsc::unbounded_channel::<(TunnelDataHeader, Bytes)>();
    let cancel = CancellationToken::new();

    if let Some(prev) = tunnels.insert(
        tunnel_id.clone(),
        ActiveTunnelHandle {
            inbound_tx,
            cancel: cancel.clone(),
        },
    ) {
        prev.cancel.cancel();
    }

    let cancel_writer = cancel.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = cancel_writer.cancelled() => {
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

    let tx_reader = internal_tx.clone();
    tokio::spawn(async move {
        let mut seq: u64 = 1;
        let mut buf = vec![0u8; 32 * 1024];
        let mut close_reason = "eof".to_string();

        loop {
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
                                let _ = tx_reader.send(InternalMsg::TunnelBinary(bin));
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
                                let _ = tx_reader.send(InternalMsg::TunnelBinary(bin));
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
