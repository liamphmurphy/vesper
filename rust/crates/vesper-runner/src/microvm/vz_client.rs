//! Host client for the macOS `vesper-vz` Swift helper (`macos/Sources/VesperVZ`).
//!
//! Speaks newline-delimited JSON-RPC over a Unix domain socket, using Unix
//! `SCM_RIGHTS` ancillary file-descriptor passing (`libc::sendmsg` /
//! `libc::recvmsg`) to transfer guest `AF_VSOCK` / socket file descriptors from
//! `vesper-vz` back to the Rust host process.
//!
//! Wire convention:
//! - Requests are single-line JSON [`RpcRequest`] objects terminated by `\n`.
//! - Responses are single-line JSON [`RpcResponse`] objects terminated by `\n`.
//! - Unsolicited host-bound events (such as guest-initiated connections to
//!   `listen_ports`) are single-line JSON [`RpcEvent`] objects terminated by
//!   `\n`.
//! - For `dial_vsock` responses and `vsock_accept` events, `vesper-vz` attaches
//!   the connected socket FD to the JSON line via `SCM_RIGHTS` and sets
//!   `"has_fd": true`.

#[cfg(unix)]
use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
#[cfg(unix)]
use std::sync::Mutex as StdMutex;
#[cfg(unix)]
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

#[cfg(unix)]
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};

#[cfg(unix)]
use base64::Engine as _;
#[cfg(unix)]
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use tokio::io::Interest;
#[cfg(unix)]
use tokio::net::UnixStream;
#[cfg(unix)]
use tokio::sync::{Mutex, oneshot};
#[cfg(unix)]
use tokio::task::JoinHandle;
#[cfg(unix)]
use vesper_guest_proto::{Client, PORT_RPC};

use super::driver::{BoxFuture, Driver, Vm, VmConfig};
#[cfg(unix)]
use super::driver::{ByteStream, GuestClient, VSockHandler, VmDialer};

/// Default boot timeout when [`VmConfig::boot_timeout`] is zero.
pub const DEFAULT_BOOT_TIMEOUT: Duration = Duration::from_secs(15);

/// Per-attempt timeout for the guest-agent readiness `Ping` RPC, matching
/// `driver_darwin.go`'s `waitReady`.
#[cfg(unix)]
const PING_ATTEMPT_TIMEOUT: Duration = Duration::from_millis(500);

/// Backoff between guest-agent readiness `Ping` retries, matching
/// `driver_darwin.go`'s `waitReady`.
#[cfg(unix)]
const READY_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Event name sent by `vesper-vz` when a guest connects to a listened vsock port.
pub const EVENT_VSOCK_ACCEPT: &str = "vsock_accept";

/// JSON-RPC request line sent to `vesper-vz`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcRequest {
    pub id: u64,
    pub method: String,
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub params: serde_json::Value,
}

/// JSON-RPC response line received from `vesper-vz`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcResponse {
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// True when this response is accompanied by an `SCM_RIGHTS` file descriptor.
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_fd: bool,
}

/// Unsolicited event sent from `vesper-vz` over the control socket.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcEvent {
    pub event: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub vm_id: String,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub port: u32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_fd: bool,
}

/// Raw inbound frame decoded from `vesper-vz` before routing as a response or event.
#[cfg(unix)]
#[derive(Debug, Deserialize)]
struct InboundFrame {
    #[serde(default)]
    id: u64,
    #[serde(default)]
    event: Option<String>,
    #[serde(default)]
    vm_id: String,
    #[serde(default)]
    port: u32,
    #[serde(default)]
    result: Option<serde_json::Value>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    has_fd: bool,
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriveSpecWire {
    pub path: String,
    pub read_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VirtioFsSpecWire {
    pub tag: String,
    pub host_dir: String,
    pub read_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MacOsBootWire {
    /// Base64-encoded `VZMacHardwareModel` data representation.
    pub hardware_model: String,
    pub aux_storage_path: String,
    pub machine_id_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartParams {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kernel_path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command_line: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub macos: Option<MacOsBootWire>,
    pub cpus: u32,
    pub memory_bytes: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drives: Vec<DriveSpecWire>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shares: Vec<VirtioFsSpecWire>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub listen_ports: Vec<u32>,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub boot_timeout_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StartResult {
    #[serde(default)]
    pub vm_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DialVsockParams {
    pub vm_id: String,
    pub port: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetMemoryTargetParams {
    pub vm_id: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VmIdParams {
    pub vm_id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ConsoleOutputResult {
    #[serde(default)]
    pub output: String,
}

// ---------------------------------------------------------------------------
// Unix SCM_RIGHTS file-descriptor passing helpers
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[repr(C)]
union CmsgBuf {
    _align: libc::cmsghdr,
    // Enough room for multiple coalesced SCM_RIGHTS file descriptors.
    buf: [u8; 256],
}

/// Sends `data` (must be non-empty) together with `fd` as an `SCM_RIGHTS`
/// ancillary message over Unix domain socket `sock`.
#[cfg(unix)]
pub fn send_fd(sock: BorrowedFd<'_>, data: &[u8], fd: BorrowedFd<'_>) -> io::Result<usize> {
    if data.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "send_fd requires at least one byte of payload",
        ));
    }

    let fd_size = std::mem::size_of::<RawFd>() as libc::c_uint;
    let cmsg_space = unsafe { libc::CMSG_SPACE(fd_size) } as usize;
    let cmsg_len = unsafe { libc::CMSG_LEN(fd_size) };
    if cmsg_space > std::mem::size_of::<CmsgBuf>() {
        return Err(io::Error::other("SCM_RIGHTS control buffer too small"));
    }

    let mut iov = libc::iovec {
        iov_base: data.as_ptr().cast_mut().cast(),
        iov_len: data.len(),
    };
    let mut cmsg_storage = CmsgBuf { buf: [0u8; 256] };

    // SAFETY: `msghdr` may contain platform-specific padding fields; zeroing
    // initializes all of them before populating the portable fields.
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = unsafe { cmsg_storage.buf.as_mut_ptr() }.cast();
    msg.msg_controllen = cmsg_space as _;

    // SAFETY: `msg_control` is properly aligned via `CmsgBuf` and sized to
    // `cmsg_space >= CMSG_SPACE(sizeof(RawFd))`.
    let cmsg = unsafe { libc::CMSG_FIRSTHDR(&msg) };
    if cmsg.is_null() {
        return Err(io::Error::other("CMSG_FIRSTHDR returned null"));
    }
    unsafe {
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = cmsg_len as _;
        let raw_fd: RawFd = fd.as_raw_fd();
        std::ptr::copy_nonoverlapping(
            (&raw_fd as *const RawFd).cast::<u8>(),
            libc::CMSG_DATA(cmsg),
            std::mem::size_of::<RawFd>(),
        );
    }

    loop {
        let rc = unsafe { libc::sendmsg(sock.as_raw_fd(), &msg, 0) };
        if rc >= 0 {
            return Ok(rc as usize);
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        return Err(err);
    }
}

/// Receives up to `buf.len()` bytes and all attached `SCM_RIGHTS` file
/// descriptors from Unix domain socket `sock`.
#[cfg(unix)]
pub fn recv_fds(sock: BorrowedFd<'_>, buf: &mut [u8]) -> io::Result<(usize, Vec<OwnedFd>)> {
    if buf.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "recv_fds requires a non-empty buffer",
        ));
    }

    let raw_fd_size = std::mem::size_of::<RawFd>();
    let header_len = unsafe { libc::CMSG_LEN(0) } as usize;

    let mut iov = libc::iovec {
        iov_base: buf.as_mut_ptr().cast(),
        iov_len: buf.len(),
    };
    let mut cmsg_storage = CmsgBuf { buf: [0u8; 256] };

    // SAFETY: Zero-initialize platform padding fields on `msghdr`.
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = unsafe { cmsg_storage.buf.as_mut_ptr() }.cast();
    msg.msg_controllen = std::mem::size_of::<CmsgBuf>() as _;

    #[cfg(target_os = "linux")]
    let flags = libc::MSG_CMSG_CLOEXEC;
    #[cfg(not(target_os = "linux"))]
    let flags = 0;

    let n = loop {
        let rc = unsafe { libc::recvmsg(sock.as_raw_fd(), &mut msg, flags) };
        if rc >= 0 {
            break rc as usize;
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        return Err(err);
    };

    let mut received_fds = Vec::new();
    let mut cmsg = unsafe { libc::CMSG_FIRSTHDR(&msg) };
    while !cmsg.is_null() {
        let (level, ty, len) = unsafe { ((*cmsg).cmsg_level, (*cmsg).cmsg_type, (*cmsg).cmsg_len) };
        #[allow(clippy::unnecessary_cast)]
        let cmsg_len_usize = len as usize;
        if level == libc::SOL_SOCKET && ty == libc::SCM_RIGHTS && cmsg_len_usize >= header_len {
            let payload_len = cmsg_len_usize - header_len;
            let count = payload_len / raw_fd_size;
            let data_ptr = unsafe { libc::CMSG_DATA(cmsg) };
            for i in 0..count {
                let mut raw_fd: RawFd = -1;
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        data_ptr.add(i * raw_fd_size),
                        (&mut raw_fd as *mut RawFd).cast::<u8>(),
                        raw_fd_size,
                    );
                }
                if raw_fd >= 0 {
                    #[cfg(not(target_os = "linux"))]
                    unsafe {
                        let _ = libc::fcntl(raw_fd, libc::F_SETFD, libc::FD_CLOEXEC);
                    }
                    // SAFETY: The kernel just transferred ownership of `raw_fd`
                    // to this process via `SCM_RIGHTS`.
                    received_fds.push(unsafe { OwnedFd::from_raw_fd(raw_fd) });
                }
            }
        }
        cmsg = unsafe { libc::CMSG_NXTHDR(&msg, cmsg) };
    }

    Ok((n, received_fds))
}

/// Receives up to `buf.len()` bytes and an optional `SCM_RIGHTS` file
/// descriptor from Unix domain socket `sock`.
#[cfg(unix)]
pub fn recv_fd(sock: BorrowedFd<'_>, buf: &mut [u8]) -> io::Result<(usize, Option<OwnedFd>)> {
    let (n, mut fds) = recv_fds(sock, buf)?;
    let first = if fds.is_empty() {
        None
    } else {
        Some(fds.remove(0))
    };
    // Any extra FDs in `fds` are dropped (closed) automatically via `OwnedFd`.
    Ok((n, first))
}

/// Async wrapper around [`send_fd`] for non-blocking [`tokio::net::UnixStream`].
#[cfg(unix)]
pub async fn send_fd_async(
    stream: &UnixStream,
    data: &[u8],
    fd: BorrowedFd<'_>,
) -> io::Result<usize> {
    loop {
        stream.writable().await?;
        match stream.try_io(Interest::WRITABLE, || send_fd(stream.as_fd(), data, fd)) {
            Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            res => return res,
        }
    }
}

/// Async wrapper around [`recv_fds`] for non-blocking [`tokio::net::UnixStream`].
#[cfg(unix)]
pub async fn recv_fds_async(
    stream: &UnixStream,
    buf: &mut [u8],
) -> io::Result<(usize, Vec<OwnedFd>)> {
    loop {
        stream.readable().await?;
        match stream.try_io(Interest::READABLE, || recv_fds(stream.as_fd(), buf)) {
            Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            res => return res,
        }
    }
}

/// Async wrapper around [`recv_fd`] for non-blocking [`tokio::net::UnixStream`].
#[cfg(unix)]
pub async fn recv_fd_async(
    stream: &UnixStream,
    buf: &mut [u8],
) -> io::Result<(usize, Option<OwnedFd>)> {
    loop {
        stream.readable().await?;
        match stream.try_io(Interest::READABLE, || recv_fd(stream.as_fd(), buf)) {
            Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            res => return res,
        }
    }
}

/// Writes all bytes in `buf` to a shared [`tokio::net::UnixStream`].
#[cfg(unix)]
async fn write_all_shared(stream: &UnixStream, mut buf: &[u8]) -> io::Result<()> {
    while !buf.is_empty() {
        stream.writable().await?;
        match stream.try_write(buf) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "vesper-vz: short write on control socket",
                ));
            }
            Ok(n) => buf = &buf[n..],
            Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Converts a received socket [`OwnedFd`] into a non-blocking Tokio [`UnixStream`].
#[cfg(unix)]
pub fn owned_fd_to_unix_stream(fd: OwnedFd) -> io::Result<UnixStream> {
    let std_stream = std::os::unix::net::UnixStream::from(fd);
    std_stream.set_nonblocking(true)?;
    UnixStream::from_std(std_stream)
}

// ---------------------------------------------------------------------------
// VzDriver & VzVm
// ---------------------------------------------------------------------------

#[cfg(unix)]
struct ControlReaderState {
    read_buf: Vec<u8>,
    pending_fds: VecDeque<OwnedFd>,
}

#[cfg(unix)]
impl ControlReaderState {
    fn new() -> Self {
        Self {
            read_buf: Vec::new(),
            pending_fds: VecDeque::new(),
        }
    }

    async fn read_frame(&mut self, stream: &UnixStream) -> io::Result<InboundFrame> {
        let mut tmp = [0u8; 4096];
        loop {
            if let Some(pos) = self.read_buf.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = self.read_buf.drain(..=pos).collect();
                let frame: InboundFrame = serde_json::from_slice(&line)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                return Ok(frame);
            }
            let (n, fds) = recv_fds_async(stream, &mut tmp).await?;
            for fd in fds {
                self.pending_fds.push_back(fd);
            }
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "vesper-vz: control socket closed",
                ));
            }
            self.read_buf.extend_from_slice(&tmp[..n]);
        }
    }

    fn take_fd(&mut self) -> Option<OwnedFd> {
        self.pending_fds.pop_front()
    }
}

#[cfg(unix)]
struct PendingCall {
    expects_fd: bool,
    tx: oneshot::Sender<io::Result<(RpcResponse, Option<OwnedFd>)>>,
}

#[cfg(unix)]
#[derive(Default)]
struct PendingState {
    closed: bool,
    calls: HashMap<u64, PendingCall>,
}

#[cfg(unix)]
type PendingMap = Arc<StdMutex<PendingState>>;

/// Dispatches an accepted inbound vsock FD to the registered listener handler.
#[cfg(unix)]
fn dispatch_vsock_accept(listeners: &HashMap<u32, VSockHandler>, port: u32, fd: Option<OwnedFd>) {
    let Some(fd) = fd else {
        tracing::warn!(port, "vesper-vz vsock_accept event missing SCM_RIGHTS fd");
        return;
    };
    let Some(handler) = listeners.get(&port).cloned() else {
        tracing::warn!(port, "vesper-vz vsock_accept for unregistered port");
        drop(fd);
        return;
    };
    match owned_fd_to_unix_stream(fd) {
        Ok(stream) => {
            tokio::spawn(async move {
                handler(Box::new(stream));
            });
        }
        Err(err) => {
            tracing::warn!(port, %err, "vesper-vz vsock_accept: convert fd to stream");
        }
    }
}

/// Background control-socket reader loop demultiplexing RPC responses and
/// unsolicited `vsock_accept` events.
#[cfg(unix)]
async fn run_control_reader(
    stream: Arc<UnixStream>,
    mut state: ControlReaderState,
    pending: PendingMap,
    listeners: HashMap<u32, VSockHandler>,
) {
    let reason = loop {
        let frame = match state.read_frame(&stream).await {
            Ok(f) => f,
            Err(err) => break err,
        };
        if let Some(ev) = frame.event {
            let fd = if frame.has_fd || ev == EVENT_VSOCK_ACCEPT {
                state.take_fd()
            } else {
                None
            };
            if ev == EVENT_VSOCK_ACCEPT {
                dispatch_vsock_accept(&listeners, frame.port, fd);
            } else {
                tracing::debug!(event = %ev, vm_id = %frame.vm_id, "ignoring unknown vesper-vz event");
            }
            continue;
        }
        let call = pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .calls
            .remove(&frame.id);
        let expects_fd = call.as_ref().is_some_and(|c| c.expects_fd);
        let fd = if frame.has_fd || (expects_fd && frame.error.is_none()) {
            state.take_fd()
        } else {
            None
        };
        let resp = RpcResponse {
            id: frame.id,
            result: frame.result,
            error: frame.error,
            has_fd: frame.has_fd,
        };
        if let Some(call) = call {
            let _ = call.tx.send(Ok((resp, fd)));
        }
    };

    let drained: Vec<PendingCall> = {
        let mut st = pending.lock().unwrap_or_else(|e| e.into_inner());
        st.closed = true;
        st.calls.drain().map(|(_, c)| c).collect()
    };
    for call in drained {
        let _ = call
            .tx
            .send(Err(io::Error::new(reason.kind(), reason.to_string())));
    }
}

/// [`Driver`] that talks to the macOS `vesper-vz` helper over a Unix socket.
#[derive(Clone, Debug)]
pub struct VzDriver {
    socket_path: PathBuf,
    boot_timeout: Duration,
}

impl VzDriver {
    pub fn new(socket_path: impl Into<PathBuf>) -> Self {
        Self {
            socket_path: socket_path.into(),
            boot_timeout: DEFAULT_BOOT_TIMEOUT,
        }
    }

    pub fn with_boot_timeout(mut self, timeout: Duration) -> Self {
        self.boot_timeout = timeout;
        self
    }

    pub fn socket_path(&self) -> &PathBuf {
        &self.socket_path
    }
}

#[cfg(unix)]
impl Driver for VzDriver {
    fn start(&self, cfg: VmConfig) -> BoxFuture<'_, io::Result<Arc<dyn Vm>>> {
        Box::pin(async move {
            if cfg.kernel_path.as_os_str().is_empty() && cfg.macos.is_none() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "microvm: kernel_path is required",
                ));
            }
            if cfg.drives.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "microvm: at least one rootfs drive is required",
                ));
            }

            let timeout = if !cfg.boot_timeout.is_zero() {
                cfg.boot_timeout
            } else if !self.boot_timeout.is_zero() {
                self.boot_timeout
            } else {
                DEFAULT_BOOT_TIMEOUT
            };
            let listeners = cfg.listeners;
            let mut listen_ports: Vec<u32> = listeners.keys().copied().collect();
            listen_ports.sort_unstable();

            let params = StartParams {
                kernel_path: cfg.kernel_path.to_string_lossy().into_owned(),
                command_line: cfg.command_line,
                macos: cfg.macos.map(|m| MacOsBootWire {
                    hardware_model: BASE64_STANDARD.encode(&m.hardware_model),
                    aux_storage_path: m.aux_storage_path.to_string_lossy().into_owned(),
                    machine_id_path: m.machine_id_path.to_string_lossy().into_owned(),
                }),
                cpus: if cfg.cpus < 1 { 2 } else { cfg.cpus },
                memory_bytes: cfg.memory_bytes.max(256 << 20),
                drives: cfg
                    .drives
                    .into_iter()
                    .map(|d| DriveSpecWire {
                        path: d.path.to_string_lossy().into_owned(),
                        read_only: d.read_only,
                    })
                    .collect(),
                shares: cfg
                    .shares
                    .into_iter()
                    .map(|s| VirtioFsSpecWire {
                        tag: s.tag,
                        host_dir: s.host_dir.to_string_lossy().into_owned(),
                        read_only: s.read_only,
                    })
                    .collect(),
                listen_ports,
                boot_timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
            };

            let deadline = tokio::time::Instant::now() + timeout;
            let stream = Arc::new(UnixStream::connect(&self.socket_path).await?);
            let mut reader_state = ControlReaderState::new();
            let req = RpcRequest {
                id: 1,
                method: "start".to_owned(),
                params: serde_json::to_value(&params)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?,
            };
            let mut line = serde_json::to_vec(&req)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
            line.push(b'\n');
            write_all_shared(&stream, &line).await?;

            // Read frames until we see response id 1; dispatch any early
            // vsock_accept events emitted during guest boot.
            let resp = loop {
                let frame = reader_state.read_frame(&stream).await?;
                if let Some(ev) = frame.event {
                    let fd = if frame.has_fd || ev == EVENT_VSOCK_ACCEPT {
                        reader_state.take_fd()
                    } else {
                        None
                    };
                    if ev == EVENT_VSOCK_ACCEPT {
                        dispatch_vsock_accept(&listeners, frame.port, fd);
                    }
                    continue;
                }
                break RpcResponse {
                    id: frame.id,
                    result: frame.result,
                    error: frame.error,
                    has_fd: frame.has_fd,
                };
            };

            if resp.id != 1 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("vesper-vz start: unexpected rpc id {}", resp.id),
                ));
            }
            if let Some(err) = resp.error {
                return Err(io::Error::other(format!("vesper-vz start: {err}")));
            }
            let start_res: StartResult = match resp.result {
                Some(v) if !v.is_null() => serde_json::from_value(v)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?,
                _ => StartResult::default(),
            };

            let pending: PendingMap = Arc::new(StdMutex::new(PendingState::default()));
            let reader_task = tokio::spawn(run_control_reader(
                Arc::clone(&stream),
                reader_state,
                Arc::clone(&pending),
                listeners,
            ));

            let vm = Arc::new(VzVm {
                inner: Arc::new(VzVmInner {
                    vm_id: start_res.vm_id,
                    stream,
                    write_lock: Mutex::new(()),
                    pending,
                    next_id: AtomicU64::new(2),
                    reader_task: StdMutex::new(Some(reader_task)),
                }),
            });
            if let Err(err) = vm.wait_ready(deadline).await {
                let console = tokio::time::timeout(Duration::from_secs(2), vm.console_output())
                    .await
                    .unwrap_or_default();
                let _ = tokio::time::timeout(Duration::from_secs(5), vm.stop()).await;
                return Err(io::Error::new(
                    err.kind(),
                    format!("microvm boot ready: {err} (console={console:?})"),
                ));
            }
            Ok(vm as Arc<dyn Vm>)
        })
    }
}

#[cfg(not(unix))]
impl Driver for VzDriver {
    fn start(&self, _cfg: VmConfig) -> BoxFuture<'_, io::Result<Arc<dyn Vm>>> {
        Box::pin(async {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "vesper-vz driver requires a Unix platform",
            ))
        })
    }
}

#[cfg(unix)]
struct VzVmInner {
    vm_id: String,
    stream: Arc<UnixStream>,
    write_lock: Mutex<()>,
    pending: PendingMap,
    next_id: AtomicU64,
    reader_task: StdMutex<Option<JoinHandle<()>>>,
}

#[cfg(unix)]
impl Drop for VzVmInner {
    fn drop(&mut self) {
        if let Some(handle) = self
            .reader_task
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            handle.abort();
        }
    }
}

#[cfg(unix)]
impl VzVmInner {
    async fn call_with_fd(
        &self,
        method: &str,
        params: serde_json::Value,
        expects_fd: bool,
    ) -> io::Result<(serde_json::Value, Option<OwnedFd>)> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let req = RpcRequest {
            id,
            method: method.to_owned(),
            params,
        };
        let mut line =
            serde_json::to_vec(&req).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        line.push(b'\n');

        let (tx, rx) = oneshot::channel();
        {
            let mut st = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            if st.closed {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "vesper-vz: control socket closed",
                ));
            }
            st.calls.insert(id, PendingCall { expects_fd, tx });
        }

        let write_res = {
            let _guard = self.write_lock.lock().await;
            write_all_shared(&self.stream, &line).await
        };
        if let Err(err) = write_res {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .calls
                .remove(&id);
            return Err(err);
        }

        let (resp, fd) = rx.await.map_err(|_| {
            io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "vesper-vz: control socket closed",
            )
        })??;
        if resp.id != id {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "vesper-vz {method}: mismatched rpc id: got {}, expected {id}",
                    resp.id
                ),
            ));
        }
        if let Some(err) = resp.error {
            return Err(io::Error::other(format!("vesper-vz {method}: {err}")));
        }
        Ok((resp.result.unwrap_or(serde_json::Value::Null), fd))
    }

    fn is_closed(&self) -> bool {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .closed
    }

    async fn dial_vsock_inner(&self, port: u32) -> io::Result<Box<dyn ByteStream>> {
        let params = serde_json::to_value(DialVsockParams {
            vm_id: self.vm_id.clone(),
            port,
        })
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let (_val, fd) = self.call_with_fd("dial_vsock", params, true).await?;
        let fd = fd.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "vesper-vz dial_vsock: response missing SCM_RIGHTS fd",
            )
        })?;
        let stream = owned_fd_to_unix_stream(fd)?;
        Ok(Box::new(stream))
    }
}

/// Running microVM managed by the macOS `vesper-vz` helper.
#[cfg(unix)]
pub struct VzVm {
    inner: Arc<VzVmInner>,
}

#[cfg(unix)]
impl VzVm {
    pub fn vm_id(&self) -> &str {
        &self.inner.vm_id
    }

    /// Polls the guest agent's `Ping` RPC over `PORT_RPC` until it succeeds or
    /// `deadline` expires, matching `driver_darwin.go`'s `waitReady`.
    ///
    /// `vesper-vz`'s `start` RPC only waits up to 1.5 s for the guest's
    /// `PORT_READY` knock; slower cold or spare boots return from `start`
    /// before `vesper-guest-agent` binds `PORT_RPC`, so `VzDriver::start` must
    /// verify `Ping` before handing the VM to callers.
    async fn wait_ready(&self, deadline: tokio::time::Instant) -> io::Result<()> {
        let client = self.client();
        let mut last_err: Option<String> = None;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                let msg = match last_err {
                    Some(e) => format!("context deadline exceeded (last ping err: {e})"),
                    None => "context deadline exceeded".to_owned(),
                };
                return Err(io::Error::new(io::ErrorKind::TimedOut, msg));
            }
            let attempt_timeout = remaining.min(PING_ATTEMPT_TIMEOUT);
            match tokio::time::timeout(attempt_timeout, client.ping()).await {
                Ok(Ok(_)) => return Ok(()),
                Ok(Err(e)) => {
                    if self.inner.is_closed() {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            format!("vesper-vz control socket closed: {e}"),
                        ));
                    }
                    last_err = Some(e.to_string());
                }
                Err(_) => {
                    last_err = Some("ping attempt timed out".to_owned());
                }
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                let msg = match last_err {
                    Some(e) => format!("context deadline exceeded (last ping err: {e})"),
                    None => "context deadline exceeded".to_owned(),
                };
                return Err(io::Error::new(io::ErrorKind::TimedOut, msg));
            }
            tokio::time::sleep(remaining.min(READY_POLL_INTERVAL)).await;
        }
    }
}

#[cfg(unix)]
impl Vm for VzVm {
    fn can_pause(&self) -> bool {
        true
    }

    fn client(&self) -> GuestClient {
        let inner = Arc::clone(&self.inner);
        Client::new(VmDialer::new(move || {
            let inner = Arc::clone(&inner);
            async move { inner.dial_vsock_inner(PORT_RPC).await }
        }))
    }

    fn dial_vsock(&self, port: u32) -> BoxFuture<'_, io::Result<Box<dyn ByteStream>>> {
        Box::pin(async move { self.inner.dial_vsock_inner(port).await })
    }

    fn set_memory_target(&self, bytes: u64) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async move {
            let params = serde_json::to_value(SetMemoryTargetParams {
                vm_id: self.inner.vm_id.clone(),
                bytes,
            })
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
            self.inner
                .call_with_fd("set_memory_target", params, false)
                .await?;
            Ok(())
        })
    }

    fn console_output(&self) -> BoxFuture<'_, String> {
        Box::pin(async move {
            let params = match serde_json::to_value(VmIdParams {
                vm_id: self.inner.vm_id.clone(),
            }) {
                Ok(v) => v,
                Err(_) => return String::new(),
            };
            match self
                .inner
                .call_with_fd("console_output", params, false)
                .await
            {
                Ok((val, _)) => serde_json::from_value::<ConsoleOutputResult>(val)
                    .map(|r| r.output)
                    .unwrap_or_default(),
                Err(_) => String::new(),
            }
        })
    }

    fn stop(&self) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async move {
            let params = serde_json::to_value(VmIdParams {
                vm_id: self.inner.vm_id.clone(),
            })
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
            self.inner.call_with_fd("stop", params, false).await?;
            Ok(())
        })
    }

    fn pause(&self) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async move {
            let params = serde_json::to_value(VmIdParams {
                vm_id: self.inner.vm_id.clone(),
            })
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
            self.inner.call_with_fd("pause", params, false).await?;
            Ok(())
        })
    }

    fn resume(&self) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async move {
            let params = serde_json::to_value(VmIdParams {
                vm_id: self.inner.vm_id.clone(),
            })
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
            self.inner.call_with_fd("resume", params, false).await?;
            Ok(())
        })
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::super::driver::DriveSpec;
    use super::super::egress::{Egress, EgressConfig};
    use super::*;
    use std::path::Path;
    use std::process::Command;
    use std::sync::OnceLock;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixListener;
    use vesper_guest_proto::{
        ExecReq, OP_PING, PORT_EGRESS_DNS, PORT_EGRESS_TCP, PingResp, Request, read_dns_frame,
        read_frame, write_dns_frame, write_response,
    };

    /// Serves a single guest-agent `OP_PING` RPC on `guest_end` and returns the
    /// host end of the socket pair.
    fn spawn_ping_responder() -> UnixStream {
        let (host_end, mut guest_end) = UnixStream::pair().unwrap();
        tokio::spawn(async move {
            if let Ok(frame) = read_frame(&mut guest_end).await
                && let Ok(req) = serde_json::from_slice::<Request>(&frame.data)
                && req.op == OP_PING
            {
                let resp = PingResp {
                    version: "test".to_owned(),
                    boot_time_ns: 1,
                };
                let _ = write_response(&mut guest_end, req.id, Some(&resp)).await;
            }
        });
        host_end
    }

    async fn send_rpc_resp(
        stream: &mut UnixStream,
        id: u64,
        result: Option<serde_json::Value>,
        error: Option<&str>,
    ) {
        let resp = RpcResponse {
            id,
            result,
            error: error.map(ToOwned::to_owned),
            has_fd: false,
        };
        let mut out = serde_json::to_vec(&resp).unwrap();
        out.push(b'\n');
        stream.write_all(&out).await.unwrap();
    }

    async fn send_rpc_fd(stream: &UnixStream, id: u64, fd: BorrowedFd<'_>) {
        let resp = RpcResponse {
            id,
            result: Some(serde_json::Value::Null),
            error: None,
            has_fd: true,
        };
        let mut out = serde_json::to_vec(&resp).unwrap();
        out.push(b'\n');
        send_fd_async(stream, &out, fd).await.unwrap();
    }

    fn test_vm_config(boot_timeout: Duration) -> VmConfig {
        VmConfig {
            kernel_path: PathBuf::from("/tmp/vmlinux"),
            cpus: 2,
            memory_bytes: 512 << 20,
            drives: vec![DriveSpec {
                path: PathBuf::from("/tmp/root.erofs"),
                read_only: true,
            }],
            boot_timeout,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn scm_rights_roundtrip_over_unix_pair() {
        let (ctrl_a, ctrl_b) = UnixStream::pair().unwrap();
        let (data_host, mut data_guest) = UnixStream::pair().unwrap();

        let send_task = tokio::spawn(async move {
            send_fd_async(&ctrl_a, b"ok\n", data_host.as_fd())
                .await
                .unwrap();
        });

        let mut buf = [0u8; 16];
        let (n, fd) = recv_fd_async(&ctrl_b, &mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"ok\n");
        let fd = fd.expect("expected SCM_RIGHTS fd");
        send_task.await.unwrap();

        let mut host_stream = owned_fd_to_unix_stream(fd).unwrap();
        host_stream.write_all(b"hello-vsock").await.unwrap();
        let mut received = [0u8; 11];
        data_guest.read_exact(&mut received).await.unwrap();
        assert_eq!(&received, b"hello-vsock");
    }

    #[tokio::test]
    async fn vz_client_lifecycle_and_dial_vsock_with_scm_rights() {
        let tmp = tempfile::tempdir().unwrap();
        let sock_path = tmp.path().join("vesper-vz.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();

        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            let mut seen_methods = Vec::new();
            let mut last_target = 0u64;

            loop {
                line.clear();
                let n = reader.read_line(&mut line).await.unwrap();
                if n == 0 {
                    break;
                }
                let req: RpcRequest = serde_json::from_str(&line).unwrap();
                seen_methods.push(req.method.clone());

                match req.method.as_str() {
                    "start" => {
                        let resp = RpcResponse {
                            id: req.id,
                            result: Some(serde_json::json!({ "vm_id": "vm-test-1" })),
                            error: None,
                            has_fd: false,
                        };
                        let mut out = serde_json::to_vec(&resp).unwrap();
                        out.push(b'\n');
                        reader.get_mut().write_all(&out).await.unwrap();
                    }
                    "set_memory_target" => {
                        let p: SetMemoryTargetParams = serde_json::from_value(req.params).unwrap();
                        assert_eq!(p.vm_id, "vm-test-1");
                        last_target = p.bytes;
                        let resp = RpcResponse {
                            id: req.id,
                            result: Some(serde_json::Value::Null),
                            error: None,
                            has_fd: false,
                        };
                        let mut out = serde_json::to_vec(&resp).unwrap();
                        out.push(b'\n');
                        reader.get_mut().write_all(&out).await.unwrap();
                    }
                    "pause" | "resume" | "stop" => {
                        let p: VmIdParams = serde_json::from_value(req.params).unwrap();
                        assert_eq!(p.vm_id, "vm-test-1");
                        let resp = RpcResponse {
                            id: req.id,
                            result: Some(serde_json::Value::Null),
                            error: None,
                            has_fd: false,
                        };
                        let mut out = serde_json::to_vec(&resp).unwrap();
                        out.push(b'\n');
                        reader.get_mut().write_all(&out).await.unwrap();
                        if req.method == "stop" {
                            break;
                        }
                    }
                    "console_output" => {
                        let resp = RpcResponse {
                            id: req.id,
                            result: Some(serde_json::json!({ "output": "booted ok\n" })),
                            error: None,
                            has_fd: false,
                        };
                        let mut out = serde_json::to_vec(&resp).unwrap();
                        out.push(b'\n');
                        reader.get_mut().write_all(&out).await.unwrap();
                    }
                    "dial_vsock" => {
                        let p: DialVsockParams = serde_json::from_value(req.params).unwrap();
                        assert_eq!(p.vm_id, "vm-test-1");
                        let host_end = match p.port {
                            PORT_RPC => spawn_ping_responder(),
                            5050 => {
                                let (host_end, mut guest_end) = UnixStream::pair().unwrap();
                                tokio::spawn(async move {
                                    let mut buf = [0u8; 64];
                                    let n = guest_end.read(&mut buf).await.unwrap();
                                    guest_end.write_all(&buf[..n]).await.unwrap();
                                });
                                host_end
                            }
                            other => panic!("unexpected dial_vsock port: {other}"),
                        };
                        let resp = RpcResponse {
                            id: req.id,
                            result: Some(serde_json::Value::Null),
                            error: None,
                            has_fd: true,
                        };
                        let mut out = serde_json::to_vec(&resp).unwrap();
                        out.push(b'\n');
                        send_fd_async(reader.get_ref(), &out, host_end.as_fd())
                            .await
                            .unwrap();
                    }
                    other => panic!("unexpected rpc method: {other}"),
                }
            }
            (seen_methods, last_target)
        });

        let drv = VzDriver::new(&sock_path);
        let vm = drv
            .start(VmConfig {
                kernel_path: PathBuf::from("/tmp/vmlinux"),
                cpus: 2,
                memory_bytes: 512 << 20,
                drives: vec![DriveSpec {
                    path: PathBuf::from("/tmp/root.erofs"),
                    read_only: true,
                }],
                ..Default::default()
            })
            .await
            .unwrap();

        vm.set_memory_target(384 << 20).await.unwrap();
        vm.pause().await.unwrap();
        vm.resume().await.unwrap();
        assert_eq!(vm.console_output().await, "booted ok\n");

        let mut vsock = vm.dial_vsock(5050).await.unwrap();
        vsock.write_all(b"scm-rights-echo").await.unwrap();
        let mut echoed = [0u8; 15];
        vsock.read_exact(&mut echoed).await.unwrap();
        assert_eq!(&echoed, b"scm-rights-echo");

        vm.stop().await.unwrap();

        let (methods, last_target) = server_task.await.unwrap();
        assert_eq!(
            methods,
            vec![
                "start",
                "dial_vsock",
                "set_memory_target",
                "pause",
                "resume",
                "console_output",
                "dial_vsock",
                "stop",
            ]
        );
        assert_eq!(last_target, 384 << 20);
    }

    /// Minimal DNS A query packet for `domain` (e.g. `"api.vesper.internal"`).
    fn build_dns_a_query(id: u16, domain: &str) -> Vec<u8> {
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&id.to_be_bytes());
        pkt.extend_from_slice(&[0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
        for label in domain.split('.') {
            pkt.push(label.len() as u8);
            pkt.extend_from_slice(label.as_bytes());
        }
        pkt.push(0);
        pkt.extend_from_slice(&[0x00, 0x01, 0x00, 0x01]); // QTYPE=A, QCLASS=IN
        pkt
    }

    #[tokio::test]
    async fn vz_client_dispatches_vsock_accept_events_to_egress_proxy_interleaved_with_rpcs() {
        let tmp = tempfile::tempdir().unwrap();
        let sock_path = tmp.path().join("vesper-vz-events.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();

        let egress = Arc::new(Egress::new(EgressConfig::default()));
        let (guest_dns_tx, guest_dns_rx) = oneshot::channel::<UnixStream>();

        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();

            // 1. Receive start and verify listen_ports include egress DNS + TCP.
            reader.read_line(&mut line).await.unwrap();
            let req: RpcRequest = serde_json::from_str(&line).unwrap();
            assert_eq!(req.method, "start");
            let params: StartParams = serde_json::from_value(req.params).unwrap();
            assert!(params.listen_ports.contains(&PORT_EGRESS_DNS));
            assert!(params.listen_ports.contains(&PORT_EGRESS_TCP));

            let start_resp = RpcResponse {
                id: req.id,
                result: Some(serde_json::json!({ "vm_id": "vm-egress-1" })),
                error: None,
                has_fd: false,
            };
            let mut out = serde_json::to_vec(&start_resp).unwrap();
            out.push(b'\n');
            reader.get_mut().write_all(&out).await.unwrap();

            // 2. Push an unsolicited vsock_accept event for PORT_EGRESS_DNS
            //    BEFORE answering the next RPC to prove events & RPCs don't collide.
            let (host_dns, guest_dns) = UnixStream::pair().unwrap();
            let ev = RpcEvent {
                event: EVENT_VSOCK_ACCEPT.to_owned(),
                vm_id: "vm-egress-1".to_owned(),
                port: PORT_EGRESS_DNS,
                has_fd: true,
            };
            let mut ev_line = serde_json::to_vec(&ev).unwrap();
            ev_line.push(b'\n');
            send_fd_async(reader.get_ref(), &ev_line, host_dns.as_fd())
                .await
                .unwrap();
            let _ = guest_dns_tx.send(guest_dns);

            // 3. Answer readiness dial_vsock + console_output + stop cleanly.
            loop {
                line.clear();
                let n = reader.read_line(&mut line).await.unwrap();
                if n == 0 {
                    break;
                }
                let req: RpcRequest = serde_json::from_str(&line).unwrap();
                if req.method == "dial_vsock" {
                    let p: DialVsockParams = serde_json::from_value(req.params).unwrap();
                    assert_eq!(p.port, PORT_RPC);
                    let host_end = spawn_ping_responder();
                    let resp = RpcResponse {
                        id: req.id,
                        result: Some(serde_json::Value::Null),
                        error: None,
                        has_fd: true,
                    };
                    let mut out = serde_json::to_vec(&resp).unwrap();
                    out.push(b'\n');
                    send_fd_async(reader.get_ref(), &out, host_end.as_fd())
                        .await
                        .unwrap();
                    continue;
                }
                let result = if req.method == "console_output" {
                    serde_json::json!({ "output": "egress ok" })
                } else {
                    serde_json::Value::Null
                };
                let resp = RpcResponse {
                    id: req.id,
                    result: Some(result),
                    error: None,
                    has_fd: false,
                };
                let mut out = serde_json::to_vec(&resp).unwrap();
                out.push(b'\n');
                reader.get_mut().write_all(&out).await.unwrap();
                if req.method == "stop" {
                    break;
                }
            }
        });

        let drv = VzDriver::new(&sock_path);
        let vm = drv
            .start(VmConfig {
                kernel_path: PathBuf::from("/tmp/vmlinux"),
                cpus: 2,
                memory_bytes: 512 << 20,
                drives: vec![DriveSpec {
                    path: PathBuf::from("/tmp/root.erofs"),
                    read_only: true,
                }],
                listeners: egress.listeners(),
                ..Default::default()
            })
            .await
            .unwrap();

        // Interleave an RPC while the guest queries EgressProxy DNS over vsock_accept.
        assert_eq!(vm.console_output().await, "egress ok");

        let mut guest_dns = guest_dns_rx.await.unwrap();
        let query = build_dns_a_query(0x4242, "api.vesper.internal");
        write_dns_frame(&mut guest_dns, &query).await.unwrap();
        let resp_pkt = read_dns_frame(&mut guest_dns).await.unwrap();
        assert_eq!(&resp_pkt[0..2], &0x4242u16.to_be_bytes());
        // Last 4 bytes of A-record answer are the synthetic IPv4 address in 198.18.0.0/15.
        let ip = &resp_pkt[resp_pkt.len() - 4..];
        assert_eq!(ip[0], 198);
        assert!(
            ip[1] == 18 || ip[1] == 19,
            "unexpected synthetic ip: {ip:?}"
        );

        vm.stop().await.unwrap();
        server_task.await.unwrap();
    }

    fn guest_agent_bin() -> &'static Path {
        static BIN: OnceLock<PathBuf> = OnceLock::new();
        BIN.get_or_init(|| {
            if let Ok(override_path) = std::env::var("VESPER_GUEST_AGENT_BIN")
                && !override_path.is_empty()
            {
                return PathBuf::from(override_path);
            }
            let exe = std::env::current_exe().expect("test binary path");
            let profile_dir = exe
                .parent()
                .and_then(Path::parent)
                .expect("target profile directory");
            let target = profile_dir.parent().expect("target directory");
            let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
            let mut build = Command::new(env!("CARGO"));
            build
                .args([
                    "build",
                    "--quiet",
                    "--package",
                    "vesper-guest-agent",
                    "--manifest-path",
                ])
                .arg(&manifest)
                .env("CARGO_TARGET_DIR", target);
            if profile_dir.file_name().is_some_and(|n| n == "release") {
                build.arg("--release");
            }
            let out = build.output().expect("build vesper-guest-agent");
            assert!(
                out.status.success(),
                "build vesper-guest-agent: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            profile_dir.join("vesper-guest-agent")
        })
    }

    #[tokio::test]
    async fn vz_client_end_to_end_with_live_guest_agent_binary() {
        let tmp = tempfile::tempdir().unwrap();
        let agent_sock = tmp.path().join("guest-agent.sock");
        let vz_sock = tmp.path().join("vesper-vz.sock");

        let bin = tokio::task::spawn_blocking(guest_agent_bin)
            .await
            .expect("build guest agent")
            .to_path_buf();

        let mut agent_child = tokio::process::Command::new(&bin)
            .arg("--listen-unix")
            .arg(&agent_sock)
            .kill_on_drop(true)
            .spawn()
            .expect("spawn vesper-guest-agent");

        // Wait up to 5s for the guest agent to bind its Unix RPC socket.
        let mut ready = false;
        for _ in 0..100 {
            if agent_sock.exists() {
                ready = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(ready, "vesper-guest-agent never bound {agent_sock:?}");

        let listener = UnixListener::bind(&vz_sock).unwrap();
        let agent_sock_srv = agent_sock.clone();
        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            loop {
                line.clear();
                let n = reader.read_line(&mut line).await.unwrap();
                if n == 0 {
                    break;
                }
                let req: RpcRequest = serde_json::from_str(&line).unwrap();
                match req.method.as_str() {
                    "start" => {
                        let resp = RpcResponse {
                            id: req.id,
                            result: Some(serde_json::json!({ "vm_id": "vm-live-agent" })),
                            error: None,
                            has_fd: false,
                        };
                        let mut out = serde_json::to_vec(&resp).unwrap();
                        out.push(b'\n');
                        reader.get_mut().write_all(&out).await.unwrap();
                    }
                    "dial_vsock" => {
                        let p: DialVsockParams = serde_json::from_value(req.params).unwrap();
                        assert_eq!(p.port, PORT_RPC);
                        let conn = UnixStream::connect(&agent_sock_srv).await.unwrap();
                        let resp = RpcResponse {
                            id: req.id,
                            result: Some(serde_json::Value::Null),
                            error: None,
                            has_fd: true,
                        };
                        let mut out = serde_json::to_vec(&resp).unwrap();
                        out.push(b'\n');
                        send_fd_async(reader.get_ref(), &out, conn.as_fd())
                            .await
                            .unwrap();
                    }
                    "stop" => {
                        let resp = RpcResponse {
                            id: req.id,
                            result: Some(serde_json::Value::Null),
                            error: None,
                            has_fd: false,
                        };
                        let mut out = serde_json::to_vec(&resp).unwrap();
                        out.push(b'\n');
                        reader.get_mut().write_all(&out).await.unwrap();
                        break;
                    }
                    other => panic!("unexpected rpc method: {other}"),
                }
            }
        });

        let drv = VzDriver::new(&vz_sock);
        let vm = drv
            .start(VmConfig {
                kernel_path: PathBuf::from("/tmp/vmlinux"),
                cpus: 2,
                memory_bytes: 512 << 20,
                drives: vec![DriveSpec {
                    path: PathBuf::from("/tmp/root.erofs"),
                    read_only: true,
                }],
                ..Default::default()
            })
            .await
            .unwrap();

        let client = vm.client();
        let pong = client.ping().await.expect("ping live vesper-guest-agent");
        assert!(!pong.version.is_empty());

        let mut proc = client
            .start_exec(&ExecReq {
                argv: vec![
                    "/bin/sh".into(),
                    "-c".into(),
                    "echo hello-from-guest".into(),
                ],
                dir: tmp.path().to_string_lossy().into_owned(),
                ..Default::default()
            })
            .await
            .expect("exec in live guest agent");
        let mut stdout = String::new();
        proc.take_stdout()
            .unwrap()
            .read_to_string(&mut stdout)
            .await
            .unwrap();
        let exit = proc.wait().await.expect("wait exit");
        assert_eq!(exit.code, 0);
        assert_eq!(stdout.trim(), "hello-from-guest");

        vm.stop().await.unwrap();
        let _ = agent_child.kill().await;
        server_task.await.unwrap();
    }

    #[tokio::test]
    async fn vz_client_start_waits_for_guest_ping_after_connection_reset() {
        let tmp = tempfile::tempdir().unwrap();
        let sock_path = tmp.path().join("vesper-vz-boot-race.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();

        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            let mut dial_attempts = 0usize;

            loop {
                line.clear();
                if reader.read_line(&mut line).await.unwrap() == 0 {
                    break;
                }
                let req: RpcRequest = serde_json::from_str(&line).unwrap();
                match req.method.as_str() {
                    "start" => {
                        send_rpc_resp(
                            reader.get_mut(),
                            req.id,
                            Some(serde_json::json!({ "vm_id": "vm-slow-boot" })),
                            None,
                        )
                        .await;
                    }
                    "dial_vsock" => {
                        let p: DialVsockParams = serde_json::from_value(req.params).unwrap();
                        assert_eq!(p.port, PORT_RPC);
                        dial_attempts += 1;
                        if dial_attempts <= 3 {
                            send_rpc_resp(
                                reader.get_mut(),
                                req.id,
                                None,
                                Some("vz connect port 1024: The operation couldn't be completed. Connection reset by peer"),
                            )
                            .await;
                        } else {
                            let host_end = spawn_ping_responder();
                            send_rpc_fd(reader.get_ref(), req.id, host_end.as_fd()).await;
                        }
                    }
                    "stop" => {
                        send_rpc_resp(
                            reader.get_mut(),
                            req.id,
                            Some(serde_json::Value::Null),
                            None,
                        )
                        .await;
                        break;
                    }
                    other => panic!("unexpected rpc method: {other}"),
                }
            }
            dial_attempts
        });

        let drv = VzDriver::new(&sock_path);
        let vm = drv
            .start(test_vm_config(Duration::from_secs(2)))
            .await
            .unwrap();

        // Immediately after start() returns, the first guest RPC must succeed.
        let pong = vm
            .client()
            .ping()
            .await
            .expect("first RPC after start() should succeed once guest is ready");
        assert_eq!(pong.version, "test");

        vm.stop().await.unwrap();
        // 3 failed ready pings + 1 successful ready ping + 1 post-start ping.
        assert_eq!(server_task.await.unwrap(), 5);
    }

    #[tokio::test]
    async fn vz_client_start_times_out_stops_vm_and_includes_console() {
        let tmp = tempfile::tempdir().unwrap();
        let sock_path = tmp.path().join("vesper-vz-boot-timeout.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();

        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            let mut stopped = false;

            loop {
                line.clear();
                if reader.read_line(&mut line).await.unwrap() == 0 {
                    break;
                }
                let req: RpcRequest = serde_json::from_str(&line).unwrap();
                match req.method.as_str() {
                    "start" => {
                        send_rpc_resp(
                            reader.get_mut(),
                            req.id,
                            Some(serde_json::json!({ "vm_id": "vm-dead-boot" })),
                            None,
                        )
                        .await;
                    }
                    "dial_vsock" => {
                        send_rpc_resp(
                            reader.get_mut(),
                            req.id,
                            None,
                            Some("vz connect port 1024: The operation couldn't be completed. Connection reset by peer"),
                        )
                        .await;
                    }
                    "console_output" => {
                        send_rpc_resp(
                            reader.get_mut(),
                            req.id,
                            Some(serde_json::json!({ "output": "kernel panic: test\n" })),
                            None,
                        )
                        .await;
                    }
                    "stop" => {
                        stopped = true;
                        send_rpc_resp(
                            reader.get_mut(),
                            req.id,
                            Some(serde_json::Value::Null),
                            None,
                        )
                        .await;
                        break;
                    }
                    other => panic!("unexpected rpc method: {other}"),
                }
            }
            stopped
        });

        let drv = VzDriver::new(&sock_path);
        let err = match drv.start(test_vm_config(Duration::from_millis(120))).await {
            Ok(_) => panic!("expected boot_timeout error"),
            Err(err) => err,
        };

        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        let msg = err.to_string();
        assert!(msg.contains("microvm boot ready"), "msg={msg}");
        assert!(msg.contains("Connection reset by peer"), "msg={msg}");
        assert!(msg.contains("kernel panic: test"), "msg={msg}");
        assert!(
            server_task.await.unwrap(),
            "timed-out VM must be stopped before returning"
        );
    }

    #[tokio::test]
    async fn vz_client_start_fails_fast_when_control_socket_closes() {
        let tmp = tempfile::tempdir().unwrap();
        let sock_path = tmp.path().join("vesper-vz-ctrl-eof.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();

        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();

            reader.read_line(&mut line).await.unwrap();
            let req: RpcRequest = serde_json::from_str(&line).unwrap();
            assert_eq!(req.method, "start");
            send_rpc_resp(
                reader.get_mut(),
                req.id,
                Some(serde_json::json!({ "vm_id": "vm-eof" })),
                None,
            )
            .await;

            // Drop the control socket on the first dial_vsock to simulate vesper-vz crashing.
            line.clear();
            let _ = reader.read_line(&mut line).await;
        });

        let start_at = std::time::Instant::now();
        let drv = VzDriver::new(&sock_path);
        let err = match drv.start(test_vm_config(Duration::from_secs(5))).await {
            Ok(_) => panic!("expected control socket EOF error"),
            Err(err) => err,
        };

        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
        assert!(
            start_at.elapsed() < Duration::from_secs(1),
            "expected fast failure on control socket EOF, took {:?}",
            start_at.elapsed()
        );
        server_task.await.unwrap();
    }

    #[tokio::test]
    async fn vz_client_start_retries_after_hung_ping_attempt() {
        let tmp = tempfile::tempdir().unwrap();
        let sock_path = tmp.path().join("vesper-vz-hung-ping.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();

        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            let mut dial_attempts = 0usize;
            let mut _held_hung_peer: Option<UnixStream> = None;

            loop {
                line.clear();
                if reader.read_line(&mut line).await.unwrap() == 0 {
                    break;
                }
                let req: RpcRequest = serde_json::from_str(&line).unwrap();
                match req.method.as_str() {
                    "start" => {
                        send_rpc_resp(
                            reader.get_mut(),
                            req.id,
                            Some(serde_json::json!({ "vm_id": "vm-hung-ping" })),
                            None,
                        )
                        .await;
                    }
                    "dial_vsock" => {
                        dial_attempts += 1;
                        let host_end = if dial_attempts == 1 {
                            // Keep guest peer open without answering OP_PING so
                            // the first attempt hits PING_ATTEMPT_TIMEOUT.
                            let (host_end, guest_end) = UnixStream::pair().unwrap();
                            _held_hung_peer = Some(guest_end);
                            host_end
                        } else {
                            spawn_ping_responder()
                        };
                        send_rpc_fd(reader.get_ref(), req.id, host_end.as_fd()).await;
                    }
                    "stop" => {
                        send_rpc_resp(
                            reader.get_mut(),
                            req.id,
                            Some(serde_json::Value::Null),
                            None,
                        )
                        .await;
                        break;
                    }
                    other => panic!("unexpected rpc method: {other}"),
                }
            }
            dial_attempts
        });

        let drv = VzDriver::new(&sock_path);
        let vm = drv
            .start(test_vm_config(Duration::from_secs(3)))
            .await
            .unwrap();

        vm.stop().await.unwrap();
        assert_eq!(server_task.await.unwrap(), 2);
    }
}
