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
//! - For `dial_vsock`, `vesper-vz` attaches the connected socket FD to the
//!   response line via `SCM_RIGHTS`.

#[cfg(unix)]
use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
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
use tokio::io::{AsyncWriteExt, Interest};
#[cfg(unix)]
use tokio::net::UnixStream;
#[cfg(unix)]
use tokio::sync::Mutex;
#[cfg(unix)]
use vesper_guest_proto::{Client, PORT_RPC};

use super::driver::{BoxFuture, Driver, Vm, VmConfig};
#[cfg(unix)]
use super::driver::{ByteStream, GuestClient, VmDialer};

/// Default boot timeout when [`VmConfig::boot_timeout`] is zero.
pub const DEFAULT_BOOT_TIMEOUT: Duration = Duration::from_secs(15);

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

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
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
    buf: [u8; 64],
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
    let mut cmsg_storage = CmsgBuf { buf: [0u8; 64] };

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

/// Receives up to `buf.len()` bytes and an optional `SCM_RIGHTS` file
/// descriptor from Unix domain socket `sock`.
#[cfg(unix)]
pub fn recv_fd(sock: BorrowedFd<'_>, buf: &mut [u8]) -> io::Result<(usize, Option<OwnedFd>)> {
    if buf.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "recv_fd requires a non-empty buffer",
        ));
    }

    let fd_size = std::mem::size_of::<RawFd>() as libc::c_uint;
    let cmsg_len = unsafe { libc::CMSG_LEN(fd_size) } as usize;

    let mut iov = libc::iovec {
        iov_base: buf.as_mut_ptr().cast(),
        iov_len: buf.len(),
    };
    let mut cmsg_storage = CmsgBuf { buf: [0u8; 64] };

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

    let mut received_fd: Option<OwnedFd> = None;
    let mut cmsg = unsafe { libc::CMSG_FIRSTHDR(&msg) };
    while !cmsg.is_null() {
        let (level, ty, len) = unsafe { ((*cmsg).cmsg_level, (*cmsg).cmsg_type, (*cmsg).cmsg_len) };
        #[allow(clippy::unnecessary_cast)]
        let cmsg_len_usize = len as usize;
        if level == libc::SOL_SOCKET && ty == libc::SCM_RIGHTS && cmsg_len_usize >= cmsg_len {
            let mut raw_fd: RawFd = -1;
            unsafe {
                std::ptr::copy_nonoverlapping(
                    libc::CMSG_DATA(cmsg),
                    (&mut raw_fd as *mut RawFd).cast::<u8>(),
                    std::mem::size_of::<RawFd>(),
                );
            }
            if raw_fd >= 0 {
                #[cfg(not(target_os = "linux"))]
                unsafe {
                    let _ = libc::fcntl(raw_fd, libc::F_SETFD, libc::FD_CLOEXEC);
                }
                if received_fd.is_none() {
                    // SAFETY: The kernel just transferred ownership of `raw_fd`
                    // to this process via `SCM_RIGHTS`.
                    received_fd = Some(unsafe { OwnedFd::from_raw_fd(raw_fd) });
                } else {
                    // Close any unexpected extra FDs so they never leak.
                    unsafe {
                        let _ = libc::close(raw_fd);
                    }
                }
            }
        }
        cmsg = unsafe { libc::CMSG_NXTHDR(&msg, cmsg) };
    }

    Ok((n, received_fd))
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
struct ControlConn {
    stream: UnixStream,
    read_buf: Vec<u8>,
    pending_fds: VecDeque<OwnedFd>,
}

#[cfg(unix)]
impl ControlConn {
    fn new(stream: UnixStream) -> Self {
        Self {
            stream,
            read_buf: Vec::new(),
            pending_fds: VecDeque::new(),
        }
    }

    async fn send_request(&mut self, req: &RpcRequest) -> io::Result<()> {
        let mut line =
            serde_json::to_vec(req).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        line.push(b'\n');
        self.stream.write_all(&line).await
    }

    async fn read_response(&mut self) -> io::Result<(RpcResponse, Option<OwnedFd>)> {
        let mut tmp = [0u8; 4096];
        loop {
            if let Some(pos) = self.read_buf.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = self.read_buf.drain(..=pos).collect();
                let resp: RpcResponse = serde_json::from_slice(&line)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                let fd = self.pending_fds.pop_front();
                return Ok((resp, fd));
            }
            let (n, fd) = recv_fd_async(&self.stream, &mut tmp).await?;
            if let Some(fd) = fd {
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

            let timeout = if cfg.boot_timeout.is_zero() {
                self.boot_timeout
            } else {
                cfg.boot_timeout
            };
            let mut listen_ports: Vec<u32> = cfg.listeners.keys().copied().collect();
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

            let stream = UnixStream::connect(&self.socket_path).await?;
            let mut conn = ControlConn::new(stream);
            let req = RpcRequest {
                id: 1,
                method: "start".to_owned(),
                params: serde_json::to_value(&params)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?,
            };
            conn.send_request(&req).await?;
            let (resp, _fd) = conn.read_response().await?;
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

            let vm = Arc::new(VzVm {
                inner: Arc::new(VzVmInner {
                    vm_id: start_res.vm_id,
                    conn: Mutex::new(conn),
                    next_id: AtomicU64::new(2),
                }),
            });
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
    conn: Mutex<ControlConn>,
    next_id: AtomicU64,
}

#[cfg(unix)]
impl VzVmInner {
    async fn call_with_fd(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> io::Result<(serde_json::Value, Option<OwnedFd>)> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let req = RpcRequest {
            id,
            method: method.to_owned(),
            params,
        };
        let mut conn = self.conn.lock().await;
        conn.send_request(&req).await?;
        let (resp, fd) = conn.read_response().await?;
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

    async fn dial_vsock_inner(&self, port: u32) -> io::Result<Box<dyn ByteStream>> {
        let params = serde_json::to_value(DialVsockParams {
            vm_id: self.vm_id.clone(),
            port,
        })
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let (_val, fd) = self.call_with_fd("dial_vsock", params).await?;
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
            self.inner.call_with_fd("set_memory_target", params).await?;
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
            match self.inner.call_with_fd("console_output", params).await {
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
            self.inner.call_with_fd("stop", params).await?;
            Ok(())
        })
    }

    fn pause(&self) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async move {
            let params = serde_json::to_value(VmIdParams {
                vm_id: self.inner.vm_id.clone(),
            })
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
            self.inner.call_with_fd("pause", params).await?;
            Ok(())
        })
    }

    fn resume(&self) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async move {
            let params = serde_json::to_value(VmIdParams {
                vm_id: self.inner.vm_id.clone(),
            })
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
            self.inner.call_with_fd("resume", params).await?;
            Ok(())
        })
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::driver::DriveSpec;
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
    use tokio::net::UnixListener;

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
                        };
                        let mut out = serde_json::to_vec(&resp).unwrap();
                        out.push(b'\n');
                        reader.get_mut().write_all(&out).await.unwrap();
                    }
                    "dial_vsock" => {
                        let p: DialVsockParams = serde_json::from_value(req.params).unwrap();
                        assert_eq!(p.vm_id, "vm-test-1");
                        assert_eq!(p.port, 5050);
                        let (host_end, mut guest_end) = UnixStream::pair().unwrap();
                        // Spawn echo server on the guest end of the passed socket.
                        tokio::spawn(async move {
                            let mut buf = [0u8; 64];
                            let n = guest_end.read(&mut buf).await.unwrap();
                            guest_end.write_all(&buf[..n]).await.unwrap();
                        });
                        let resp = RpcResponse {
                            id: req.id,
                            result: Some(serde_json::Value::Null),
                            error: None,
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

        // Exercise dial_vsock with real SCM_RIGHTS FD passing and echo bytes.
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
}
