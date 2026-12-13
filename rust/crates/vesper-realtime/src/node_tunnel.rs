//! Plane 1 <-> Plane 2 `NodeTunnelRouter`: multiplexes reverse TCP/HTTP/WS
//! tunnels (`TunnelOpen`, `TunnelOpenAck`, binary `TunnelDataHeader`, `TunnelClose`)
//! over active compute-node WebSocket links with zero inbound runner ports.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, oneshot};
use vesper_proto::runner_node::{
    ServerFrame, TunnelClose, TunnelDataHeader, TunnelOpen, TunnelProtocol,
};

/// Maximum serialized JSON byte size accepted for a [`TunnelDataHeader`].
pub const MAX_TUNNEL_HEADER_BYTES: usize = 64 * 1024;

/// Maximum payload chunk emitted per outgoing binary WebSocket tunnel frame.
pub const MAX_TUNNEL_CHUNK_BYTES: usize = 32 * 1024;

/// Bounded per-tunnel inbound frame queue capacity.
pub const DEFAULT_TUNNEL_CHANNEL_CAPACITY: usize = 512;

/// Safety cap on buffered HTTP response size in [`proxy_http_over_tunnel`] (32 MiB).
pub const MAX_TUNNEL_HTTP_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

/// Errors returned by [`NodeTunnelRouter`], [`TunnelDataHeaderExt`], and [`proxy_http_over_tunnel`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NodeTunnelError {
    #[error("node tunnel: compute node {0:?} is not connected")]
    NodeNotConnected(String),
    #[error("node tunnel: compute node {0:?} disconnected")]
    NodeDisconnected(String),
    #[error("node tunnel: tunnel id {0:?} is invalid or empty")]
    InvalidTunnelId(String),
    #[error("node tunnel: tunnel id {0:?} is already open")]
    DuplicateTunnelId(String),
    #[error("node tunnel: unknown or closed tunnel id {0:?}")]
    UnknownTunnel(String),
    #[error("node tunnel: timed out waiting for TunnelOpenAck on {tunnel_id:?}")]
    OpenTimeout { tunnel_id: String },
    #[error("node tunnel: compute node rejected tunnel {tunnel_id:?}: {reason}")]
    Rejected { tunnel_id: String, reason: String },
    #[error("node tunnel: inbound queue full for tunnel {tunnel_id:?}")]
    InboundQueueFull { tunnel_id: String },
    #[error(
        "node tunnel: out-of-order frame on {tunnel_id:?} (expected seq {expected}, got {got})"
    )]
    SequenceMismatch {
        tunnel_id: String,
        expected: u64,
        got: u64,
    },
    #[error("node tunnel: malformed binary tunnel frame: {0}")]
    InvalidFrame(String),
    #[error("node tunnel: HTTP proxy error: {0}")]
    InvalidHttp(String),
    #[error("node tunnel: I/O error: {0}")]
    Io(String),
}

impl From<io::Error> for NodeTunnelError {
    fn from(err: io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

/// Binary WebSocket framing extension for [`TunnelDataHeader`].
///
/// Wire layout:
/// `[4-byte big-endian header JSON length][UTF-8 JSON TunnelDataHeader][raw payload bytes]`
pub trait TunnelDataHeaderExt {
    /// Encodes `self` and `payload` into a single binary WebSocket frame.
    fn encode(&self, payload: &[u8]) -> Result<Vec<u8>, NodeTunnelError>;

    /// Decodes a binary WebSocket frame into its [`TunnelDataHeader`] and payload slice.
    fn decode(raw: &[u8]) -> Result<(TunnelDataHeader, &[u8]), NodeTunnelError>;
}

impl TunnelDataHeaderExt for TunnelDataHeader {
    fn encode(&self, payload: &[u8]) -> Result<Vec<u8>, NodeTunnelError> {
        encode_tunnel_data_frame(self, payload)
    }

    fn decode(raw: &[u8]) -> Result<(TunnelDataHeader, &[u8]), NodeTunnelError> {
        decode_tunnel_data_frame(raw)
    }
}

/// Encodes a [`TunnelDataHeader`] and raw `payload` into a binary WebSocket tunnel frame.
pub fn encode_tunnel_data_frame(
    header: &TunnelDataHeader,
    payload: &[u8],
) -> Result<Vec<u8>, NodeTunnelError> {
    if header.tunnel_id.trim().is_empty() {
        return Err(NodeTunnelError::InvalidTunnelId(header.tunnel_id.clone()));
    }
    let actual_len = u32::try_from(payload.len())
        .map_err(|_| NodeTunnelError::InvalidFrame("payload exceeds u32::MAX bytes".into()))?;
    if header.byte_len != actual_len {
        return Err(NodeTunnelError::InvalidFrame(format!(
            "header byte_len ({}) does not match payload length ({actual_len})",
            header.byte_len
        )));
    }

    let hdr_bytes = serde_json::to_vec(header)
        .map_err(|e| NodeTunnelError::InvalidFrame(format!("serialize header: {e}")))?;
    if hdr_bytes.is_empty() || hdr_bytes.len() > MAX_TUNNEL_HEADER_BYTES {
        return Err(NodeTunnelError::InvalidFrame(format!(
            "serialized header length {} out of bounds (1..={MAX_TUNNEL_HEADER_BYTES})",
            hdr_bytes.len()
        )));
    }
    let hdr_len = u32::try_from(hdr_bytes.len())
        .map_err(|_| NodeTunnelError::InvalidFrame("header length overflow".into()))?;

    let mut frame = Vec::with_capacity(4 + hdr_bytes.len() + payload.len());
    frame.extend_from_slice(&hdr_len.to_be_bytes());
    frame.extend_from_slice(&hdr_bytes);
    frame.extend_from_slice(payload);
    Ok(frame)
}

/// Decodes a binary WebSocket tunnel frame into `(TunnelDataHeader, payload)`.
///
/// Accepts the canonical 4-byte big-endian length-prefixed envelope produced by
/// [`encode_tunnel_data_frame`] (as well as `{json}\n<payload>` fallback framing).
pub fn decode_tunnel_data_frame(raw: &[u8]) -> Result<(TunnelDataHeader, &[u8]), NodeTunnelError> {
    if raw.len() < 4 {
        return Err(NodeTunnelError::InvalidFrame(
            "binary tunnel frame shorter than 4-byte header length prefix".into(),
        ));
    }

    let (hdr_slice, payload) = if raw.first() == Some(&b'{') {
        let Some(nl_pos) = raw.iter().position(|&b| b == b'\n' || b == 0) else {
            return Err(NodeTunnelError::InvalidFrame(
                "missing header delimiter in JSON-prefixed tunnel frame".into(),
            ));
        };
        if nl_pos == 0 || nl_pos > MAX_TUNNEL_HEADER_BYTES {
            return Err(NodeTunnelError::InvalidFrame(
                "delimited tunnel header exceeds maximum size".into(),
            ));
        }
        (&raw[..nl_pos], &raw[nl_pos + 1..])
    } else {
        let hdr_len = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize;
        if hdr_len == 0 || hdr_len > MAX_TUNNEL_HEADER_BYTES {
            return Err(NodeTunnelError::InvalidFrame(format!(
                "tunnel header length {hdr_len} out of bounds (1..={MAX_TUNNEL_HEADER_BYTES})"
            )));
        }
        let payload_offset = 4_usize.saturating_add(hdr_len);
        if raw.len() < payload_offset {
            return Err(NodeTunnelError::InvalidFrame(format!(
                "truncated tunnel frame: need at least {payload_offset} bytes for header, got {}",
                raw.len()
            )));
        }
        (&raw[4..payload_offset], &raw[payload_offset..])
    };

    let header: TunnelDataHeader = serde_json::from_slice(hdr_slice).map_err(|e| {
        NodeTunnelError::InvalidFrame(format!("invalid TunnelDataHeader JSON: {e}"))
    })?;
    if header.tunnel_id.trim().is_empty() {
        return Err(NodeTunnelError::InvalidTunnelId(header.tunnel_id));
    }
    let expected_payload_len = header.byte_len as usize;
    if payload.len() != expected_payload_len {
        return Err(NodeTunnelError::InvalidFrame(format!(
            "tunnel {:?} payload length mismatch: header byte_len={}, actual={}",
            header.tunnel_id,
            header.byte_len,
            payload.len()
        )));
    }
    Ok((header, payload))
}

#[derive(Debug)]
struct NodeLink {
    control_tx: mpsc::Sender<ServerFrame>,
    binary_tx: mpsc::Sender<Vec<u8>>,
}

#[derive(Debug)]
enum InboundChunk {
    Frame { bytes: Vec<u8>, eof: bool },
}

#[derive(Debug)]
struct PendingOpen {
    node_id: String,
    ack_tx: oneshot::Sender<Result<(), String>>,
}

#[derive(Debug)]
struct ActiveTunnel {
    node_id: String,
    inbound_tx: mpsc::Sender<InboundChunk>,
    next_inbound_seq: Option<u64>,
    remote_closed: Arc<AtomicBool>,
    /// Set when the tunnel was torn down because its inbound queue overflowed, so the reader
    /// sees an error instead of a clean (truncated) EOF.
    overflowed: Arc<AtomicBool>,
}

#[derive(Debug, Default)]
struct RouterState {
    nodes: HashMap<String, NodeLink>,
    pending_opens: HashMap<String, PendingOpen>,
    active_tunnels: HashMap<String, ActiveTunnel>,
}

/// Multiplexes reverse TCP/HTTP/WS/PTY tunnels over active compute-node WebSocket links.
///
/// Lock-disciplined: never holds its internal `std::sync::MutexGuard` across `.await`.
#[derive(Clone, Debug, Default)]
pub struct NodeTunnelRouter {
    state: Arc<Mutex<RouterState>>,
}

impl NodeTunnelRouter {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, RouterState> {
        match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Registers (or replaces) the outbound control-frame and binary-frame senders for `node_id`.
    ///
    /// If an older WebSocket session was previously registered under `node_id`, any stale
    /// in-flight tunnels bound to the previous link are cleanly closed first.
    pub fn register_node(
        &self,
        node_id: impl Into<String>,
        control_tx: mpsc::Sender<ServerFrame>,
        binary_tx: mpsc::Sender<Vec<u8>>,
    ) {
        let node_id = node_id.into();
        let trimmed = node_id.trim().to_owned();
        if trimmed.is_empty() {
            return;
        }
        self.drop_node_tunnels(&trimmed);
        let mut guard = self.lock();
        guard.nodes.insert(
            trimmed,
            NodeLink {
                control_tx,
                binary_tx,
            },
        );
    }

    /// Whether `node_id` currently has a registered WebSocket tunnel link.
    #[must_use]
    pub fn has_node(&self, node_id: &str) -> bool {
        let guard = self.lock();
        guard.nodes.contains_key(node_id.trim())
    }

    /// Number of currently active multiplexed tunnel streams across all nodes.
    #[must_use]
    pub fn active_tunnel_count(&self) -> usize {
        let guard = self.lock();
        guard.active_tunnels.len()
    }

    /// Opens a reverse tunnel to `(open.target_host, open.target_port)` on `node_id`, waiting
    /// up to `timeout` for the compute node's matching `ClientFrame::TunnelOpenAck`.
    pub async fn open_tunnel(
        &self,
        node_id: &str,
        open: TunnelOpen,
        timeout: Duration,
    ) -> Result<TunnelStream, NodeTunnelError> {
        let node_key = node_id.trim();
        if node_key.is_empty() {
            return Err(NodeTunnelError::NodeNotConnected(String::new()));
        }
        let tunnel_id = open.tunnel_id.trim().to_owned();
        if tunnel_id.is_empty() {
            return Err(NodeTunnelError::InvalidTunnelId(open.tunnel_id));
        }

        let (ack_tx, ack_rx) = oneshot::channel::<Result<(), String>>();
        let (inbound_tx, inbound_rx) =
            mpsc::channel::<InboundChunk>(DEFAULT_TUNNEL_CHANNEL_CAPACITY);
        let remote_closed = Arc::new(AtomicBool::new(false));
        let overflowed = Arc::new(AtomicBool::new(false));

        let (control_tx, binary_tx) = {
            let mut guard = self.lock();
            let Some(link) = guard.nodes.get(node_key) else {
                return Err(NodeTunnelError::NodeNotConnected(node_key.to_owned()));
            };
            if guard.pending_opens.contains_key(&tunnel_id)
                || guard.active_tunnels.contains_key(&tunnel_id)
            {
                return Err(NodeTunnelError::DuplicateTunnelId(tunnel_id));
            }
            let control_tx = link.control_tx.clone();
            let binary_tx = link.binary_tx.clone();

            guard.pending_opens.insert(
                tunnel_id.clone(),
                PendingOpen {
                    node_id: node_key.to_owned(),
                    ack_tx,
                },
            );
            guard.active_tunnels.insert(
                tunnel_id.clone(),
                ActiveTunnel {
                    node_id: node_key.to_owned(),
                    inbound_tx,
                    next_inbound_seq: None,
                    remote_closed: Arc::clone(&remote_closed),
                    overflowed: Arc::clone(&overflowed),
                },
            );
            (control_tx, binary_tx)
        };

        let mut normalized_open = open;
        normalized_open.tunnel_id.clone_from(&tunnel_id);

        // If this future is dropped mid-handshake (e.g. the HTTP client disconnected), the guard
        // removes the router entries and tells the node to close the tunnel.
        let mut guard = OpenGuard {
            router: self.clone(),
            tunnel_id: tunnel_id.clone(),
            control_tx: control_tx.clone(),
            notify_node: true,
            armed: true,
        };

        let handshake = tokio::time::timeout(timeout, async {
            control_tx
                .send(ServerFrame::TunnelOpen(normalized_open))
                .await
                .map_err(|_| NodeTunnelError::NodeDisconnected(node_key.to_owned()))?;

            match ack_rx.await {
                Ok(Ok(())) => Ok(()),
                Ok(Err(reason)) => Err(NodeTunnelError::Rejected {
                    tunnel_id: tunnel_id.clone(),
                    reason,
                }),
                Err(_) => Err(NodeTunnelError::NodeDisconnected(node_key.to_owned())),
            }
        })
        .await;

        match handshake {
            Ok(Ok(())) => {
                guard.armed = false;
                Ok(TunnelStream {
                    tunnel_id,
                    node_id: node_key.to_owned(),
                    router: self.clone(),
                    control_tx,
                    binary_tx,
                    inbound_rx,
                    read_buf: Vec::new(),
                    read_pos: 0,
                    read_chunk_eof: false,
                    read_eof: false,
                    write_seq: 0,
                    write_closed: false,
                    eof_frame_sent: false,
                    close_sent: false,
                    remote_closed,
                    overflowed,
                    write_reserve_fut: None,
                })
            }
            Ok(Err(err)) => {
                // The node already knows about a rejection or is gone; no TunnelClose needed.
                guard.notify_node = false;
                Err(err)
            }
            Err(_elapsed) => Err(NodeTunnelError::OpenTimeout { tunnel_id }),
        }
    }

    fn cleanup_failed_open(&self, tunnel_id: &str) {
        let mut guard = self.lock();
        guard.pending_opens.remove(tunnel_id);
        if let Some(entry) = guard.active_tunnels.remove(tunnel_id) {
            entry.remote_closed.store(true, Ordering::Release);
        }
    }

    fn remove_active_local(&self, tunnel_id: &str) {
        let mut guard = self.lock();
        guard.pending_opens.remove(tunnel_id);
        guard.active_tunnels.remove(tunnel_id);
    }

    /// Completes a pending [`Self::open_tunnel`] handshake when `ClientFrame::TunnelOpenAck` arrives.
    ///
    /// Returns `true` if a waiting open request matched `tunnel_id`.
    ///
    /// Acks from a node other than the one the open was sent to are ignored.
    pub fn handle_open_ack(
        &self,
        node_id: &str,
        tunnel_id: &str,
        accepted: bool,
        error: Option<String>,
    ) -> bool {
        let key = tunnel_id.trim();
        let node_key = node_id.trim();
        let pending = {
            let mut guard = self.lock();
            if guard
                .pending_opens
                .get(key)
                .is_none_or(|p| p.node_id != node_key)
            {
                return false;
            }
            if !accepted && let Some(entry) = guard.active_tunnels.remove(key) {
                entry.remote_closed.store(true, Ordering::Release);
            }
            guard.pending_opens.remove(key)
        };

        let Some(pending) = pending else {
            return false;
        };
        let outcome = if accepted {
            Ok(())
        } else {
            Err(error.unwrap_or_else(|| "tunnel rejected by compute node".into()))
        };
        let _ = pending.ack_tx.send(outcome);
        true
    }

    fn prepare_inbound_delivery(
        &self,
        node_id: &str,
        raw_binary_frame: &[u8],
    ) -> Result<(String, mpsc::Sender<InboundChunk>, InboundChunk), NodeTunnelError> {
        let (header, payload) = TunnelDataHeader::decode(raw_binary_frame)?;
        let tunnel_id = header.tunnel_id.trim().to_owned();
        let node_key = node_id.trim();

        let inbound_tx = {
            let mut guard = self.lock();
            let Some(entry) = guard.active_tunnels.get_mut(&tunnel_id) else {
                return Err(NodeTunnelError::UnknownTunnel(tunnel_id));
            };
            if entry.node_id != node_key {
                // Another node's tunnel: indistinguishable from an unknown one.
                return Err(NodeTunnelError::UnknownTunnel(tunnel_id));
            }
            match entry.next_inbound_seq {
                Some(expected) if header.seq != expected => {
                    return Err(NodeTunnelError::SequenceMismatch {
                        tunnel_id,
                        expected,
                        got: header.seq,
                    });
                }
                // First frame: current nodes start at 0; older nodes started at 1.
                None if header.seq > 1 => {
                    return Err(NodeTunnelError::SequenceMismatch {
                        tunnel_id,
                        expected: 0,
                        got: header.seq,
                    });
                }
                _ => {}
            }
            entry.next_inbound_seq = Some(header.seq.saturating_add(1));
            let tx = entry.inbound_tx.clone();
            if header.eof {
                entry.remote_closed.store(true, Ordering::Release);
                guard.active_tunnels.remove(&tunnel_id);
            }
            tx
        };

        let chunk = InboundChunk::Frame {
            bytes: payload.to_vec(),
            eof: header.eof,
        };
        Ok((tunnel_id, inbound_tx, chunk))
    }

    /// Decodes a binary WebSocket tunnel data frame received from `node_id` and routes its
    /// payload to the matching [`TunnelStream`] without ever blocking the caller.
    ///
    /// Frames for tunnels owned by a different node are rejected. If the tunnel's bounded inbound
    /// queue is full (a slow consumer), the tunnel is torn down and the node is told to close it
    /// rather than stalling the node link for every other tunnel.
    pub fn handle_inbound_data(
        &self,
        node_id: &str,
        raw_binary_frame: &[u8],
    ) -> Result<(), NodeTunnelError> {
        let (tunnel_id, inbound_tx, chunk) =
            self.prepare_inbound_delivery(node_id, raw_binary_frame)?;
        match inbound_tx.try_send(chunk) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => {
                self.abort_overflowed_tunnel(&tunnel_id);
                Err(NodeTunnelError::InboundQueueFull { tunnel_id })
            }
            Err(TrySendError::Closed(_)) => {
                self.remove_active_local(&tunnel_id);
                Err(NodeTunnelError::UnknownTunnel(tunnel_id))
            }
        }
    }

    fn abort_overflowed_tunnel(&self, tunnel_id: &str) {
        let control_tx = {
            let mut guard = self.lock();
            let removed = guard.active_tunnels.remove(tunnel_id);
            guard.pending_opens.remove(tunnel_id);
            let Some(entry) = removed else {
                return;
            };
            entry.overflowed.store(true, Ordering::Release);
            entry.remote_closed.store(true, Ordering::Release);
            guard
                .nodes
                .get(&entry.node_id)
                .map(|link| link.control_tx.clone())
        };
        if let Some(tx) = control_tx {
            let _ = tx.try_send(ServerFrame::TunnelClose(TunnelClose {
                tunnel_id: tunnel_id.to_owned(),
                reason: Some("inbound_overflow".into()),
            }));
        }
    }

    /// Closes an active or pending tunnel when `ClientFrame::TunnelClose` arrives from the node.
    ///
    /// Dropping the stream's inbound sender delivers clean EOF after any already-queued bytes.
    ///
    /// Closes for tunnels owned by a different node than `node_id` are ignored.
    pub fn handle_close(&self, node_id: &str, close: TunnelClose) -> bool {
        let key = close.tunnel_id.trim();
        let node_key = node_id.trim();
        let (pending, active) = {
            let mut guard = self.lock();
            let owned_pending = guard
                .pending_opens
                .get(key)
                .is_none_or(|p| p.node_id == node_key);
            let owned_active = guard
                .active_tunnels
                .get(key)
                .is_none_or(|a| a.node_id == node_key);
            if !owned_pending || !owned_active {
                return false;
            }
            (
                guard.pending_opens.remove(key),
                guard.active_tunnels.remove(key),
            )
        };
        if let Some(entry) = &active {
            entry.remote_closed.store(true, Ordering::Release);
        }
        if let Some(p) = pending {
            let reason = close
                .reason
                .unwrap_or_else(|| "closed before TunnelOpenAck".into());
            let _ = p.ack_tx.send(Err(reason));
            return true;
        }
        active.is_some()
    }

    /// Cleanly closes all pending and active tunnel streams bound to `node_id` and unregisters
    /// its disconnected WebSocket senders.
    pub fn drop_node_tunnels(&self, node_id: &str) -> usize {
        let key = node_id.trim();
        let (dropped_pending, dropped_active) = {
            let mut guard = self.lock();
            guard.nodes.remove(key);

            let pending_ids: Vec<String> = guard
                .pending_opens
                .iter()
                .filter_map(|(tid, p)| (p.node_id == key).then_some(tid.clone()))
                .collect();
            let mut pending = Vec::with_capacity(pending_ids.len());
            for tid in pending_ids {
                if let Some(p) = guard.pending_opens.remove(&tid) {
                    pending.push(p);
                }
            }

            let active_ids: Vec<String> = guard
                .active_tunnels
                .iter()
                .filter_map(|(tid, a)| (a.node_id == key).then_some(tid.clone()))
                .collect();
            let mut active = Vec::with_capacity(active_ids.len());
            for tid in active_ids {
                if let Some(a) = guard.active_tunnels.remove(&tid) {
                    a.remote_closed.store(true, Ordering::Release);
                    active.push(a);
                }
            }
            (pending, active)
        };

        let count = dropped_active.len().max(dropped_pending.len());
        drop(dropped_pending);
        drop(dropped_active);
        count
    }

    /// Opens an HTTP reverse tunnel on `node_id` and executes a single HTTP/1.1 request/response
    /// round-trip (used by Playgrounds and Custom App Nix HTTP endpoints).
    pub async fn proxy_http(
        &self,
        node_id: &str,
        mut open: TunnelOpen,
        req: &TunnelHttpRequest,
        timeout: Duration,
    ) -> Result<TunnelHttpResponse, NodeTunnelError> {
        open.protocol = TunnelProtocol::Http;
        let mut stream = self.open_tunnel(node_id, open, timeout).await?;
        let resp = tokio::time::timeout(timeout, proxy_http_over_tunnel(&mut stream, req))
            .await
            .map_err(|_| {
                NodeTunnelError::InvalidHttp("timed out waiting for tunnel HTTP response".into())
            })??;
        let _ = stream.shutdown().await;
        Ok(resp)
    }
}

/// Cleans up a half-open tunnel when [`NodeTunnelRouter::open_tunnel`] fails or is cancelled.
struct OpenGuard {
    router: NodeTunnelRouter,
    tunnel_id: String,
    control_tx: mpsc::Sender<ServerFrame>,
    notify_node: bool,
    armed: bool,
}

impl Drop for OpenGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.router.cleanup_failed_open(&self.tunnel_id);
        if self.notify_node {
            let _ = self
                .control_tx
                .try_send(ServerFrame::TunnelClose(TunnelClose {
                    tunnel_id: self.tunnel_id.clone(),
                    reason: Some("open_aborted".into()),
                }));
        }
    }
}

type BinaryPermitFuture = Pin<
    Box<dyn Future<Output = Result<mpsc::OwnedPermit<Vec<u8>>, mpsc::error::SendError<()>>> + Send>,
>;
/// Bidirectional `AsyncRead + AsyncWrite + Unpin + Send` stream multiplexed over a compute-node
/// WebSocket connection.
///
/// Outgoing writes are framed via [`TunnelDataHeaderExt::encode`]; closing or dropping the stream
/// automatically notifies the compute node with [`ServerFrame::TunnelClose`].
pub struct TunnelStream {
    tunnel_id: String,
    node_id: String,
    router: NodeTunnelRouter,
    control_tx: mpsc::Sender<ServerFrame>,
    binary_tx: mpsc::Sender<Vec<u8>>,
    inbound_rx: mpsc::Receiver<InboundChunk>,
    read_buf: Vec<u8>,
    read_pos: usize,
    read_chunk_eof: bool,
    read_eof: bool,
    write_seq: u64,
    write_closed: bool,
    eof_frame_sent: bool,
    close_sent: bool,
    remote_closed: Arc<AtomicBool>,
    overflowed: Arc<AtomicBool>,
    write_reserve_fut: Option<BinaryPermitFuture>,
}

impl std::fmt::Debug for TunnelStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TunnelStream")
            .field("tunnel_id", &self.tunnel_id)
            .field("node_id", &self.node_id)
            .field("write_seq", &self.write_seq)
            .field("read_eof", &self.read_eof)
            .field("write_closed", &self.write_closed)
            .finish()
    }
}

impl TunnelStream {
    #[must_use]
    pub fn tunnel_id(&self) -> &str {
        &self.tunnel_id
    }

    #[must_use]
    pub fn node_id(&self) -> &str {
        &self.node_id
    }

    fn poll_binary_permit(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<mpsc::OwnedPermit<Vec<u8>>>> {
        if self.write_reserve_fut.is_none() {
            match self.binary_tx.clone().try_reserve_owned() {
                Ok(permit) => return Poll::Ready(Ok(permit)),
                Err(TrySendError::Closed(_)) => {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "compute node binary tunnel channel closed",
                    )));
                }
                Err(TrySendError::Full(tx)) => {
                    self.write_reserve_fut = Some(Box::pin(tx.reserve_owned()));
                }
            }
        }

        let Some(fut) = self.write_reserve_fut.as_mut() else {
            return Poll::Pending;
        };
        match fut.as_mut().poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(permit)) => {
                self.write_reserve_fut = None;
                Poll::Ready(Ok(permit))
            }
            Poll::Ready(Err(_)) => {
                self.write_reserve_fut = None;
                Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "compute node binary tunnel channel closed",
                )))
            }
        }
    }
}

impl AsyncRead for TunnelStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }

        let this = self.get_mut();
        loop {
            if this.read_pos < this.read_buf.len() {
                let avail = this.read_buf.len() - this.read_pos;
                let to_copy = avail.min(buf.remaining());
                buf.put_slice(&this.read_buf[this.read_pos..this.read_pos + to_copy]);
                this.read_pos += to_copy;
                if this.read_pos >= this.read_buf.len() {
                    this.read_buf.clear();
                    this.read_pos = 0;
                    if this.read_chunk_eof {
                        this.read_eof = true;
                    }
                }
                return Poll::Ready(Ok(()));
            }

            if this.read_eof {
                return Poll::Ready(Ok(()));
            }

            match this.inbound_rx.poll_recv(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => {
                    this.read_eof = true;
                    if this.overflowed.load(Ordering::Acquire) {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::ConnectionReset,
                            "tunnel inbound queue overflowed (slow consumer)",
                        )));
                    }
                    return Poll::Ready(Ok(()));
                }
                Poll::Ready(Some(InboundChunk::Frame { bytes, eof })) => {
                    if bytes.is_empty() {
                        if eof {
                            this.read_eof = true;
                            return Poll::Ready(Ok(()));
                        }
                        continue;
                    }
                    this.read_buf = bytes;
                    this.read_pos = 0;
                    this.read_chunk_eof = eof;
                }
            }
        }
    }
}

impl AsyncWrite for TunnelStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }

        let this = self.get_mut();
        if this.write_closed {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "tunnel stream write side is already shut down",
            )));
        }

        let permit = match this.poll_binary_permit(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Ok(permit)) => permit,
            Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
        };

        let chunk_len = buf.len().min(MAX_TUNNEL_CHUNK_BYTES);
        let chunk = &buf[..chunk_len];
        let byte_len = u32::try_from(chunk.len()).unwrap_or(u32::MAX);
        let header = TunnelDataHeader {
            tunnel_id: this.tunnel_id.clone(),
            seq: this.write_seq,
            byte_len,
            eof: false,
        };
        let frame = header
            .encode(chunk)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;

        this.write_seq = this.write_seq.saturating_add(1);
        permit.send(frame);
        Poll::Ready(Ok(chunk_len))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.write_closed {
            return Poll::Ready(Ok(()));
        }

        // Half-close only: the EOF data frame travels on the same ordered binary channel as the
        // payload, so it can never overtake queued chunks. A separate `TunnelClose` on the
        // control channel could, so it is left to the node (once the target closes) or to
        // `Drop`.
        if !this.eof_frame_sent {
            if this.remote_closed.load(Ordering::Acquire) {
                this.eof_frame_sent = true;
            } else {
                match this.poll_binary_permit(cx) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(Ok(permit)) => {
                        let eof_header = TunnelDataHeader {
                            tunnel_id: this.tunnel_id.clone(),
                            seq: this.write_seq,
                            byte_len: 0,
                            eof: true,
                        };
                        if let Ok(frame) = eof_header.encode(&[]) {
                            this.write_seq = this.write_seq.saturating_add(1);
                            permit.send(frame);
                        }
                        this.eof_frame_sent = true;
                    }
                    Poll::Ready(Err(_)) => {
                        this.eof_frame_sent = true;
                    }
                }
            }
        }

        this.write_closed = true;
        Poll::Ready(Ok(()))
    }
}

impl Drop for TunnelStream {
    fn drop(&mut self) {
        self.router.remove_active_local(&self.tunnel_id);
        if !self.close_sent && !self.remote_closed.load(Ordering::Acquire) {
            self.close_sent = true;
            let frame = ServerFrame::TunnelClose(TunnelClose {
                tunnel_id: self.tunnel_id.clone(),
                reason: Some("stream_dropped".into()),
            });
            if let Err(TrySendError::Full(deferred_frame)) = self.control_tx.try_send(frame)
                && let Ok(handle) = tokio::runtime::Handle::try_current()
            {
                let tx = self.control_tx.clone();
                handle.spawn(async move {
                    let _ = tx.send(deferred_frame).await;
                });
            }
        }
    }
}

/// Outbound HTTP/1.1 request serialized over a [`TunnelStream`] by [`proxy_http_over_tunnel`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunnelHttpRequest {
    pub method: String,
    pub path_and_query: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl TunnelHttpRequest {
    #[must_use]
    pub fn get(path_and_query: impl Into<String>) -> Self {
        Self {
            method: "GET".into(),
            path_and_query: path_and_query.into(),
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    #[must_use]
    pub fn with_body(mut self, method: impl Into<String>, body: impl Into<Vec<u8>>) -> Self {
        self.method = method.into();
        self.body = body.into();
        self
    }
}

/// Parsed HTTP/1.1 response returned by [`proxy_http_over_tunnel`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunnelHttpResponse {
    pub status: u16,
    pub reason: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

fn contains_crlf(s: &str) -> bool {
    s.contains('\r') || s.contains('\n')
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

struct ParsedHttpHead {
    status: u16,
    reason: String,
    headers: Vec<(String, String)>,
}

fn parse_http_response_head(head: &[u8]) -> Result<ParsedHttpHead, NodeTunnelError> {
    let head_str = std::str::from_utf8(head)
        .map_err(|_| NodeTunnelError::InvalidHttp("non-UTF-8 HTTP response headers".into()))?;
    let mut lines = head_str.split("\r\n");
    let status_line = lines
        .next()
        .filter(|l| !l.is_empty())
        .ok_or_else(|| NodeTunnelError::InvalidHttp("empty HTTP status line".into()))?;

    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or_default();
    if !version.starts_with("HTTP/1.") {
        return Err(NodeTunnelError::InvalidHttp(format!(
            "unsupported HTTP response version {version:?}"
        )));
    }
    let status_raw = parts
        .next()
        .ok_or_else(|| NodeTunnelError::InvalidHttp("missing HTTP status code".into()))?;
    let status: u16 = status_raw.parse().map_err(|_| {
        NodeTunnelError::InvalidHttp(format!("invalid HTTP status code {status_raw:?}"))
    })?;
    let reason = parts.next().unwrap_or("").to_owned();

    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((name, val)) = line.split_once(':') else {
            return Err(NodeTunnelError::InvalidHttp(format!(
                "malformed HTTP response header line {line:?}"
            )));
        };
        headers.push((name.trim().to_owned(), val.trim().to_owned()));
    }
    Ok(ParsedHttpHead {
        status,
        reason,
        headers,
    })
}

/// Longest chunk-size line (`<hex>[;ext]`) tolerated before the body is rejected as malformed.
const MAX_CHUNK_SIZE_LINE_BYTES: usize = 1024;

/// Incremental `Transfer-Encoding: chunked` decoder: remembers how far it parsed so each new
/// read only re-examines the not-yet-complete chunk instead of the whole body.
#[derive(Debug, Default)]
struct ChunkedDecoder {
    pos: usize,
    out: Vec<u8>,
}

impl ChunkedDecoder {
    /// Feeds the full (growing) raw chunked body `buf`.
    ///
    /// Returns `Ok(Some(decoded_body))` once the terminating `0\r\n...\r\n` chunk has arrived,
    /// or `Ok(None)` when more bytes are still needed from the stream.
    fn feed(&mut self, buf: &[u8]) -> Result<Option<Vec<u8>>, NodeTunnelError> {
        loop {
            let rest = &buf[self.pos..];
            let Some(rel_crlf) = rest.windows(2).position(|w| w == b"\r\n") else {
                if rest.len() > MAX_CHUNK_SIZE_LINE_BYTES {
                    return Err(NodeTunnelError::InvalidHttp(
                        "chunk size line too long".into(),
                    ));
                }
                return Ok(None);
            };
            if rel_crlf > MAX_CHUNK_SIZE_LINE_BYTES {
                return Err(NodeTunnelError::InvalidHttp(
                    "chunk size line too long".into(),
                ));
            }
            let size_line = std::str::from_utf8(&rest[..rel_crlf])
                .map_err(|_| NodeTunnelError::InvalidHttp("invalid chunk size line".into()))?;
            let size_hex = size_line.split(';').next().unwrap_or("").trim();
            if size_hex.is_empty() {
                return Err(NodeTunnelError::InvalidHttp("empty chunk size".into()));
            }
            let chunk_len = usize::from_str_radix(size_hex, 16).map_err(|_| {
                NodeTunnelError::InvalidHttp(format!("invalid hex chunk size {size_hex:?}"))
            })?;
            let data_start = self.pos + rel_crlf + 2;

            if chunk_len == 0 {
                // Trailing headers (if any) end with an empty line (\r\n).
                let tail = &buf[data_start..];
                if tail.starts_with(b"\r\n") || tail.windows(4).any(|w| w == b"\r\n\r\n") {
                    return Ok(Some(std::mem::take(&mut self.out)));
                }
                return Ok(None);
            }

            if self.out.len().saturating_add(chunk_len) > MAX_TUNNEL_HTTP_RESPONSE_BYTES {
                return Err(NodeTunnelError::InvalidHttp(
                    "chunked HTTP response exceeds maximum allowed size".into(),
                ));
            }

            let needed = data_start.saturating_add(chunk_len).saturating_add(2);
            if buf.len() < needed {
                return Ok(None);
            }
            if &buf[data_start + chunk_len..needed] != b"\r\n" {
                return Err(NodeTunnelError::InvalidHttp(
                    "missing CRLF after chunk payload".into(),
                ));
            }
            self.out
                .extend_from_slice(&buf[data_start..data_start + chunk_len]);
            self.pos = needed;
        }
    }
}

/// Executes a single HTTP/1.1 request/response round-trip over an established [`TunnelStream`]
/// (for Playgrounds and Custom App Nix HTTP endpoints hosted on remote compute nodes).
pub async fn proxy_http_over_tunnel(
    stream: &mut TunnelStream,
    req: &TunnelHttpRequest,
) -> Result<TunnelHttpResponse, NodeTunnelError> {
    let method = req.method.trim();
    if method.is_empty() || contains_crlf(method) || method.contains(' ') {
        return Err(NodeTunnelError::InvalidHttp(format!(
            "invalid HTTP method {method:?}"
        )));
    }
    let path = if req.path_and_query.trim().is_empty() {
        "/"
    } else {
        req.path_and_query.trim()
    };
    if contains_crlf(path) || path.contains(' ') {
        return Err(NodeTunnelError::InvalidHttp(format!(
            "invalid HTTP request target {path:?}"
        )));
    }

    let mut head_buf = String::with_capacity(256);
    head_buf.push_str(method);
    head_buf.push(' ');
    head_buf.push_str(path);
    head_buf.push_str(" HTTP/1.1\r\n");

    let mut has_host = false;
    for (name, value) in &req.headers {
        let n = name.trim();
        let v = value.trim();
        if n.is_empty() || contains_crlf(n) || contains_crlf(v) || n.contains(':') {
            return Err(NodeTunnelError::InvalidHttp(format!(
                "invalid HTTP header {n:?}"
            )));
        }
        if n.eq_ignore_ascii_case("connection")
            || n.eq_ignore_ascii_case("content-length")
            || n.eq_ignore_ascii_case("transfer-encoding")
        {
            continue;
        }
        if n.eq_ignore_ascii_case("host") {
            has_host = true;
        }
        head_buf.push_str(n);
        head_buf.push_str(": ");
        head_buf.push_str(v);
        head_buf.push_str("\r\n");
    }

    if !has_host {
        head_buf.push_str("Host: localhost\r\n");
    }
    if !req.body.is_empty()
        || method.eq_ignore_ascii_case("POST")
        || method.eq_ignore_ascii_case("PUT")
        || method.eq_ignore_ascii_case("PATCH")
    {
        head_buf.push_str(&format!("Content-Length: {}\r\n", req.body.len()));
    }
    head_buf.push_str("Connection: close\r\n\r\n");

    stream.write_all(head_buf.as_bytes()).await?;
    if !req.body.is_empty() {
        stream.write_all(&req.body).await?;
    }
    stream.flush().await?;

    let mut raw = Vec::with_capacity(4096);
    let mut scratch = [0_u8; 8192];
    let header_end = loop {
        if let Some(idx) = find_header_end(&raw) {
            break idx;
        }
        if raw.len() >= MAX_TUNNEL_HEADER_BYTES {
            return Err(NodeTunnelError::InvalidHttp(
                "HTTP response headers exceed maximum size".into(),
            ));
        }
        let n = stream.read(&mut scratch).await?;
        if n == 0 {
            return Err(NodeTunnelError::InvalidHttp(
                "unexpected EOF before HTTP response headers completed".into(),
            ));
        }
        raw.extend_from_slice(&scratch[..n]);
    };

    let ParsedHttpHead {
        status,
        reason,
        headers,
    } = parse_http_response_head(&raw[..header_end])?;
    let body_start = header_end + 4;
    let bodyless = method.eq_ignore_ascii_case("HEAD")
        || (100..200).contains(&status)
        || status == 204
        || status == 304;

    if bodyless {
        return Ok(TunnelHttpResponse {
            status,
            reason,
            headers,
            body: Vec::new(),
        });
    }

    let is_chunked = headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("transfer-encoding")
            && v.split(',')
                .any(|tok| tok.trim().eq_ignore_ascii_case("chunked"))
    });

    if is_chunked {
        let mut decoder = ChunkedDecoder::default();
        loop {
            if let Some(decoded) = decoder.feed(&raw[body_start..])? {
                return Ok(TunnelHttpResponse {
                    status,
                    reason,
                    headers,
                    body: decoded,
                });
            }
            let n = stream.read(&mut scratch).await?;
            if n == 0 {
                return Err(NodeTunnelError::InvalidHttp(
                    "unexpected EOF in chunked HTTP response body".into(),
                ));
            }
            raw.extend_from_slice(&scratch[..n]);
            if raw.len() - body_start > MAX_TUNNEL_HTTP_RESPONSE_BYTES {
                return Err(NodeTunnelError::InvalidHttp(
                    "HTTP response body exceeds maximum size".into(),
                ));
            }
        }
    }

    let content_length = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .map(|(_, v)| {
            v.parse::<usize>().map_err(|_| {
                NodeTunnelError::InvalidHttp(format!("invalid Content-Length value {v:?}"))
            })
        })
        .transpose()?;

    if let Some(expected_len) = content_length {
        if expected_len > MAX_TUNNEL_HTTP_RESPONSE_BYTES {
            return Err(NodeTunnelError::InvalidHttp(
                "Content-Length exceeds maximum tunnel HTTP response size".into(),
            ));
        }
        while raw.len().saturating_sub(body_start) < expected_len {
            let n = stream.read(&mut scratch).await?;
            if n == 0 {
                return Err(NodeTunnelError::InvalidHttp(format!(
                    "unexpected EOF reading HTTP body: expected {expected_len} bytes, got {}",
                    raw.len().saturating_sub(body_start)
                )));
            }
            raw.extend_from_slice(&scratch[..n]);
        }
        let body = raw[body_start..body_start + expected_len].to_vec();
        return Ok(TunnelHttpResponse {
            status,
            reason,
            headers,
            body,
        });
    }

    loop {
        let n = stream.read(&mut scratch).await?;
        if n == 0 {
            break;
        }
        if raw.len().saturating_sub(body_start).saturating_add(n) > MAX_TUNNEL_HTTP_RESPONSE_BYTES {
            return Err(NodeTunnelError::InvalidHttp(
                "HTTP response body exceeds maximum size".into(),
            ));
        }
        raw.extend_from_slice(&scratch[..n]);
    }

    Ok(TunnelHttpResponse {
        status,
        reason,
        headers,
        body: raw[body_start..].to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_tunnel_stream_traits<T: AsyncRead + AsyncWrite + Unpin + Send>() {}

    #[test]
    fn tunnel_data_header_binary_framing_round_trips_and_rejects_corruption() {
        assert_tunnel_stream_traits::<TunnelStream>();

        let payload = b"hello multiplexed reverse tunnel";
        let hdr = TunnelDataHeader {
            tunnel_id: "tun-42".into(),
            seq: 7,
            byte_len: payload.len() as u32,
            eof: false,
        };

        let encoded = hdr.encode(payload).unwrap();
        let (decoded_hdr, decoded_payload) = TunnelDataHeader::decode(&encoded).unwrap();
        assert_eq!(decoded_hdr, hdr);
        assert_eq!(decoded_payload, payload);

        // Mismatched byte_len on encode is rejected.
        let bad_hdr = TunnelDataHeader {
            byte_len: 999,
            ..hdr
        };
        assert!(matches!(
            bad_hdr.encode(payload),
            Err(NodeTunnelError::InvalidFrame(_))
        ));

        // Truncated binary frame is rejected on decode.
        assert!(matches!(
            TunnelDataHeader::decode(&encoded[..encoded.len() - 3]),
            Err(NodeTunnelError::InvalidFrame(_))
        ));
    }

    #[tokio::test]
    async fn open_tunnel_bidirectional_streaming_framing_and_shutdown_close() {
        let router = NodeTunnelRouter::new();
        let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<ServerFrame>(32);
        let (bin_tx, mut bin_rx) = mpsc::channel::<Vec<u8>>(32);
        router.register_node("node-mac-1", ctrl_tx, bin_tx);
        assert!(router.has_node("node-mac-1"));

        let router_for_node = router.clone();
        let node_sim = tokio::spawn(async move {
            // 1. Receive ServerFrame::TunnelOpen and acknowledge it.
            let frame = ctrl_rx.recv().await.unwrap();
            let tunnel_id = match frame {
                ServerFrame::TunnelOpen(open) => {
                    assert_eq!(open.target_host, "127.0.0.1");
                    assert_eq!(open.target_port, 5173);
                    assert_eq!(open.protocol, TunnelProtocol::Tcp);
                    open.tunnel_id
                }
                other => panic!("expected TunnelOpen, got {other:?}"),
            };
            assert!(router_for_node.handle_open_ack("node-mac-1", &tunnel_id, true, None));

            // 2. Receive 2 binary data chunks from TunnelStream and echo responses back.
            let out_1 = bin_rx.recv().await.unwrap();
            let (hdr_1, data_1) = TunnelDataHeader::decode(&out_1).unwrap();
            assert_eq!(hdr_1.tunnel_id, tunnel_id);
            assert_eq!(hdr_1.seq, 0);
            assert!(!hdr_1.eof);
            assert_eq!(data_1, b"ping-chunk-1|");

            let out_2 = bin_rx.recv().await.unwrap();
            let (hdr_2, data_2) = TunnelDataHeader::decode(&out_2).unwrap();
            assert_eq!(hdr_2.seq, 1);
            assert_eq!(data_2, b"ping-chunk-2");

            // Send multi-chunk inbound stream back to TunnelStream.
            for (seq, chunk) in [
                (0_u64, &b"pong-A-"[..]),
                (1_u64, &b"pong-B-"[..]),
                (2_u64, &b"done"[..]),
            ] {
                let frame = TunnelDataHeader {
                    tunnel_id: tunnel_id.clone(),
                    seq,
                    byte_len: chunk.len() as u32,
                    eof: false,
                }
                .encode(chunk)
                .unwrap();
                router_for_node
                    .handle_inbound_data("node-mac-1", &frame)
                    .unwrap();
            }

            // 3. Observe the EOF binary frame when the stream shuts down.
            let eof_bin = bin_rx.recv().await.unwrap();
            let (eof_hdr, eof_payload) = TunnelDataHeader::decode(&eof_bin).unwrap();
            assert_eq!(eof_hdr.seq, 2);
            assert!(eof_hdr.eof);
            assert!(eof_payload.is_empty());

            // Shutdown is a pure half-close: no control-channel TunnelClose that could
            // overtake queued data.
            assert!(ctrl_rx.try_recv().is_err());

            // Send inbound EOF back to complete read side cleanly.
            router_for_node.handle_close(
                "node-mac-1",
                TunnelClose {
                    tunnel_id,
                    reason: Some("ack_eof".into()),
                },
            );
        });

        let mut stream = router
            .open_tunnel(
                "node-mac-1",
                TunnelOpen {
                    tunnel_id: "tun-stream-1".into(),
                    workload_id: Some("wl-dev".into()),
                    run_id: None,
                    protocol: TunnelProtocol::Tcp,
                    target_host: "127.0.0.1".into(),
                    target_port: 5173,
                    path: None,
                },
                Duration::from_secs(2),
            )
            .await
            .unwrap();
        assert_eq!(router.active_tunnel_count(), 1);

        stream.write_all(b"ping-chunk-1|").await.unwrap();
        stream.write_all(b"ping-chunk-2").await.unwrap();
        stream.shutdown().await.unwrap();

        let mut received = Vec::new();
        stream.read_to_end(&mut received).await.unwrap();
        assert_eq!(received, b"pong-A-pong-B-done");

        node_sim.await.unwrap();
        assert_eq!(router.active_tunnel_count(), 0);
    }

    #[tokio::test]
    async fn drop_stream_emits_tunnel_close_and_node_disconnect_triggers_clean_eof() {
        let router = NodeTunnelRouter::new();
        let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<ServerFrame>(16);
        let (bin_tx, _bin_rx) = mpsc::channel::<Vec<u8>>(16);
        router.register_node("node-ephemeral", ctrl_tx, bin_tx);

        // Open two tunnels concurrently on the same node.
        let r_ack = router.clone();
        let ack_task = tokio::spawn(async move {
            for _ in 0..2 {
                if let Some(ServerFrame::TunnelOpen(open)) = ctrl_rx.recv().await {
                    r_ack.handle_open_ack("node-ephemeral", &open.tunnel_id, true, None);
                }
            }
            ctrl_rx
        });

        let stream_a = router
            .open_tunnel(
                "node-ephemeral",
                TunnelOpen {
                    tunnel_id: "tun-drop".into(),
                    workload_id: None,
                    run_id: None,
                    protocol: TunnelProtocol::Tcp,
                    target_host: "127.0.0.1".into(),
                    target_port: 8080,
                    path: None,
                },
                Duration::from_secs(2),
            )
            .await
            .unwrap();

        let mut stream_b = router
            .open_tunnel(
                "node-ephemeral",
                TunnelOpen {
                    tunnel_id: "tun-disconnect".into(),
                    workload_id: None,
                    run_id: None,
                    protocol: TunnelProtocol::Tcp,
                    target_host: "127.0.0.1".into(),
                    target_port: 8081,
                    path: None,
                },
                Duration::from_secs(2),
            )
            .await
            .unwrap();

        let mut ctrl_rx = ack_task.await.unwrap();
        assert_eq!(router.active_tunnel_count(), 2);

        // 1. Dropping stream_a without calling shutdown() still sends ServerFrame::TunnelClose.
        drop(stream_a);
        match ctrl_rx.recv().await.unwrap() {
            ServerFrame::TunnelClose(close) => assert_eq!(close.tunnel_id, "tun-drop"),
            other => panic!("expected TunnelClose on drop, got {other:?}"),
        }
        assert_eq!(router.active_tunnel_count(), 1);

        // 2. Buffer data on stream_b, then simulate node WS disconnect via drop_node_tunnels:
        // buffered bytes are still readable, followed immediately by clean EOF!
        let buffered = TunnelDataHeader {
            tunnel_id: "tun-disconnect".into(),
            seq: 0,
            byte_len: 7,
            eof: false,
        }
        .encode(b"partial")
        .unwrap();
        router
            .handle_inbound_data("node-ephemeral", &buffered)
            .unwrap();

        let dropped = router.drop_node_tunnels("node-ephemeral");
        assert_eq!(dropped, 1);
        assert!(!router.has_node("node-ephemeral"));
        assert_eq!(router.active_tunnel_count(), 0);

        let mut out = Vec::new();
        stream_b.read_to_end(&mut out).await.unwrap();
        assert_eq!(out, b"partial");
    }

    #[tokio::test]
    async fn proxy_http_over_tunnel_handles_content_length_and_chunked_responses() {
        let router = NodeTunnelRouter::new();
        let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<ServerFrame>(16);
        let (bin_tx, mut bin_rx) = mpsc::channel::<Vec<u8>>(16);
        router.register_node("node-nix", ctrl_tx, bin_tx);

        let r_node = router.clone();
        let server_sim = tokio::spawn(async move {
            // Round-trip 1: Content-Length JSON response.
            let tid_1 = match ctrl_rx.recv().await.unwrap() {
                ServerFrame::TunnelOpen(open) => {
                    assert_eq!(open.protocol, TunnelProtocol::Http);
                    open.tunnel_id
                }
                other => panic!("unexpected {other:?}"),
            };
            r_node.handle_open_ack("node-nix", &tid_1, true, None);

            let req_frame_1 = bin_rx.recv().await.unwrap();
            let (_, req_bytes_1) = TunnelDataHeader::decode(&req_frame_1).unwrap();
            let req_str_1 = std::str::from_utf8(req_bytes_1).unwrap();
            assert!(req_str_1.starts_with("POST /api/v1/echo?x=1 HTTP/1.1\r\n"));
            assert!(req_str_1.contains("X-Custom-App: demo\r\n"));

            // Body may arrive in same or next binary frame depending on write calls.
            let body_part = if req_str_1.ends_with("\r\n\r\n") {
                let next = bin_rx.recv().await.unwrap();
                let (_, b) = TunnelDataHeader::decode(&next).unwrap();
                b.to_vec()
            } else {
                req_str_1
                    .split_once("\r\n\r\n")
                    .unwrap()
                    .1
                    .as_bytes()
                    .to_vec()
            };
            assert_eq!(body_part, br#"{"hello":"world"}"#);

            let http_resp_1 = b"HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{\"ok\":true}";
            let resp_frame_1 = TunnelDataHeader {
                tunnel_id: tid_1.clone(),
                seq: 0,
                byte_len: http_resp_1.len() as u32,
                eof: false,
            }
            .encode(http_resp_1)
            .unwrap();
            r_node
                .handle_inbound_data("node-nix", &resp_frame_1)
                .unwrap();

            // Drain close frames from round-trip 1.
            let _ = bin_rx.recv().await;
            let _ = ctrl_rx.recv().await;

            // Round-trip 2: Transfer-Encoding: chunked response delivered across multiple frames.
            let tid_2 = match ctrl_rx.recv().await.unwrap() {
                ServerFrame::TunnelOpen(open) => open.tunnel_id,
                other => panic!("unexpected {other:?}"),
            };
            r_node.handle_open_ack("node-nix", &tid_2, true, None);
            let _ = bin_rx.recv().await.unwrap();

            let part_a = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n";
            let part_b = b"6\r\n world\r\n0\r\n\r\n";
            for (seq, part) in [(0_u64, &part_a[..]), (1_u64, &part_b[..])] {
                let f = TunnelDataHeader {
                    tunnel_id: tid_2.clone(),
                    seq,
                    byte_len: part.len() as u32,
                    eof: false,
                }
                .encode(part)
                .unwrap();
                r_node.handle_inbound_data("node-nix", &f).unwrap();
            }
        });

        let req_1 = TunnelHttpRequest::get("/api/v1/echo?x=1")
            .with_header("X-Custom-App", "demo")
            .with_header("Content-Type", "application/json")
            .with_body("POST", br#"{"hello":"world"}"#.to_vec());

        let resp_1 = router
            .proxy_http(
                "node-nix",
                TunnelOpen {
                    tunnel_id: "tun-http-1".into(),
                    workload_id: Some("wl-playground".into()),
                    run_id: None,
                    protocol: TunnelProtocol::Http,
                    target_host: "127.0.0.1".into(),
                    target_port: 8000,
                    path: Some("/api/v1/echo?x=1".into()),
                },
                &req_1,
                Duration::from_secs(2),
            )
            .await
            .unwrap();
        assert_eq!(resp_1.status, 201);
        assert_eq!(resp_1.reason, "Created");
        assert_eq!(resp_1.body, br#"{"ok":true}"#);

        let resp_2 = router
            .proxy_http(
                "node-nix",
                TunnelOpen {
                    tunnel_id: "tun-http-2".into(),
                    workload_id: Some("wl-custom-app".into()),
                    run_id: None,
                    protocol: TunnelProtocol::Http,
                    target_host: "127.0.0.1".into(),
                    target_port: 3000,
                    path: Some("/stream".into()),
                },
                &TunnelHttpRequest::get("/stream"),
                Duration::from_secs(2),
            )
            .await
            .unwrap();
        assert_eq!(resp_2.status, 200);
        assert_eq!(resp_2.body, b"hello world");

        server_sim.await.unwrap();
    }

    fn open_req(id: &str) -> TunnelOpen {
        TunnelOpen {
            tunnel_id: id.into(),
            workload_id: None,
            run_id: None,
            protocol: TunnelProtocol::Tcp,
            target_host: "127.0.0.1".into(),
            target_port: 9000,
            path: None,
        }
    }

    fn data_frame(id: &str, seq: u64, payload: &[u8], eof: bool) -> Vec<u8> {
        TunnelDataHeader {
            tunnel_id: id.into(),
            seq,
            byte_len: payload.len() as u32,
            eof,
        }
        .encode(payload)
        .unwrap()
    }

    /// Opens tunnel `id` on `node` and returns the stream plus the node's control receiver.
    async fn open_on(
        router: &NodeTunnelRouter,
        node: &str,
        id: &str,
        ctrl_cap: usize,
    ) -> (TunnelStream, mpsc::Receiver<ServerFrame>) {
        let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<ServerFrame>(ctrl_cap);
        let (bin_tx, bin_rx) = mpsc::channel::<Vec<u8>>(16);
        std::mem::forget(bin_rx);
        router.register_node(node, ctrl_tx, bin_tx);
        let r = router.clone();
        let node_owned = node.to_owned();
        let acker = tokio::spawn(async move {
            if let Some(ServerFrame::TunnelOpen(o)) = ctrl_rx.recv().await {
                r.handle_open_ack(&node_owned, &o.tunnel_id, true, None);
            }
            ctrl_rx
        });
        let stream = router
            .open_tunnel(node, open_req(id), Duration::from_secs(2))
            .await
            .unwrap();
        (stream, acker.await.unwrap())
    }

    #[tokio::test]
    async fn tunnel_frames_from_another_node_are_ignored() {
        let router = NodeTunnelRouter::new();
        let (mut stream, _ctrl_a) = open_on(&router, "node-a", "tun-owned", 8).await;
        let (_other, _ctrl_b) = open_on(&router, "node-b", "tun-other", 8).await;

        // node-b can neither feed, ack nor close node-a's tunnel.
        let frame = data_frame("tun-owned", 0, b"evil", false);
        assert!(matches!(
            router.handle_inbound_data("node-b", &frame),
            Err(NodeTunnelError::UnknownTunnel(_))
        ));
        assert!(!router.handle_open_ack("node-b", "tun-owned", false, None));
        assert!(!router.handle_close(
            "node-b",
            TunnelClose {
                tunnel_id: "tun-owned".into(),
                reason: None
            }
        ));
        assert_eq!(router.active_tunnel_count(), 2);

        router.handle_inbound_data("node-a", &frame).unwrap();
        router
            .handle_inbound_data("node-a", &data_frame("tun-owned", 1, b"", true))
            .unwrap();
        let mut got = Vec::new();
        stream.read_to_end(&mut got).await.unwrap();
        assert_eq!(got, b"evil");
    }

    #[tokio::test]
    async fn tunnel_first_inbound_seq_is_validated() {
        let router = NodeTunnelRouter::new();
        let (_s, _c) = open_on(&router, "node-seq", "tun-seq", 8).await;
        let bad = data_frame("tun-seq", 99, b"x", false);
        assert!(matches!(
            router.handle_inbound_data("node-seq", &bad),
            Err(NodeTunnelError::SequenceMismatch { .. })
        ));
        router
            .handle_inbound_data("node-seq", &data_frame("tun-seq", 0, b"x", false))
            .unwrap();
    }

    #[tokio::test]
    async fn tunnel_slow_consumer_overflow_closes_only_that_tunnel() {
        let router = NodeTunnelRouter::new();
        let (mut stream, mut ctrl) = open_on(&router, "node-slow", "tun-slow", 8).await;
        let mut overflowed = false;
        for seq in 0..(DEFAULT_TUNNEL_CHANNEL_CAPACITY as u64 + 2) {
            let f = data_frame("tun-slow", seq, b"z", false);
            if matches!(
                router.handle_inbound_data("node-slow", &f),
                Err(NodeTunnelError::InboundQueueFull { .. })
            ) {
                overflowed = true;
                break;
            }
        }
        assert!(overflowed, "full queue must be reported, never awaited");
        assert_eq!(router.active_tunnel_count(), 0);
        match ctrl.recv().await.unwrap() {
            ServerFrame::TunnelClose(c) => assert_eq!(c.tunnel_id, "tun-slow"),
            other => panic!("expected TunnelClose, got {other:?}"),
        }
        let mut sink = Vec::new();
        let err = stream.read_to_end(&mut sink).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::ConnectionReset);
    }

    #[tokio::test]
    async fn tunnel_cancelled_open_cleans_up_and_notifies_node() {
        let router = NodeTunnelRouter::new();
        let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<ServerFrame>(8);
        let (bin_tx, _bin_rx) = mpsc::channel::<Vec<u8>>(8);
        router.register_node("node-cancel", ctrl_tx, bin_tx);

        let r = router.clone();
        let task = tokio::spawn(async move {
            r.open_tunnel(
                "node-cancel",
                open_req("tun-cancel"),
                Duration::from_secs(30),
            )
            .await
        });
        match ctrl_rx.recv().await.unwrap() {
            ServerFrame::TunnelOpen(o) => assert_eq!(o.tunnel_id, "tun-cancel"),
            other => panic!("expected TunnelOpen, got {other:?}"),
        }
        assert_eq!(router.active_tunnel_count(), 1);
        task.abort();
        let _ = task.await;

        assert_eq!(router.active_tunnel_count(), 0);
        match ctrl_rx.recv().await.unwrap() {
            ServerFrame::TunnelClose(c) => assert_eq!(c.tunnel_id, "tun-cancel"),
            other => panic!("expected TunnelClose, got {other:?}"),
        }
        // Id is reusable: no leaked pending entry.
        assert!(!router.handle_open_ack("node-cancel", "tun-cancel", true, None));
    }

    #[test]
    fn tunnel_chunked_decoder_is_incremental_and_handles_split_input() {
        let body = b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        let mut dec = ChunkedDecoder::default();
        let mut got = None;
        for end in 1..=body.len() {
            got = dec.feed(&body[..end]).unwrap();
            if got.is_some() {
                assert_eq!(end, body.len());
            }
        }
        assert_eq!(got.unwrap(), b"hello world");

        let mut dec = ChunkedDecoder::default();
        assert!(dec.feed(b"zz\r\n").is_err());
        let mut dec = ChunkedDecoder::default();
        assert!(
            dec.feed(&vec![b'a'; MAX_CHUNK_SIZE_LINE_BYTES + 8])
                .is_err()
        );
    }
}
