//! The RPC server: one request per host connection on
//! `PORT_RPC`, answered with one response frame and, for `read_file` and
//! `exec_start`, the op's stream on the same connection.
//!
//! Response and error text stay stable because the host matches on them.

mod exec;
#[cfg(target_os = "linux")]
mod seccomp;

use std::collections::BTreeMap;
use std::future::Future;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::value::RawValue;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWrite};
use tokio_util::sync::CancellationToken;
use vesper_guest_proto::{
    CheckTcpPortReq, CheckTcpPortResp, DirEntry, DockerGuardReq, EnsureBridgeAliasesReq, ExecReq,
    FRAME_FILE_CHUNK, FRAME_FILE_EOF, FRAME_FILE_ERROR, FRAME_REQ, Frame, OpenDockerGuardResp,
    PingResp, ReadFileReq, Request, StartDesktopReq, StartDockerdReq, StatReq, UnlinkPathsReq,
    WalkDirReq, WriteFilesReq, read_frame, write_error_response, write_frame, write_response,
};

use crate::AGENT_VERSION;
use crate::display::DesktopManager;
use crate::exec_tracker::ExecTracker;
use crate::fileops::goerr::{OsError, quote};
use crate::fileops::{self, GUEST_WRITABLE_ROOTS, gopath, sys};
use crate::net::DnsStubConfig;
use crate::{docker, init, net, nix};

/// Spacing between retries when accept keeps failing, so a broken listener
/// doesn't spin a CPU.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

/// A listener the server accepts host connections from.
pub trait Accept: Send {
    type Conn: AsyncRead + AsyncWrite + Unpin + Send + 'static;
    fn accept(&mut self) -> impl Future<Output = io::Result<Self::Conn>> + Send;
}

impl Accept for tokio::net::UnixListener {
    type Conn = tokio::net::UnixStream;
    async fn accept(&mut self) -> io::Result<Self::Conn> {
        tokio::net::UnixListener::accept(self).await.map(|(c, _)| c)
    }
}

#[cfg(target_os = "linux")]
impl Accept for crate::vsock::VsockListener {
    type Conn = crate::vsock::VsockStream;
    async fn accept(&mut self) -> io::Result<Self::Conn> {
        crate::vsock::VsockListener::accept(self).await
    }
}

/// `agentServer`.
pub struct AgentServer {
    boot_ns: i64,
    execs: Arc<ExecTracker>,
    dns_stub: Arc<DnsStubConfig>,
    desktop: Arc<DesktopManager>,
    req_seq: AtomicU64,
    shutdown: AtomicBool,
    /// Server context: cancelled on SIGTERM/SIGINT.
    cancel: CancellationToken,
    /// Trees whose file ops are confined (see `fileops`); tests point it at
    /// temp dirs.
    writable_roots: Vec<String>,
    /// When positive, `serve` gives up after that many accept errors in a
    /// row (see `serve`).
    pub max_accept_failures: usize,
    /// Logs every request and each exec's lifecycle when enabled (off by
    /// default in Linux guests, where stderr is the serial console).
    pub trace: bool,
}

impl AgentServer {
    pub fn new(cancel: CancellationToken) -> AgentServer {
        let boot_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_nanos()).unwrap_or(i64::MAX));
        AgentServer {
            boot_ns,
            execs: Arc::new(ExecTracker::new()),
            dns_stub: Arc::new(DnsStubConfig::default()),
            desktop: Arc::new(DesktopManager::new()),
            req_seq: AtomicU64::new(0),
            shutdown: AtomicBool::new(false),
            cancel,
            writable_roots: GUEST_WRITABLE_ROOTS
                .iter()
                .map(|r| (*r).to_owned())
                .collect(),
            max_accept_failures: 0,
            trace: false,
        }
    }

    /// Replaces the guest-writable roots (tests confine to temp dirs).
    pub fn with_writable_roots(mut self, roots: Vec<String>) -> AgentServer {
        self.writable_roots = roots;
        self
    }

    /// Replaces the desktop manager (tests inject an in-memory backend).
    pub fn with_desktop_manager(mut self, desktop: Arc<DesktopManager>) -> AgentServer {
        self.desktop = desktop;
        self
    }

    pub fn desktop(&self) -> &Arc<DesktopManager> {
        &self.desktop
    }

    pub fn execs(&self) -> &Arc<ExecTracker> {
        &self.execs
    }

    pub fn dns_stub(&self) -> &Arc<DnsStubConfig> {
        &self.dns_stub
    }

    pub fn shutdown_requested(&self) -> bool {
        self.shutdown.load(Ordering::SeqCst)
    }

    /// Accepts host connections until the server is cancelled. With
    /// `max_accept_failures` set, that many accept errors in a row return an
    /// error so a supervisor can restart the agent. As PID 1 in a Linux guest
    /// there's no supervisor, so `max_accept_failures` stays 0 and it retries.
    pub async fn serve<L: Accept>(self: &Arc<Self>, ln: &mut L) -> Result<(), String> {
        let mut failures = 0usize;
        loop {
            let accepted = tokio::select! {
                () = self.cancel.cancelled() => return Ok(()),
                r = ln.accept() => r,
            };
            match accepted {
                Ok(conn) => {
                    failures = 0;
                    let srv = Arc::clone(self);
                    tokio::spawn(async move { srv.handle_conn(conn).await });
                }
                Err(e) => {
                    if self.cancel.is_cancelled() {
                        return Ok(());
                    }
                    failures += 1;
                    tracing::warn!(err = %e, in_a_row = failures, "accept failed");
                    if self.max_accept_failures > 0 && failures >= self.max_accept_failures {
                        return Err(format!("accept failed {failures} times in a row: {e}"));
                    }
                    tokio::select! {
                        () = self.cancel.cancelled() => return Ok(()),
                        () = tokio::time::sleep(ACCEPT_BACKOFF) => {}
                    }
                }
            }
        }
    }

    /// Logs at info when tracing is on.
    fn trace_request(&self, op: &str) {
        if self.trace {
            tracing::info!(op = %op, "request");
        }
    }

    /// Serves one host connection: a request frame, its response, and any
    /// stream the op carries.
    pub async fn handle_conn<C>(self: &Arc<Self>, mut conn: C)
    where
        C: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let Ok(f) = read_frame(&mut conn).await else {
            return;
        };
        let id = f.id;
        if f.frame_type != FRAME_REQ {
            let msg = format!("unexpected initial frame type {}", f.frame_type);
            let _ = write_error_response(&mut conn, id, &msg).await;
            return;
        }
        let req: Request = match serde_json::from_slice(&f.data) {
            Ok(r) => r,
            Err(e) => {
                let msg = format!("invalid request: {e}");
                let _ = write_error_response(&mut conn, id, &msg).await;
                return;
            }
        };
        self.trace_request(&req.op);

        use vesper_guest_proto as gp;
        let reply: Reply = match req.op.as_str() {
            gp::OP_PING => Reply::ok(&PingResp {
                version: AGENT_VERSION.to_owned(),
                boot_time_ns: self.boot_ns,
            }),
            gp::OP_WRITE_FILES => match decode::<WriteFilesReq>(&req.v) {
                Err(e) => Reply::Err(e),
                Ok(input) => {
                    let roots = self.writable_roots.clone();
                    match blocking(move || fileops::write_guest_files(&roots, &input.files)).await {
                        Ok(()) => Reply::Empty,
                        Err(e) => Reply::Err(e.to_string()),
                    }
                }
            },
            gp::OP_STAT => match decode::<StatReq>(&req.v) {
                Err(e) => Reply::Err(e),
                Ok(input) => Reply::ok(
                    &tokio::task::spawn_blocking(move || fileops::stat_guest_file(&input.path))
                        .await
                        .unwrap_or_default(),
                ),
            },
            gp::OP_READ_FILE => match decode::<ReadFileReq>(&req.v) {
                Err(e) => Reply::Err(e),
                Ok(input) => {
                    self.handle_read_file(&mut conn, id, input).await;
                    return;
                }
            },
            gp::OP_WALK_DIR => match decode::<WalkDirReq>(&req.v) {
                Err(e) => Reply::Err(e),
                Ok(input) => {
                    match blocking(move || fileops::walk_guest_dir(&input.root, input.max_depth))
                        .await
                    {
                        Ok(entries) => Reply::ok(&WalkDirWire {
                            entries: entries.as_deref(),
                        }),
                        Err(e) => Reply::Err(e.to_string()),
                    }
                }
            },
            gp::OP_UNLINK_PATHS => match decode::<UnlinkPathsReq>(&req.v) {
                Err(e) => Reply::Err(e),
                Ok(input) => {
                    let roots = self.writable_roots.clone();
                    match blocking(move || {
                        fileops::unlink_guest_paths(&roots, &input.paths, input.recursive)
                    })
                    .await
                    {
                        Ok(()) => Reply::Empty,
                        Err(e) => Reply::Err(e.to_string()),
                    }
                }
            },
            gp::OP_SYNC_AND_DROP_CACHES => match blocking(init::sync_and_drop_caches).await {
                Ok(()) => Reply::Empty,
                Err(e) => Reply::Err(e.to_string()),
            },
            gp::OP_TRIM_FILESYSTEMS => match blocking(|| Ok(init::trim_filesystems())).await {
                Ok(trimmed_bytes) => Reply::ok(&gp::TrimFilesystemsResp { trimmed_bytes }),
                Err(e) => Reply::Err(e.to_string()),
            },
            gp::OP_START_DOCKERD => {
                // A malformed payload is ignored here and dockerd starts
                // without a mirror.
                let input = req
                    .v
                    .as_ref()
                    .and_then(|v| serde_json::from_str::<StartDockerdReq>(v.get()).ok())
                    .unwrap_or_default();
                match docker::ensure_dockerd(&self.cancel, &self.execs, &input.registry_mirror)
                    .await
                {
                    Ok(()) => Reply::Empty,
                    Err(e) => Reply::Err(e.to_string()),
                }
            }
            gp::OP_OPEN_DOCKER_GUARD => match decode::<DockerGuardReq>(&req.v) {
                Err(e) => Reply::Err(e),
                Ok(input) => match docker::open_docker_guard(&input.key).await {
                    Ok(socket) => Reply::ok(&OpenDockerGuardResp { socket }),
                    Err(e) => Reply::Err(e.to_string()),
                },
            },
            gp::OP_CLOSE_DOCKER_GUARD => match decode::<DockerGuardReq>(&req.v) {
                Err(e) => Reply::Err(e),
                Ok(input) => match docker::close_docker_guard(&self.cancel, &input.key).await {
                    Ok(()) => Reply::Empty,
                    Err(e) => Reply::Err(e.to_string()),
                },
            },
            gp::OP_START_NIX_DAEMON => {
                match nix::ensure_nix_daemon(&self.cancel, &self.execs).await {
                    Ok(()) => Reply::Empty,
                    Err(e) => Reply::Err(e.to_string()),
                }
            }
            gp::OP_ENSURE_BRIDGE_ALIASES => match decode::<EnsureBridgeAliasesReq>(&req.v) {
                Err(e) => Reply::Err(e),
                Ok(input) => {
                    self.dns_stub.set_aliases(&input.aliases);
                    Reply::Empty
                }
            },
            gp::OP_CHECK_TCP_PORT => match decode::<CheckTcpPortReq>(&req.v) {
                Err(e) => Reply::Err(e),
                Ok(input) => Reply::ok(&CheckTcpPortResp {
                    listening: net::check_local_tcp_port(input.port).await,
                }),
            },
            gp::OP_START_DESKTOP => {
                let input = req
                    .v
                    .as_ref()
                    .and_then(|v| serde_json::from_str::<StartDesktopReq>(v.get()).ok())
                    .unwrap_or_default();
                match self.desktop.start_desktop(input).await {
                    Ok(resp) => Reply::ok(&resp),
                    Err(e) => Reply::Err(e),
                }
            }
            gp::OP_STOP_DESKTOP => match self.desktop.stop_desktop().await {
                Ok(()) => Reply::Empty,
                Err(e) => Reply::Err(e),
            },
            gp::OP_SHUTDOWN => {
                self.shutdown.store(true, Ordering::SeqCst);
                let _ = self.desktop.stop_desktop().await;
                let _ = blocking(init::sync_and_drop_caches).await;
                let ok = BTreeMap::from([("ok", true)]);
                let _ = write_response(&mut conn, id, Some(&ok)).await;
                init::power_off_guest();
                return;
            }
            gp::OP_EXEC_START => match decode::<ExecReq>(&req.v) {
                Err(e) => Reply::Err(e),
                Ok(input) => {
                    self.handle_exec(conn, id, input).await;
                    return;
                }
            },
            other => Reply::Err(format!("unknown op {}", quote(other))),
        };
        let _ = match reply {
            Reply::Empty => write_response::<_, ()>(&mut conn, id, None).await,
            Reply::Json(v) => write_response(&mut conn, id, Some(&v)).await,
            Reply::Err(msg) => write_error_response(&mut conn, id, &msg).await,
        };
    }

    /// `handleReadFile`: an OK response, then the file (from `offset`, at
    /// most `limit` bytes when positive) as chunk frames and an EOF or error
    /// frame.
    async fn handle_read_file<C>(&self, conn: &mut C, id: u32, input: ReadFileReq)
    where
        C: AsyncWrite + Unpin,
    {
        let roots = self.writable_roots.clone();
        let path = input.path.clone();
        let opened = blocking(move || fileops::open_guest_file_for_read(&roots, &path)).await;
        let (file, name) = match opened {
            Ok(pair) => pair,
            Err(e) => {
                let _ = write_error_response(conn, id, &e.to_string()).await;
                return;
            }
        };
        let mut file = tokio::fs::File::from_std(file);
        if input.offset > 0 {
            let offset = u64::try_from(input.offset).unwrap_or(0);
            if let Err(e) = file.seek(io::SeekFrom::Start(offset)).await {
                let msg = OsError::path("seek", name, e.into()).to_string();
                let _ = write_error_response(conn, id, &msg).await;
                return;
            }
        }
        if write_response::<_, ()>(conn, id, None).await.is_err() {
            return;
        }
        let limit = if input.limit > 0 {
            u64::try_from(input.limit).unwrap_or(u64::MAX)
        } else {
            u64::MAX
        };
        let mut rd = file.take(limit);
        let mut buf = vec![0u8; 64 << 10];
        loop {
            match rd.read(&mut buf).await {
                Ok(0) => {
                    let _ = write_frame(conn, &Frame::new(FRAME_FILE_EOF, id, Vec::new())).await;
                    return;
                }
                Ok(n) => {
                    let chunk = Frame::new(FRAME_FILE_CHUNK, id, buf[..n].to_vec());
                    if write_frame(conn, &chunk).await.is_err() {
                        return;
                    }
                }
                Err(e) => {
                    let msg = OsError::path("read", name.clone(), e.into()).to_string();
                    let _ = write_frame(conn, &Frame::new(FRAME_FILE_ERROR, id, msg.into_bytes()))
                        .await;
                    return;
                }
            }
        }
    }

    /// `uniqueCgroupName`: every exec gets its own cgroup even if two
    /// concurrent callers pass the same name (e.g. an older host truncating
    /// UUIDv7 IDs). Sharing one would make the first process to finish
    /// SIGKILL (exit 137) every sibling via cgroup.kill.
    pub fn unique_cgroup_name(&self, requested: &str) -> String {
        let seq = self.req_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let base = gopath::base(requested.trim());
        if base.is_empty() || base == "." || base == "/" {
            format!("turn-{seq}")
        } else {
            format!("{base}-{seq}")
        }
    }
}

/// A unary response.
enum Reply {
    /// OK without `v`.
    Empty,
    /// OK with `v`, already encoded.
    Json(Box<RawValue>),
    Err(String),
}

impl Reply {
    fn ok<T: Serialize>(v: &T) -> Reply {
        match vesper_guest_proto::marshal_json(v)
            .map_err(|e| e.to_string())
            .and_then(|b| String::from_utf8(b).map_err(|e| e.to_string()))
            .and_then(|s| RawValue::from_string(s).map_err(|e| e.to_string()))
        {
            Ok(raw) => Reply::Json(raw),
            Err(e) => Reply::Err(e),
        }
    }
}

/// The `walk_dir` response on the wire: a nil slice (no entries, or no
/// root) is `"entries":null`, not `[]`.
#[derive(Serialize)]
struct WalkDirWire<'a> {
    entries: Option<&'a [DirEntry]>,
}

/// Decodes the request payload: a missing payload is "unexpected end
/// of JSON input".
fn decode<T: DeserializeOwned + Default>(v: &Option<Box<RawValue>>) -> Result<T, String> {
    match v {
        None => Err("unexpected end of JSON input".to_owned()),
        Some(raw) if raw.get().trim() == "null" => Ok(T::default()),
        Some(raw) => serde_json::from_str(raw.get()).map_err(|e| e.to_string()),
    }
}

/// Runs blocking file/syscall work off the async threads.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, OsError> + Send + 'static,
) -> Result<T, OsError> {
    tokio::task::spawn_blocking(f)
        .await
        .unwrap_or_else(|e| Err(OsError::msg(e.to_string())))
}

/// `exec.Error` text, as `os/exec` prints it.
fn exec_error(name: &str, err: &str) -> OsError {
    OsError::msg(format!("exec: {}: {err}", quote(name)))
}

const ERR_NOT_FOUND: &str = "executable file not found in $PATH";
const ERR_DOT: &str = "cannot run executable found relative to current directory";

/// `exec.findExecutable`.
fn find_executable(file: &str) -> Result<(), OsError> {
    let md = fileops::os_stat(file)?;
    if md.is_dir() {
        return Err(OsError::Errno(libc::EISDIR));
    }
    let c = sys::cstr(file).map_err(OsError::Errno)?;
    // SAFETY: c is a live NUL-terminated path.
    let r = unsafe { libc::faccessat(libc::AT_FDCWD, c.as_ptr(), libc::X_OK, libc::AT_EACCESS) };
    if r == 0 {
        return Ok(());
    }
    let err = OsError::last();
    // ENOSYS: no eaccess; EPERM: seccomp in some containers. Fall back to
    // the permission bits.
    if !matches!(err.errno(), Some(libc::ENOSYS) | Some(libc::EPERM)) {
        return Err(err);
    }
    use std::os::unix::fs::PermissionsExt;
    if md.permissions().mode() & 0o111 != 0 {
        Ok(())
    } else {
        Err(OsError::msg("permission denied"))
    }
}

/// `exec.LookPath` against the agent's own PATH.
pub fn look_path(file: &str) -> Result<String, OsError> {
    if matches!(file, "" | "." | "..") {
        return Err(exec_error(file, ERR_NOT_FOUND));
    }
    if file.contains('/') {
        return find_executable(file)
            .map(|()| file.to_owned())
            .map_err(|e| exec_error(file, &e.to_string()));
    }
    let path = std::env::var("PATH").unwrap_or_default();
    for dir in gopath::split_list(&path) {
        // Unix shell semantics: an empty element means ".".
        let dir = if dir.is_empty() { "." } else { dir };
        let p = gopath::join(&[dir, file]);
        if find_executable(&p).is_ok() {
            if !gopath::is_abs(&p) {
                return Err(exec_error(file, ERR_DOT));
            }
            return Ok(p);
        }
    }
    Err(exec_error(file, ERR_NOT_FOUND))
}

/// `lookPathIn`: resolves a bare command name against the child's PATH.
/// `exec.Command` alone searches the agent's own PATH (main sets only the
/// system dirs), so anything the caller put on the requested PATH, such as
/// nix in /nix/var/nix/profiles/default/bin, would not be found. Names with
/// a slash, and names not found, come back unchanged.
pub fn look_path_in(name: &str, path_env: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    if name.is_empty() || name.contains('/') {
        return name.to_owned();
    }
    for dir in gopath::split_list(path_env) {
        if dir.is_empty() || !gopath::is_abs(dir) {
            continue;
        }
        let p = gopath::join(&[dir, name]);
        if let Ok(md) = std::fs::metadata(&p)
            && md.is_file()
            && md.permissions().mode() & 0o111 != 0
        {
            return p;
        }
    }
    name.to_owned()
}

/// What `exec.Command(name)` + `Start` resolve `name` to, or the error
/// `Start` returns before forking.
fn resolve_command(name: &str) -> Result<String, OsError> {
    if gopath::base(name) == name {
        return look_path(name);
    }
    if name.is_empty() {
        return Err(OsError::msg("exec: no command"));
    }
    Ok(name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_cgroup_name_disambiguates_duplicate_requests() {
        let srv = AgentServer::new(CancellationToken::new());
        let mut seen = std::collections::HashSet::new();
        for _ in 0..4 {
            let name = srv.unique_cgroup_name("vesper-subagent-01a22572");
            assert!(seen.insert(name.clone()), "duplicate cgroup name {name}");
            assert!(name.starts_with("vesper-subagent-01a22572-"), "{name}");
        }
        assert!(srv.unique_cgroup_name("").starts_with("turn-"));
        assert!(srv.unique_cgroup_name("  /  ").starts_with("turn-"));
    }

    #[test]
    fn look_path_reports_go_errors() {
        assert_eq!(
            look_path("vesper-no-such-command").unwrap_err().to_string(),
            "exec: \"vesper-no-such-command\": executable file not found in $PATH"
        );
        assert_eq!(
            resolve_command("").unwrap_err().to_string(),
            "exec: no command"
        );
    }
}
