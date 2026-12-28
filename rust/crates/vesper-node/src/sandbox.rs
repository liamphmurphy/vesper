//! Process-level containment for everything the executor spawns on behalf of
//! an untrusted agent (harness CLIs, subagents, PR-gate checks):
//!
//! - [`sandbox_child_env`]: the child's environment is cleared and rebuilt
//!   from a small allowlist of the node's own variables plus the turn's
//!   explicit launch env, so node secrets (`RUNNER_NODE_TOKEN`,
//!   `SECRETS_KEY`, `DATABASE_URL`, ...) never reach the agent;
//! - [`configure_agent_command`]: own process group, so
//!   [`terminate_process_group`] reaches grandchildren too;
//! - [`BoundedLineReader`] / [`HeadTailCapture`]: memory caps on what is read
//!   back from the agent.

use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::io::{AsyncBufRead, AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _};
use tokio::process::{Child, Command};

/// Turn (and gate check) run-time cap used when the control plane sent none.
pub(crate) const DEFAULT_MAX_RUNTIME: Duration = Duration::from_secs(6 * 60 * 60);

/// Time a process group gets between `SIGTERM` and `SIGKILL`.
pub(crate) const KILL_GRACE: Duration = Duration::from_secs(3);

/// Longest wait for output pipes (or a reaped leader) after the agent was
/// killed or exited: an orphan holding a pipe open must not hang the turn.
pub(crate) const PIPE_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

/// Node variables passed through to agent processes by exact name.
const PASSTHROUGH_EXACT: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "LANG",
    "LANGUAGE",
    "TERM",
    "COLORTERM",
    "TZ",
    "TMPDIR",
    "SHELL",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "all_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NIX_SSL_CERT_FILE",
    "CURL_CA_BUNDLE",
    "REQUESTS_CA_BUNDLE",
    "NODE_EXTRA_CA_CERTS",
    "GIT_SSL_CAINFO",
    "NIX_PATH",
    "NIX_PROFILES",
    "NIX_USER_PROFILE_DIR",
    "NIX_REMOTE",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "GOPATH",
    "GOROOT",
    "JAVA_HOME",
    "VESPER_MACOS",
    // Harness credentials a node operator configures in the node's own
    // environment (API keys, Bedrock / Vertex settings): the harness needs
    // them, and the harness is the agent process.
    "GOOGLE_API_KEY",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GOOGLE_CLOUD_PROJECT",
    "GOOGLE_CLOUD_LOCATION",
    "CLOUD_ML_REGION",
];

/// Node variable prefixes passed through to agent processes.
/// `FAKE_HARNESS_` scripts the repository's test harness binary.
const PASSTHROUGH_PREFIXES: &[&str] = &[
    "LC_",
    "XDG_",
    "FAKE_HARNESS_",
    "ANTHROPIC_",
    "CLAUDE_CODE_",
    "OPENAI_",
    "CODEX_",
    "GEMINI_",
    "AWS_",
    "VERTEX",
];

/// Node variables never inherited, whatever the allowlist says. A turn's own
/// launch env may still set them (test DB URLs come from `node_turn_env`).
/// `DOCKER_HOST` and the user runtime dir (D-Bus session bus, rootless
/// container and agent sockets) would hand the agent a way out of the
/// sandbox, so they never come from the node either.
fn parent_var_denied(name: &str) -> bool {
    name.starts_with("RUNNER_")
        || name.starts_with("VESPER_NODE")
        || matches!(
            name,
            "SECRETS_KEY"
                | "DATABASE_URL"
                | "TEST_DATABASE_URL"
                | "DOCKER_HOST"
                | "XDG_RUNTIME_DIR"
                | "DBUS_SESSION_BUS_ADDRESS"
                | "SSH_AUTH_SOCK"
        )
}

/// Host paths hidden from a bwrap sandbox on top of the node data dir:
/// sockets that run code outside it (Docker / Podman / containerd, the
/// D-Bus system and session buses, per-user runtime dirs holding rootless
/// container, `systemd --user` and agent sockets) and the operator's own
/// credentials in `$HOME`. A read-only bind does not stop `connect(2)` on a
/// Unix socket, so these are masked rather than left read-only. Only paths
/// that exist are returned (bwrap can't create mount points on the
/// read-only root).
pub(crate) fn host_sandbox_masks() -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = [
        "/run/docker.sock",
        "/var/run/docker.sock",
        "/run/docker",
        "/run/podman",
        "/run/containerd",
        "/run/crio",
        "/run/dbus",
        "/var/run/dbus",
        "/run/user",
        "/var/run/user",
        "/run/libvirt",
        "/var/lib/docker",
    ]
    .iter()
    .map(PathBuf::from)
    .collect();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from)
        && home.is_absolute()
        && home != Path::new("/")
    {
        for rel in [
            ".ssh",
            ".aws",
            ".azure",
            ".gnupg",
            ".kube",
            ".docker",
            ".netrc",
            ".git-credentials",
            ".pgpass",
            ".config/gh",
            ".config/gcloud",
            ".config/vesper",
            ".local/share/vesper",
            ".vesper",
        ] {
            candidates.push(home.join(rel));
        }
    }
    let mut out: Vec<PathBuf> = Vec::new();
    for c in candidates {
        if std::fs::symlink_metadata(&c).is_err() {
            continue;
        }
        let resolved = host_path(&c);
        if !out.contains(&resolved) {
            out.push(resolved);
        }
    }
    out
}

/// Makes this node process non-dumpable, so a same-user agent process (the
/// `Process` sandbox mode, or anything that slips out of bwrap) can't read
/// `/proc/<node>/environ` or `/proc/<node>/mem` for the node token and, on
/// the in-process loopback runner, `SECRETS_KEY` / `DATABASE_URL`. Children
/// get the normal setting back at `execve`.
pub(crate) fn make_process_undumpable() {
    #[cfg(target_os = "linux")]
    // SAFETY: prctl(PR_SET_DUMPABLE, 0) takes plain integers and only
    // changes this process's dumpable flag.
    unsafe {
        libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
    }
}

fn parent_var_allowed(name: &str) -> bool {
    !parent_var_denied(name)
        && (PASSTHROUGH_EXACT.contains(&name)
            || PASSTHROUGH_PREFIXES.iter().any(|p| name.starts_with(p)))
}

/// The environment of an agent process: allowlisted variables from `parent`
/// overlaid with `launch_env` (which always wins and is never filtered).
pub(crate) fn sandbox_child_env_from<I>(
    parent: I,
    launch_env: &BTreeMap<String, String>,
) -> BTreeMap<String, String>
where
    I: IntoIterator<Item = (String, String)>,
{
    let mut env: BTreeMap<String, String> = parent
        .into_iter()
        .filter(|(k, _)| parent_var_allowed(k))
        .collect();
    for (k, v) in launch_env {
        env.insert(k.clone(), v.clone());
    }
    env
}

/// [`sandbox_child_env_from`] over this process's environment (variables
/// that aren't valid UTF-8 are dropped).
pub(crate) fn sandbox_child_env(launch_env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let parent = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)));
    sandbox_child_env_from(parent, launch_env)
}

/// Applies the scrubbed environment and a fresh process group to `cmd`. Every
/// executor spawn site that runs agent-controlled code goes through here.
pub(crate) fn configure_agent_command(cmd: &mut Command, launch_env: &BTreeMap<String, String>) {
    cmd.env_clear().envs(sandbox_child_env(launch_env));
    #[cfg(unix)]
    cmd.process_group(0);
    cmd.kill_on_drop(true);
}

#[cfg(unix)]
fn signal_group(pgid: u32, sig: libc::c_int) {
    let Ok(pgid) = libc::pid_t::try_from(pgid) else {
        return;
    };
    if pgid <= 1 {
        return;
    }
    // SAFETY: killpg(2) takes plain integers; `pgid` is the group this module
    // created for the child (`process_group(0)` makes it the child's pid).
    unsafe {
        libc::killpg(pgid, sig);
    }
}

/// Terminates the child's whole process group `pgid` (captured at spawn:
/// `Child::id` is `None` once the leader was reaped, while its orphans may
/// live on): `SIGTERM`, then `SIGKILL` after [`KILL_GRACE`] (always sent, to
/// reach stragglers), and reaps the leader within a bounded time.
pub(crate) async fn terminate_process_group(child: &mut Child, pgid: Option<u32>) {
    #[cfg(unix)]
    if let Some(pgid) = pgid {
        signal_group(pgid, libc::SIGTERM);
        let _ = tokio::time::timeout(KILL_GRACE, child.wait()).await;
        signal_group(pgid, libc::SIGKILL);
    }
    #[cfg(not(unix))]
    let _ = pgid;
    let _ = child.start_kill();
    let _ = tokio::time::timeout(PIPE_DRAIN_TIMEOUT, child.wait()).await;
}

/// `SIGKILL`s whatever is left of a group whose leader already exited (the
/// leader's pid stays reserved while the group has members).
pub(crate) fn kill_group_remnants(pgid: Option<u32>) {
    #[cfg(unix)]
    if let Some(pgid) = pgid {
        signal_group(pgid, libc::SIGKILL);
    }
    #[cfg(not(unix))]
    let _ = pgid;
}

/// One line read by [`BoundedLineReader`].
pub(crate) enum BoundedLine {
    /// A complete line (without the newline), lossily decoded as UTF-8.
    Line(String),
    /// A line longer than the cap; its bytes were discarded.
    Overlong(usize),
}

/// Reads newline-delimited lines without ever buffering more than `max_line`
/// bytes of one line.
pub(crate) struct BoundedLineReader<R> {
    inner: R,
    max_line: usize,
    buf: Vec<u8>,
    overflow: usize,
}

impl<R: AsyncBufRead + Unpin> BoundedLineReader<R> {
    pub(crate) fn new(inner: R, max_line: usize) -> Self {
        Self {
            inner,
            max_line,
            buf: Vec::new(),
            overflow: 0,
        }
    }

    /// The next line, or `None` at end of stream. Cancel-safe: a partial
    /// line stays buffered across calls.
    pub(crate) async fn next_line(&mut self) -> std::io::Result<Option<BoundedLine>> {
        loop {
            let available = self.inner.fill_buf().await?;
            if available.is_empty() {
                if self.buf.is_empty() && self.overflow == 0 {
                    return Ok(None);
                }
                return Ok(Some(self.take_line()));
            }
            let (chunk, found_newline) = match available.iter().position(|&b| b == b'\n') {
                Some(i) => (&available[..i], Some(i + 1)),
                None => (available, None),
            };
            let room = self.max_line.saturating_sub(self.buf.len());
            if self.overflow == 0 && chunk.len() <= room {
                self.buf.extend_from_slice(chunk);
            } else {
                self.overflow = self
                    .overflow
                    .saturating_add(self.buf.len())
                    .saturating_add(chunk.len());
                self.buf.clear();
            }
            let consumed = found_newline.unwrap_or(chunk.len());
            self.inner.consume(consumed);
            if found_newline.is_some() {
                return Ok(Some(self.take_line()));
            }
        }
    }

    fn take_line(&mut self) -> BoundedLine {
        if self.overflow > 0 {
            let n = std::mem::take(&mut self.overflow);
            self.buf.clear();
            return BoundedLine::Overlong(n);
        }
        let bytes = std::mem::take(&mut self.buf);
        let line = match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
        };
        BoundedLine::Line(line)
    }
}

/// Keeps the first and last `half` bytes of a stream, counting what was cut.
#[derive(Debug, Default)]
pub(crate) struct HeadTailCapture {
    half: usize,
    head: Vec<u8>,
    tail: VecDeque<u8>,
    dropped: u64,
}

impl HeadTailCapture {
    /// A capture retaining at most `max_bytes` (half head, half tail).
    pub(crate) fn new(max_bytes: usize) -> Self {
        Self {
            half: max_bytes / 2,
            ..Self::default()
        }
    }

    pub(crate) fn push(&mut self, mut data: &[u8]) {
        if self.head.len() < self.half {
            let take = (self.half - self.head.len()).min(data.len());
            self.head.extend_from_slice(&data[..take]);
            data = &data[take..];
        }
        if data.is_empty() || self.half == 0 {
            self.dropped = self.dropped.saturating_add(data.len() as u64);
            return;
        }
        if data.len() >= self.half {
            self.dropped = self
                .dropped
                .saturating_add(self.tail.len() as u64)
                .saturating_add((data.len() - self.half) as u64);
            self.tail.clear();
            self.tail.extend(&data[data.len() - self.half..]);
            return;
        }
        let overflow = (self.tail.len() + data.len()).saturating_sub(self.half);
        self.tail.drain(..overflow);
        self.dropped = self.dropped.saturating_add(overflow as u64);
        self.tail.extend(data);
    }

    /// Head, a truncation marker when bytes were cut, and tail.
    pub(crate) fn render(&self) -> String {
        let mut out = String::from_utf8_lossy(&self.head).into_owned();
        if self.dropped > 0 {
            out.push_str(&format!("\n[... {} bytes truncated ...]\n", self.dropped));
        }
        let tail: Vec<u8> = self.tail.iter().copied().collect();
        out.push_str(&String::from_utf8_lossy(&tail));
        out
    }
}

/// Reads `reader` to its end into a [`HeadTailCapture`] of `max_bytes`.
pub(crate) async fn capture_head_tail<R: AsyncRead + Unpin>(
    mut reader: R,
    max_bytes: usize,
) -> HeadTailCapture {
    let mut cap = HeadTailCapture::new(max_bytes);
    let mut buf = vec![0u8; 8192];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => cap.push(&buf[..n]),
        }
    }
    cap
}

/// Awaits a reader task for at most [`PIPE_DRAIN_TIMEOUT`], aborting it
/// (an orphan may still hold the pipe) and returning `T::default()` then.
pub(crate) async fn join_bounded<T: Default>(mut task: tokio::task::JoinHandle<T>) -> T {
    match tokio::time::timeout(PIPE_DRAIN_TIMEOUT, &mut task).await {
        Ok(res) => res.unwrap_or_default(),
        Err(_) => {
            task.abort();
            T::default()
        }
    }
}

/// Lines the harness stderr reader keeps for an error summary.
const STDERR_SUMMARY_LINES: usize = 32;

/// Longest stderr line kept for an error summary.
const STDERR_LINE_MAX: usize = 4096;

/// Reads stderr to its end keeping at most [`STDERR_SUMMARY_LINES`] lines of
/// at most [`STDERR_LINE_MAX`] bytes each.
pub(crate) async fn collect_stderr_summary<R: AsyncRead + Unpin>(stderr: R) -> String {
    let mut reader = BoundedLineReader::new(tokio::io::BufReader::new(stderr), STDERR_LINE_MAX);
    let mut collected = Vec::new();
    while let Ok(Some(line)) = reader.next_line().await {
        if collected.len() < STDERR_SUMMARY_LINES {
            collected.push(match line {
                BoundedLine::Line(l) => l,
                BoundedLine::Overlong(n) => format!("[{n}-byte line omitted]"),
            });
        }
    }
    collected.join("\n")
}

/// What one sandboxed process may see of the node data dir.
#[derive(Debug, Clone, Default)]
pub(crate) struct SandboxBinds {
    /// Working directory inside the sandbox.
    pub(crate) chdir: PathBuf,
    /// Mounted back read-write (this run's workspace and cache).
    pub(crate) rw: Vec<PathBuf>,
    /// Mounted back read-only (this turn's credential scratch dir; an
    /// aside's parent checkout).
    pub(crate) ro: Vec<PathBuf>,
    /// Directories inside an `ro` bind replaced by an empty tmpfs (bwrap
    /// only): the parent run's `.vesper-run`, which holds its MCP token.
    pub(crate) hidden: Vec<PathBuf>,
    /// A Plan mode turn's writes are held to `rw` even without a sandbox:
    /// process mode wraps it in [`crate::plan_guard`] (the sandboxes grant
    /// only `rw` already).
    pub(crate) hold_writes: bool,
}

/// `path` made absolute and, when it exists, with links resolved: bwrap
/// needs absolute paths, and masking a link would leave its target visible.
pub(crate) fn host_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf())
}

fn push_mount(out: &mut Vec<String>, flag: &str, src: &Path, dest: &Path) {
    out.push(flag.to_string());
    out.push(src.to_string_lossy().into_owned());
    out.push(dest.to_string_lossy().into_owned());
}

/// The bwrap argv for `argv`. bwrap applies mounts in order and a later
/// mount shadows an earlier one, so: read-only host root, fresh `/dev`,
/// `/proc` (of the private PID namespace) and `/tmp`, then a tmpfs over the
/// whole `data_dir` (all workspaces, scratch and credential dirs, caches,
/// the node's enrollment files), `/dev/null` over `masked_files`, and only
/// then the per-turn `binds`.
pub(crate) fn build_bwrap_argv(
    bwrap_bin: String,
    data_dir: &Path,
    masked_files: &[PathBuf],
    binds: &SandboxBinds,
    argv: Vec<String>,
) -> Vec<String> {
    let mut out = vec![
        bwrap_bin,
        "--unshare-pid".to_string(),
        "--unshare-ipc".to_string(),
        "--new-session".to_string(),
        "--die-with-parent".to_string(),
        "--ro-bind".to_string(),
        "/".to_string(),
        "/".to_string(),
        "--dev".to_string(),
        "/dev".to_string(),
        "--proc".to_string(),
        "/proc".to_string(),
        "--tmpfs".to_string(),
        "/tmp".to_string(),
        "--tmpfs".to_string(),
        data_dir.to_string_lossy().into_owned(),
    ];
    for f in masked_files {
        let f = host_path(f);
        // Already hidden by the `data_dir` / `/tmp` tmpfs mounts.
        if f.starts_with(data_dir) || f.starts_with("/tmp") {
            continue;
        }
        // An ancestor of `data_dir` (a data dir under `~/.local/share/vesper`)
        // would hide the turn's own binds' parents and sibling installs such
        // as harness binaries; `data_dir` itself is already masked above.
        if data_dir.starts_with(&f) {
            continue;
        }
        if f.is_dir() {
            out.push("--tmpfs".to_string());
            out.push(f.to_string_lossy().into_owned());
        } else {
            push_mount(&mut out, "--ro-bind", Path::new("/dev/null"), &f);
        }
    }
    // A mount nested in another (an aside's writable scratch inside its
    // parent's read-only checkout) goes after it, so it lands on top rather
    // than being shadowed. The sort is stable and counts only nesting:
    // unrelated binds keep their order.
    let mut mounts: Vec<(&str, PathBuf)> = binds
        .rw
        .iter()
        .map(|p| ("--bind", host_path(p)))
        .chain(binds.ro.iter().map(|p| ("--ro-bind", host_path(p))))
        .chain(binds.hidden.iter().map(|p| ("--tmpfs", host_path(p))))
        .collect();
    let paths: Vec<PathBuf> = mounts.iter().map(|(_, p)| p.clone()).collect();
    mounts.sort_by_key(|(_, p)| {
        paths
            .iter()
            .filter(|other| *other != p && p.starts_with(other))
            .count()
    });
    for (flag, p) in &mounts {
        if *flag == "--tmpfs" {
            out.push((*flag).to_string());
            out.push(p.to_string_lossy().into_owned());
        } else {
            push_mount(&mut out, flag, p, p);
        }
    }
    out.push("--chdir".to_string());
    out.push(host_path(&binds.chdir).to_string_lossy().into_owned());
    out.push("--".to_string());
    out.extend(argv);
    out
}

/// A turn transcript capped at a byte budget, ending with a marker line
/// once lines had to be dropped.
#[derive(Debug)]
pub(crate) struct TranscriptBuffer {
    max: usize,
    bytes: Vec<u8>,
    dropped_lines: u64,
}

impl TranscriptBuffer {
    pub(crate) fn new(max: usize) -> Self {
        Self {
            max,
            bytes: Vec::new(),
            dropped_lines: 0,
        }
    }

    pub(crate) fn push_line(&mut self, line: &str) {
        if self.dropped_lines > 0 || self.bytes.len() + line.len() + 1 > self.max {
            self.dropped_lines += 1;
            return;
        }
        self.bytes.extend_from_slice(line.as_bytes());
        self.bytes.push(b'\n');
    }

    pub(crate) fn into_bytes(mut self) -> Vec<u8> {
        if self.dropped_lines > 0 {
            let marker = format!(
                "{{\"vesper_node\":\"transcript truncated at {} bytes; {} later lines dropped\"}}\n",
                self.max, self.dropped_lines
            );
            self.bytes.extend_from_slice(marker.as_bytes());
        }
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> String {
        v.to_string()
    }

    #[test]
    fn child_env_keeps_allowlist_and_drops_node_secrets() {
        let parent = vec![
            (s("PATH"), s("/usr/bin")),
            (s("HOME"), s("/home/node")),
            (s("LC_ALL"), s("C.UTF-8")),
            (s("HTTPS_PROXY"), s("http://proxy:3128")),
            (s("RUNNER_NODE_TOKEN"), s("node-secret")),
            (s("RUNNER_DATA_DIR"), s("/var/lib/runner")),
            (s("VESPER_NODE_KEY"), s("k")),
            (s("SECRETS_KEY"), s("master")),
            (s("DATABASE_URL"), s("postgres://prod")),
            (s("TEST_DATABASE_URL"), s("postgres://host-test")),
            (s("AWS_SECRET_ACCESS_KEY"), s("aws")),
            (s("ANTHROPIC_API_KEY"), s("sk")),
            (s("DOCKER_HOST"), s("unix:///var/run/docker.sock")),
            (s("XDG_RUNTIME_DIR"), s("/run/user/1000")),
            (s("XDG_DATA_HOME"), s("/home/node/.local/share")),
        ];
        let mut launch = BTreeMap::new();
        launch.insert(s("TEST_DATABASE_URL"), s("postgres://turn-test"));
        launch.insert(s("VESPER_TOKEN"), s("mcp"));
        let env = sandbox_child_env_from(parent, &launch);
        assert_eq!(env.get("PATH").map(String::as_str), Some("/usr/bin"));
        assert_eq!(env.get("HOME").map(String::as_str), Some("/home/node"));
        assert_eq!(env.get("LC_ALL").map(String::as_str), Some("C.UTF-8"));
        assert!(env.contains_key("HTTPS_PROXY"));
        for k in [
            "RUNNER_NODE_TOKEN",
            "RUNNER_DATA_DIR",
            "VESPER_NODE_KEY",
            "SECRETS_KEY",
            "DATABASE_URL",
            "DOCKER_HOST",
            "XDG_RUNTIME_DIR",
        ] {
            assert!(!env.contains_key(k), "{k} must not be inherited");
        }
        // Harness credentials the operator set for the harness pass through.
        assert!(env.contains_key("ANTHROPIC_API_KEY"));
        assert!(env.contains_key("AWS_SECRET_ACCESS_KEY"));
        assert!(env.contains_key("XDG_DATA_HOME"));
        // The turn's own launch env always wins.
        assert_eq!(
            env.get("TEST_DATABASE_URL").map(String::as_str),
            Some("postgres://turn-test")
        );
        assert_eq!(env.get("VESPER_TOKEN").map(String::as_str), Some("mcp"));
    }

    #[test]
    fn bwrap_argv_masks_data_dir_before_rebinding_turn_paths() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let data = host_path(tmp.path());
        let ws = data.join("workspaces/run-1");
        let creds = data.join("scratch/turn-creds-x");
        std::fs::create_dir_all(&ws).expect("mkdir");
        std::fs::create_dir_all(&creds).expect("mkdir");
        let binds = SandboxBinds {
            chdir: ws.clone(),
            rw: vec![ws.clone()],
            ro: vec![creds.clone()],
            hidden: Vec::new(),
            hold_writes: false,
        };
        let argv = build_bwrap_argv(
            s("bwrap"),
            &data,
            &[
                PathBuf::from("/etc/vesper/enroll-token"),
                data.join("node.key"),
            ],
            &binds,
            vec![s("true")],
        );
        let pos = |flag: &str, arg: &Path| {
            let arg = arg.to_string_lossy();
            argv.windows(2)
                .position(|w| w[0] == flag && w[1] == arg)
                .unwrap_or(usize::MAX)
        };
        for f in [
            "--unshare-pid",
            "--unshare-ipc",
            "--new-session",
            "--die-with-parent",
        ] {
            assert!(argv.iter().any(|a| a == f), "missing {f}");
        }
        assert!(!argv.iter().any(|a| a == "--unshare-net"));
        let mask = pos("--tmpfs", &data);
        assert!(
            mask < pos("--bind", &ws),
            "workspace bind must follow the mask"
        );
        assert!(
            mask < pos("--ro-bind", &creds),
            "creds bind must follow the mask"
        );
        // Files outside the masked data dir are covered with /dev/null.
        assert_ne!(pos("--ro-bind", Path::new("/dev/null")), usize::MAX);
        assert_eq!(
            argv.iter().filter(|a| *a == "/dev/null").count(),
            1,
            "node.key is already under the data dir tmpfs"
        );
        assert_eq!(argv.last().map(String::as_str), Some("true"));
    }

    /// An aside's scratch is writable inside its parent's read-only
    /// checkout: the parent is mounted first so the scratch bind lands on top.
    #[test]
    fn bwrap_argv_mounts_a_nested_writable_scratch_over_its_read_only_parent() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let data = host_path(tmp.path());
        let parent = data.join("workspaces/run-parent");
        let scratch = parent.join(".vesper-run/asides/run-aside");
        let cache = data.join("cache/runs/run-aside");
        let creds = data.join("scratch/turn-creds-x");
        for d in [&scratch, &cache, &creds] {
            std::fs::create_dir_all(d).expect("mkdir");
        }
        let binds = SandboxBinds {
            chdir: scratch.clone(),
            rw: vec![scratch.clone(), cache.clone()],
            ro: vec![creds.clone(), parent.clone()],
            hidden: vec![parent.join(".vesper-run")],
            hold_writes: false,
        };
        let argv = build_bwrap_argv(s("bwrap"), &data, &[], &binds, vec![s("true")]);
        let pos = |flag: &str, arg: &Path| {
            let arg = arg.to_string_lossy();
            argv.windows(2)
                .position(|w| w[0] == flag && w[1] == arg)
                .unwrap_or(usize::MAX)
        };
        let ro_parent = pos("--ro-bind", &parent);
        let rw_scratch = pos("--bind", &scratch);
        assert_ne!(ro_parent, usize::MAX, "{argv:?}");
        assert_ne!(rw_scratch, usize::MAX, "{argv:?}");
        assert!(
            ro_parent < rw_scratch,
            "the read-only parent must not shadow the writable scratch: {argv:?}"
        );
        // The parent's own `.vesper-run` (its MCP token) is hidden between.
        let hidden = pos("--tmpfs", &parent.join(".vesper-run"));
        assert!(ro_parent < hidden && hidden < rw_scratch, "{argv:?}");
        assert!(pos("--tmpfs", &data) < ro_parent);
        assert_ne!(pos("--bind", &cache), usize::MAX);
        assert_ne!(pos("--ro-bind", &creds), usize::MAX);
        let chdir = argv.iter().position(|a| a == "--chdir").expect("chdir");
        assert_eq!(argv[chdir + 1], scratch.to_string_lossy());
    }

    #[test]
    fn head_tail_capture_keeps_both_ends_within_budget() {
        let mut cap = HeadTailCapture::new(8);
        cap.push(b"0123");
        cap.push(b"456789abcdef");
        cap.push(b"XY");
        let out = cap.render();
        assert!(out.starts_with("0123"), "{out}");
        assert!(out.ends_with("efXY"), "{out}");
        assert!(out.contains("10 bytes truncated"), "{out}");
    }

    #[test]
    fn transcript_buffer_caps_and_marks() {
        let mut t = TranscriptBuffer::new(10);
        t.push_line("12345");
        t.push_line("67890");
        t.push_line("x");
        let out = String::from_utf8(t.into_bytes()).expect("utf8");
        assert!(out.starts_with("12345\n"));
        assert!(out.contains("2 later lines dropped"), "{out}");
    }

    #[tokio::test]
    async fn bounded_line_reader_drops_overlong_lines() {
        let data: &[u8] = b"short\nthis-line-is-way-too-long\nok\npartial";
        let mut r = BoundedLineReader::new(data, 8);
        let mut got = Vec::new();
        while let Some(line) = r.next_line().await.expect("read") {
            got.push(match line {
                BoundedLine::Line(l) => l,
                BoundedLine::Overlong(n) => format!("<{n}>"),
            });
        }
        assert_eq!(got, vec!["short", "<25>", "ok", "partial"]);
    }
}
