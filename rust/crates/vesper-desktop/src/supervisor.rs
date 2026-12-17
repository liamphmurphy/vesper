//! Stack child-process supervision, stdout protocol parsing, restart policy,
//! and single-instance / deep-link Unix socket IPC.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, watch};
use tracing::{debug, warn};

/// Prefix emitted by `vesper app` on stdout when the HTTP API is ready.
pub const READY_URL_PREFIX: &str = "VESPER_READY_URL=";

/// Prefix emitted by `vesper app` on stdout carrying the one-time sign-in code.
/// Never written to diagnostic log tails.
pub const SIGN_IN_CODE_PREFIX: &str = "VESPER_SIGN_IN_CODE=";

const DEFAULT_TAIL_BYTES: usize = 4096;
const MAX_DEEP_LINK_BYTES: usize = 8192;

#[derive(Debug, thiserror::Error)]
pub enum SupervisorError {
    #[error("invalid deep-link URL (must start with vesper://): {0}")]
    InvalidDeepLink(String),
    #[error("deep-link peer rejected or closed connection")]
    DeepLinkRejected,
    #[error("supervisor shutdown channel closed")]
    ShutdownChannelClosed,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Parsed line from `vesper app` stdout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StackOutputLine {
    ReadyUrl(String),
    SignInCode(String),
    Log(String),
}

/// Parses `vesper app` stdout/stderr lines according to `StackController.swift`'s
/// protocol while keeping `VESPER_SIGN_IN_CODE=` out of diagnostic tails.
#[derive(Debug, Clone)]
pub struct StdoutProtocolParser {
    max_tail_bytes: usize,
    ready_url: Option<String>,
    sign_in_code: Option<String>,
    stdout_tail: String,
    stderr_tail: String,
}

impl Default for StdoutProtocolParser {
    fn default() -> Self {
        Self::new(DEFAULT_TAIL_BYTES)
    }
}

impl StdoutProtocolParser {
    pub fn new(max_tail_bytes: usize) -> Self {
        Self {
            max_tail_bytes: max_tail_bytes.max(64),
            ready_url: None,
            sign_in_code: None,
            stdout_tail: String::new(),
            stderr_tail: String::new(),
        }
    }

    /// Parses one stdout line from `vesper app`.
    pub fn parse_stdout_line(&mut self, raw_line: &str) -> StackOutputLine {
        let line = raw_line.trim_end_matches(['\r', '\n']);

        if let Some(rest) = line.strip_prefix(SIGN_IN_CODE_PREFIX) {
            let code = rest.trim().to_string();
            if !code.is_empty() {
                self.sign_in_code = Some(code.clone());
                return StackOutputLine::SignInCode(code);
            }
            return StackOutputLine::Log(Self::redact_line(line));
        }

        append_bounded_tail(&mut self.stdout_tail, line, self.max_tail_bytes);

        if let Some(rest) = line.strip_prefix(READY_URL_PREFIX) {
            let url = rest.trim();
            if url.starts_with("http://") || url.starts_with("https://") {
                let url = url.to_string();
                self.ready_url = Some(url.clone());
                return StackOutputLine::ReadyUrl(url);
            }
        }

        StackOutputLine::Log(line.to_string())
    }

    /// Records one stderr line into the bounded diagnostic tail, redacting any
    /// accidental `VESPER_SIGN_IN_CODE=` tokens.
    pub fn parse_stderr_line(&mut self, raw_line: &str) -> String {
        let line = raw_line.trim_end_matches(['\r', '\n']);
        let safe = Self::redact_line(line);
        append_bounded_tail(&mut self.stderr_tail, &safe, self.max_tail_bytes);
        safe
    }

    /// Redacts any `VESPER_SIGN_IN_CODE=...` secret from a diagnostic line.
    pub fn redact_line(line: &str) -> String {
        if let Some(idx) = line.find(SIGN_IN_CODE_PREFIX) {
            format!("{}{}[REDACTED]", &line[..idx], SIGN_IN_CODE_PREFIX)
        } else {
            line.to_string()
        }
    }

    pub fn ready_url(&self) -> Option<&str> {
        self.ready_url.as_deref()
    }

    pub fn take_sign_in_code(&mut self) -> Option<String> {
        self.sign_in_code.take()
    }

    pub fn stdout_tail(&self) -> &str {
        &self.stdout_tail
    }

    pub fn stderr_tail(&self) -> &str {
        &self.stderr_tail
    }

    pub fn reset_for_restart(&mut self) {
        self.ready_url = None;
        self.sign_in_code = None;
        self.stdout_tail.clear();
        self.stderr_tail.clear();
    }
}

fn append_bounded_tail(tail: &mut String, line: &str, max_bytes: usize) {
    tail.push_str(line);
    tail.push('\n');
    if tail.len() > max_bytes {
        let mut cut = tail.len() - max_bytes;
        while cut < tail.len() && !tail.is_char_boundary(cut) {
            cut += 1;
        }
        tail.drain(..cut);
    }
}

/// Sliding-window crash restart policy with exponential backoff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartPolicy {
    pub max_restarts: usize,
    pub window: Duration,
    pub base_backoff: Duration,
    pub max_backoff: Duration,
}

impl Default for RestartPolicy {
    fn default() -> Self {
        Self {
            max_restarts: 3,
            window: Duration::from_secs(600),
            base_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(30),
        }
    }
}

/// Stateful tracker for [`RestartPolicy`] using caller-supplied monotonic timestamps.
#[derive(Debug, Clone)]
pub struct RestartTracker {
    policy: RestartPolicy,
    timestamps: Vec<Duration>,
}

impl RestartTracker {
    pub fn new(policy: RestartPolicy) -> Self {
        Self {
            policy,
            timestamps: Vec::new(),
        }
    }

    /// Records a crash at monotonic timestamp `now` and returns the backoff
    /// delay if another restart is permitted, or `None` if the budget is exhausted.
    pub fn record_crash(&mut self, now: Duration) -> Option<Duration> {
        let cutoff = now.saturating_sub(self.policy.window);
        self.timestamps.retain(|&ts| ts > cutoff);
        if self.timestamps.len() >= self.policy.max_restarts {
            return None;
        }
        let attempt = self.timestamps.len() as u32;
        let multiplier = 1u32.checked_shl(attempt).unwrap_or(u32::MAX);
        let backoff = self
            .policy
            .base_backoff
            .saturating_mul(multiplier)
            .min(self.policy.max_backoff);
        self.timestamps.push(now);
        Some(backoff)
    }

    pub fn recent_count(&self, now: Duration) -> usize {
        let cutoff = now.saturating_sub(self.policy.window);
        self.timestamps.iter().filter(|&&ts| ts > cutoff).count()
    }

    pub fn reset(&mut self) {
        self.timestamps.clear();
    }
}

/// Advisory file lock ensuring only one desktop instance owns a data/runtime dir.
#[derive(Debug)]
pub struct SingleInstanceGuard {
    file: File,
    path: PathBuf,
}

impl SingleInstanceGuard {
    /// Attempts to acquire an exclusive non-blocking advisory lock at `lock_path`.
    /// Returns `Ok(None)` if another running instance already holds the lock.
    pub fn try_acquire(lock_path: &Path) -> Result<Option<Self>, SupervisorError> {
        if let Some(parent) = lock_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(lock_path)?;

        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            // SAFETY: `file.as_raw_fd()` is a valid open file descriptor for the duration of this call.
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc != 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.raw_os_error() == Some(libc::EWOULDBLOCK)
                    || err.raw_os_error() == Some(libc::EAGAIN)
                {
                    return Ok(None);
                }
                return Err(SupervisorError::Io(err));
            }
        }

        Ok(Some(Self {
            file,
            path: lock_path.to_path_buf(),
        }))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            // SAFETY: `self.file` is still open while `Drop` runs.
            unsafe {
                libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
            }
        }
    }
}

/// Unix domain socket IPC for forwarding `vesper://...` deep links from a
/// secondary launch to the already-running desktop instance.
pub struct DeepLinkIpc {
    socket_path: PathBuf,
    task: tokio::task::JoinHandle<()>,
}

impl DeepLinkIpc {
    /// Binds a Unix socket listener at `socket_path` and forwards validated
    /// `vesper://` URLs into the returned receiver.
    pub fn bind(
        socket_path: &Path,
    ) -> Result<(Self, mpsc::UnboundedReceiver<String>), SupervisorError> {
        if let Some(parent) = socket_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if socket_path.exists() {
            let _ = std::fs::remove_file(socket_path);
        }
        let listener = UnixListener::bind(socket_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o600))?;
        }

        let (tx, rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let tx = tx.clone();
                tokio::spawn(async move {
                    handle_deep_link_conn(stream, tx).await;
                });
            }
        });

        Ok((
            Self {
                socket_path: socket_path.to_path_buf(),
                task,
            },
            rx,
        ))
    }

    /// Sends a `vesper://...` deep-link URL to an existing instance's socket.
    pub async fn send_deep_link(socket_path: &Path, url: &str) -> Result<(), SupervisorError> {
        let trimmed = url.trim();
        if !is_valid_deep_link(trimmed) {
            return Err(SupervisorError::InvalidDeepLink(trimmed.to_string()));
        }

        let mut stream = UnixStream::connect(socket_path).await?;
        stream.write_all(trimmed.as_bytes()).await?;
        stream.write_all(b"\n").await?;
        stream.flush().await?;

        let mut reader = BufReader::new(stream);
        let mut ack = String::new();
        let n = reader.read_line(&mut ack).await?;
        if n == 0 || ack.trim() != "OK" {
            return Err(SupervisorError::DeepLinkRejected);
        }
        Ok(())
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }
}

impl Drop for DeepLinkIpc {
    fn drop(&mut self) {
        self.task.abort();
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

fn is_valid_deep_link(url: &str) -> bool {
    url.starts_with("vesper://")
        && url.len() <= MAX_DEEP_LINK_BYTES
        && !url.contains('\n')
        && !url.contains('\r')
}

async fn handle_deep_link_conn(stream: UnixStream, tx: mpsc::UnboundedSender<String>) {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line = String::new();
    match reader.read_line(&mut line).await {
        Ok(n) if n > 0 => {
            let trimmed = line.trim();
            if is_valid_deep_link(trimmed) && tx.send(trimmed.to_string()).is_ok() {
                let _ = write_half.write_all(b"OK\n").await;
            } else {
                let _ = write_half.write_all(b"ERR\n").await;
            }
        }
        _ => {}
    }
}

/// Configuration for [`StackSupervisor`].
#[derive(Debug, Clone)]
pub struct StackConfig {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub current_dir: Option<PathBuf>,
    pub shutdown_grace: Duration,
    pub restart_policy: RestartPolicy,
    pub auto_restart: bool,
}

impl StackConfig {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: vec!["app".to_string()],
            env: Vec::new(),
            current_dir: None,
            shutdown_grace: Duration::from_secs(5),
            restart_policy: RestartPolicy::default(),
            auto_restart: true,
        }
    }
}

/// Lifecycle phase of the supervised `vesper app` process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupervisorPhase {
    Stopped,
    Starting,
    Ready,
    Restarting,
    Failed,
}

/// Snapshot published over [`StackSupervisor::subscribe`].
#[derive(Clone, PartialEq, Eq)]
pub struct StackState {
    pub phase: SupervisorPhase,
    pub pid: Option<u32>,
    pub ready_url: Option<String>,
    pub sign_in_code: Option<String>,
    pub last_exit_code: Option<i32>,
    pub stderr_tail: String,
    pub restarts: usize,
}

impl std::fmt::Debug for StackState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StackState")
            .field("phase", &self.phase)
            .field("pid", &self.pid)
            .field("ready_url", &self.ready_url)
            .field(
                "sign_in_code",
                &self.sign_in_code.as_ref().map(|_| "[REDACTED]"),
            )
            .field("last_exit_code", &self.last_exit_code)
            .field("stderr_tail", &self.stderr_tail)
            .field("restarts", &self.restarts)
            .finish()
    }
}

impl Default for StackState {
    fn default() -> Self {
        Self {
            phase: SupervisorPhase::Stopped,
            pid: None,
            ready_url: None,
            sign_in_code: None,
            last_exit_code: None,
            stderr_tail: String::new(),
            restarts: 0,
        }
    }
}

/// Supervises a `vesper app` child process, streaming stdout protocol events
/// into a `watch` channel and enforcing [`RestartPolicy`] and clean shutdown.
pub struct StackSupervisor {
    state_rx: watch::Receiver<StackState>,
    shutdown_tx: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl StackSupervisor {
    pub fn spawn(config: StackConfig) -> Self {
        let initial = StackState {
            phase: SupervisorPhase::Starting,
            ..StackState::default()
        };
        let (state_tx, state_rx) = watch::channel(initial);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let task = tokio::spawn(supervise_loop(config, state_tx, shutdown_rx));
        Self {
            state_rx,
            shutdown_tx,
            task,
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<StackState> {
        self.state_rx.clone()
    }

    pub fn state(&self) -> StackState {
        self.state_rx.borrow().clone()
    }

    /// Requests a graceful shutdown (SIGTERM -> grace timeout -> SIGKILL) and
    /// awaits supervisor loop completion.
    pub async fn shutdown(self) -> Result<(), SupervisorError> {
        let _ = self.shutdown_tx.send(true);
        let _ = self.task.await;
        Ok(())
    }
}

async fn supervise_loop(
    config: StackConfig,
    state_tx: watch::Sender<StackState>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let start_epoch = Instant::now();
    let mut tracker = RestartTracker::new(config.restart_policy.clone());
    let mut restarts = 0usize;

    loop {
        if *shutdown_rx.borrow() {
            state_tx.send_modify(|s| {
                s.phase = SupervisorPhase::Stopped;
                s.pid = None;
            });
            return;
        }

        state_tx.send_modify(|s| {
            s.phase = SupervisorPhase::Starting;
            s.ready_url = None;
            s.sign_in_code = None;
            s.pid = None;
        });

        let mut cmd = Command::new(&config.program);
        cmd.args(&config.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // kill_on_drop cannot run if the desktop crashes. Let the Linux
        // kernel ask the server to stop its database even after SIGKILL.
        #[cfg(target_os = "linux")]
        {
            let parent = std::process::id();
            // SAFETY: only direct system calls in the post-fork child. Check
            // PPID after arming the signal to cover death between fork and prctl.
            unsafe {
                cmd.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM, 0, 0, 0) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::getppid() as u32 != parent {
                        return Err(std::io::Error::from_raw_os_error(libc::ECHILD));
                    }
                    Ok(())
                });
            }
        }
        for (k, v) in &config.env {
            cmd.env(k, v);
        }
        if let Some(dir) = &config.current_dir {
            cmd.current_dir(dir);
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(err) => {
                warn!(error = %err, "failed to spawn vesper stack");
                state_tx.send_modify(|s| {
                    s.phase = SupervisorPhase::Failed;
                    s.pid = None;
                    s.stderr_tail = format!("spawn failed: {err}");
                });
                return;
            }
        };

        let pid = child.id();
        state_tx.send_modify(|s| s.pid = pid);

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (line_tx, mut line_rx) = mpsc::unbounded_channel::<(bool, String)>();

        if let Some(out) = stdout {
            let tx = line_tx.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(out).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if tx.send((false, line)).is_err() {
                        break;
                    }
                }
            });
        }
        if let Some(err_pipe) = stderr {
            let tx = line_tx.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(err_pipe).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if tx.send((true, line)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(line_tx);

        let mut parser = StdoutProtocolParser::default();
        let mut lines_open = true;
        let exit_status = loop {
            tokio::select! {
                biased;
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        terminate_child(&mut child, config.shutdown_grace).await;
                        state_tx.send_modify(|s| {
                            s.phase = SupervisorPhase::Stopped;
                            s.pid = None;
                        });
                        return;
                    }
                }
                maybe_line = line_rx.recv(), if lines_open => {
                    match maybe_line {
                        Some((is_stderr, line)) => {
                            handle_child_line(is_stderr, &line, &mut parser, &state_tx);
                        }
                        None => {
                            lines_open = false;
                        }
                    }
                }
                status = child.wait() => {
                    break status;
                }
            }
        };

        // Drain any remaining buffered lines quickly.
        while let Ok((is_stderr, line)) = line_rx.try_recv() {
            handle_child_line(is_stderr, &line, &mut parser, &state_tx);
        }

        let exit_code = exit_status.ok().and_then(|s| s.code());
        let stderr_tail = parser.stderr_tail().to_string();

        if *shutdown_rx.borrow() {
            state_tx.send_modify(|s| {
                s.phase = SupervisorPhase::Stopped;
                s.pid = None;
                s.last_exit_code = exit_code;
                s.stderr_tail = stderr_tail;
            });
            return;
        }

        if !config.auto_restart {
            state_tx.send_modify(|s| {
                s.phase = SupervisorPhase::Failed;
                s.pid = None;
                s.last_exit_code = exit_code;
                s.stderr_tail = stderr_tail;
            });
            return;
        }

        match tracker.record_crash(start_epoch.elapsed()) {
            Some(backoff) => {
                restarts += 1;
                debug!(restarts, ?backoff, "restarting vesper stack after exit");
                state_tx.send_modify(|s| {
                    s.phase = SupervisorPhase::Restarting;
                    s.pid = None;
                    s.last_exit_code = exit_code;
                    s.stderr_tail = stderr_tail;
                    s.restarts = restarts;
                });

                tokio::select! {
                    _ = tokio::time::sleep(backoff) => {}
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            state_tx.send_modify(|s| s.phase = SupervisorPhase::Stopped);
                            return;
                        }
                    }
                }
            }
            None => {
                warn!("vesper stack restart budget exhausted");
                state_tx.send_modify(|s| {
                    s.phase = SupervisorPhase::Failed;
                    s.pid = None;
                    s.last_exit_code = exit_code;
                    s.stderr_tail = stderr_tail;
                });
                return;
            }
        }
    }
}

fn handle_child_line(
    is_stderr: bool,
    line: &str,
    parser: &mut StdoutProtocolParser,
    state_tx: &watch::Sender<StackState>,
) {
    if is_stderr {
        parser.parse_stderr_line(line);
        let tail = parser.stderr_tail().to_string();
        state_tx.send_modify(|s| s.stderr_tail = tail);
        return;
    }

    match parser.parse_stdout_line(line) {
        StackOutputLine::ReadyUrl(url) => {
            state_tx.send_modify(|s| {
                s.ready_url = Some(url);
                s.phase = SupervisorPhase::Ready;
            });
        }
        StackOutputLine::SignInCode(code) => {
            state_tx.send_modify(|s| {
                s.sign_in_code = Some(code);
            });
        }
        StackOutputLine::Log(_) => {}
    }
}

async fn terminate_child(child: &mut Child, grace: Duration) {
    #[cfg(unix)]
    if let Some(pid) = child.id()
        && let Ok(raw_pid) = i32::try_from(pid)
    {
        // SAFETY: sending SIGTERM to our own child PID before reaping it.
        unsafe {
            libc::kill(raw_pid, libc::SIGTERM);
        }
    }

    if tokio::time::timeout(grace, child.wait()).await.is_err() {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stdout_protocol_parser_captures_url_and_redacts_sign_in_code() {
        let mut parser = StdoutProtocolParser::default();
        assert_eq!(
            parser.parse_stdout_line("booting server..."),
            StackOutputLine::Log("booting server...".into())
        );
        assert_eq!(
            parser.parse_stdout_line("VESPER_SIGN_IN_CODE=top-secret-123\r"),
            StackOutputLine::SignInCode("top-secret-123".into())
        );
        assert_eq!(
            parser.parse_stdout_line("VESPER_READY_URL=http://127.0.0.1:8080"),
            StackOutputLine::ReadyUrl("http://127.0.0.1:8080".into())
        );

        assert_eq!(parser.ready_url(), Some("http://127.0.0.1:8080"));
        assert!(!parser.stdout_tail().contains("top-secret-123"));
        assert!(!parser.stdout_tail().contains(SIGN_IN_CODE_PREFIX));
        assert!(
            parser
                .stdout_tail()
                .contains("VESPER_READY_URL=http://127.0.0.1:8080")
        );

        assert_eq!(
            parser.take_sign_in_code().as_deref(),
            Some("top-secret-123")
        );
        assert_eq!(parser.take_sign_in_code(), None);

        // Even if accidentally emitted on stderr, sign-in code is redacted.
        let safe = parser.parse_stderr_line("oops VESPER_SIGN_IN_CODE=leak-me");
        assert!(!safe.contains("leak-me"));
        assert!(!parser.stderr_tail().contains("leak-me"));
    }

    #[test]
    fn restart_policy_enforces_window_and_exponential_backoff() {
        let mut tracker = RestartTracker::new(RestartPolicy {
            max_restarts: 3,
            window: Duration::from_secs(600),
            base_backoff: Duration::from_secs(2),
            max_backoff: Duration::from_secs(10),
        });

        assert_eq!(
            tracker.record_crash(Duration::from_secs(10)),
            Some(Duration::from_secs(2))
        );
        assert_eq!(
            tracker.record_crash(Duration::from_secs(20)),
            Some(Duration::from_secs(4))
        );
        assert_eq!(
            tracker.record_crash(Duration::from_secs(30)),
            Some(Duration::from_secs(8))
        );
        // Budget exhausted within 600s window.
        assert_eq!(tracker.record_crash(Duration::from_secs(40)), None);

        // Once the first crash ages out (> 600s later), restarting is allowed again.
        assert_eq!(
            tracker.record_crash(Duration::from_secs(615)),
            Some(Duration::from_secs(8))
        );
    }

    #[tokio::test]
    async fn single_instance_guard_and_deep_link_ipc_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let lock_path = tmp.path().join("instance.lock");
        let sock_path = tmp.path().join("deep-link.sock");

        let guard1 = SingleInstanceGuard::try_acquire(&lock_path).unwrap();
        assert!(guard1.is_some());

        // Second acquisition while first guard is held returns None.
        let guard2 = SingleInstanceGuard::try_acquire(&lock_path).unwrap();
        assert!(guard2.is_none());

        // Deep-link server receives URLs forwarded by a secondary invocation.
        let (_ipc, mut rx) = DeepLinkIpc::bind(&sock_path).unwrap();
        DeepLinkIpc::send_deep_link(&sock_path, "vesper://chat/abc-123")
            .await
            .unwrap();
        let received = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(received, "vesper://chat/abc-123");

        // Rejects non-vesper URLs.
        let bad = DeepLinkIpc::send_deep_link(&sock_path, "https://example.com").await;
        assert!(matches!(bad, Err(SupervisorError::InvalidDeepLink(_))));

        // After dropping first guard, lock can be acquired again.
        drop(guard1);
        let guard3 = SingleInstanceGuard::try_acquire(&lock_path).unwrap();
        assert!(guard3.is_some());
    }

    #[tokio::test]
    async fn stack_supervisor_parses_mock_child_and_shuts_down_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let script_path = tmp.path().join("mock-vesper.sh");
        std::fs::write(
            &script_path,
            "#!/usr/bin/env bash\n\
             trap 'exit 0' TERM\n\
             echo 'VESPER_SIGN_IN_CODE=mock-code-999'\n\
             echo 'VESPER_READY_URL=http://127.0.0.1:18080'\n\
             while true; do sleep 0.1; done\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let mut cfg = StackConfig::new(&script_path);
        cfg.args.clear();
        cfg.shutdown_grace = Duration::from_secs(2);

        let supervisor = StackSupervisor::spawn(cfg);
        let mut rx = supervisor.subscribe();

        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                {
                    let st = rx.borrow();
                    if st.phase == SupervisorPhase::Ready
                        && st.ready_url.as_deref() == Some("http://127.0.0.1:18080")
                        && st.sign_in_code.as_deref() == Some("mock-code-999")
                    {
                        break;
                    }
                }
                rx.changed().await.unwrap();
            }
        })
        .await
        .unwrap();

        let debug_str = format!("{:?}", supervisor.state());
        assert!(!debug_str.contains("mock-code-999"));

        supervisor.shutdown().await.unwrap();
    }
}
