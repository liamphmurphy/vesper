//! Paths and contracts shared by the sandbox backends.
//!
//! Ported from `server/internal/runner/sandbox_shared.go`. The playground
//! types are stand-ins for the unported `playground` package: [`PlaygroundSpec`]
//! carries every field of `playground.Spec`, but nothing here validates one
//! (that is `playground.Spec.Validate`), and [`PlaygroundLogLine`] is
//! `playground.LogLine`.

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_harness::agentdef::Service;

use super::backend::shell_quote;
use crate::microvm::driver::BoxFuture;

/// The checkout inside a run's sandbox.
pub const WORKSPACE_PATH: &str = "/workspace";
/// The harness user's home inside a run's sandbox.
pub const HOME_PATH: &str = "/home/node";
/// The Claude login file, relative to the home.
pub const CLAUDE_AUTH_PATH: &str = ".claude/.credentials.json";
/// The Codex login file, relative to the home.
pub const CODEX_AUTH_PATH: &str = ".codex/auth.json";

/// What a script run in a sandbox produced: its output and exit code are
/// meaningful even when `error` is set (Go returns all three).
#[derive(Debug)]
pub struct ScriptOutcome {
    pub output: String,
    /// The exit code; -1 when the script couldn't run.
    pub code: i32,
    pub error: Option<io::Error>,
}

/// An interactive terminal session inside a dev workspace.
pub trait DevPty: AsyncRead + AsyncWrite + Unpin + Send {
    /// Resizes the terminal; a non-positive size is ignored.
    fn resize<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        cols: i32,
        rows: i32,
    ) -> BoxFuture<'a, io::Result<()>>;
    /// Hangs up the session; safe to call more than once.
    fn close(&self) -> BoxFuture<'_, io::Result<()>>;
}

/// Manages the persistent standalone dev-workspace container and interactive
/// PTY sessions.
pub trait DevWorkspaceBackend: Send + Sync {
    fn ensure_dev_workspace_container<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        workspace_id: Uuid,
    ) -> BoxFuture<'a, io::Result<String>>;
    /// Runs `script` in the container, returning its output and exit code.
    fn exec_dev_workspace_script<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        container_id: &'a str,
        script: &'a str,
        env: &'a [String],
    ) -> BoxFuture<'a, ScriptOutcome>;
    fn stop_dev_workspace_container<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        workspace_id: Uuid,
    ) -> BoxFuture<'a, io::Result<()>>;
    fn open_dev_workspace_pty<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        workspace_id: Uuid,
        cols: i32,
        rows: i32,
    ) -> BoxFuture<'a, io::Result<Box<dyn DevPty>>>;
}

/// Attaches an interactive Nix/LazyVim/tmux PTY and runs quick checkpoint git
/// commands directly inside an existing chat run's microVM.
pub trait RunPtyBackend: Send + Sync {
    fn open_run_pty<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        work_dir: &'a str,
        cols: i32,
        rows: i32,
    ) -> BoxFuture<'a, io::Result<Box<dyn DevPty>>>;
    fn exec_run_git<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        work_dir: &'a str,
        script: &'a str,
    ) -> BoxFuture<'a, ScriptOutcome>;
    /// Lazily attaches a live `PORT_DISPLAY` byte stream to an already-running
    /// chat run microVM without ever spinning up a separate VM.
    fn open_run_display_stream<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _run_id: &'a str,
        _width: u32,
        _height: u32,
        _scale_x100: u16,
    ) -> BoxFuture<'a, io::Result<Box<dyn crate::microvm::driver::ByteStream>>> {
        Box::pin(async {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "live GUI display stream is not available on this run backend",
            ))
        })
    }

    /// Walks the chat run's microVM worktree directory and returns file/dir
    /// metadata entries for live worktree sync.
    fn walk_run_worktree<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _run_id: &'a str,
        _work_dir: &'a str,
    ) -> BoxFuture<'a, io::Result<Vec<vesper_guest_proto::DirEntry>>> {
        Box::pin(async {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "live worktree sync is not available on this run backend",
            ))
        })
    }

    /// Reads a single relative file from the chat run's microVM worktree
    /// (capped at `max_bytes`).
    fn read_run_file<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _run_id: &'a str,
        _work_dir: &'a str,
        _rel_path: &'a str,
        _max_bytes: i64,
    ) -> BoxFuture<'a, io::Result<Vec<u8>>> {
        Box::pin(async {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "live worktree sync is not available on this run backend",
            ))
        })
    }

    /// Writes a batch of relative files into the chat run's microVM worktree.
    fn write_run_files<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _run_id: &'a str,
        _work_dir: &'a str,
        _files: Vec<vesper_guest_proto::FileWrite>,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "live worktree sync is not available on this run backend",
            ))
        })
    }

    /// Unlinks a batch of relative file paths inside the chat run's microVM
    /// worktree.
    fn unlink_run_paths<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _run_id: &'a str,
        _work_dir: &'a str,
        _rel_paths: Vec<String>,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "live worktree sync is not available on this run backend",
            ))
        })
    }
}

/// Ends a turn's Docker API or services; safe to call more than once.
pub type StopFn = Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>;

/// A turn's Docker API.
pub struct TurnDocker {
    /// The network the turn joins.
    pub network: String,
    pub env: HashMap<String, String>,
    /// Removes everything the turn created.
    pub stop: StopFn,
}

/// Gives a turn its own sandboxed Docker API.
pub trait ProxyBackend: Send + Sync {
    /// Serves a Docker API for one turn. The turn joins `network` and gets
    /// `env`. `workspace_id` names the run's checkout, which containers may
    /// bind from.
    fn start_docker_proxy<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        workspace_id: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, io::Result<TurnDocker>>;
}

/// This runner has no sockets directory shared with turns (`errProxyOff`).
pub const ERR_PROXY_OFF: &str = "this runner has no per-turn Docker API";

pub fn proxy_network_name(key: &str) -> String {
    format!("vesper-dkr-{key}")
}

/// A duration tests may change (Go's package-level `var`s).
pub struct Tunable(AtomicU64);

impl Tunable {
    const fn new(d: Duration) -> Self {
        Tunable(AtomicU64::new(d.as_millis() as u64))
    }

    pub fn get(&self) -> Duration {
        Duration::from_millis(self.0.load(Ordering::Relaxed))
    }

    pub fn set(&self, d: Duration) {
        self.0.store(d.as_millis() as u64, Ordering::Relaxed);
    }
}

/// Bounds how long a service may take to pass its healthcheck (or start
/// running, without one).
pub static SERVICE_READY_TIMEOUT: Tunable = Tunable::new(Duration::from_secs(2 * 60));
/// Bounds pulling a missing service image.
pub static SERVICE_PULL_TIMEOUT: Tunable = Tunable::new(Duration::from_secs(5 * 60));
pub static SERVICE_POLL: Tunable = Tunable::new(Duration::from_millis(500));

pub fn service_network_name(key: &str) -> String {
    format!("vesper-svc-{key}")
}

pub fn service_container_name(key: &str, service: &str) -> String {
    format!("vesper-svc-{key}-{service}")
}

pub const PLAYGROUND_SETUP: &str = "setup";
pub const PLAYGROUND_TOOLS: &str = "tools";
/// The runner's name on each playground network.
pub const PLAYGROUND_HOST: &str = "playground";
/// Holds the Nix packages a playground installs, in the workspace
/// (git-excluded) so every one of its containers sees them.
pub const PLAYGROUND_PROFILE: &str = "/workspace/.vesper-run/playground-profile";

/// Bounds a playground's setup commands together.
pub static PLAYGROUND_SETUP_TIMEOUT: Tunable = Tunable::new(Duration::from_secs(15 * 60));
/// Bounds how long a process may take to listen on its port (a first
/// `go run` compiles).
pub static PLAYGROUND_READY_TIMEOUT: Tunable = Tunable::new(Duration::from_secs(5 * 60));
/// How long a background process must keep running after start before the
/// playground counts as up.
pub static PLAYGROUND_BACKGROUND_GRACE: Tunable = Tunable::new(Duration::from_secs(3));
/// Bounds loading the first page once a process listens; one slower than this
/// starts anyway.
pub static PLAYGROUND_WARM_UP_TIMEOUT: Tunable = Tunable::new(Duration::from_secs(2 * 60));

/// Stand-in for `playground.Process`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaygroundProcess {
    pub name: String,
    /// Runs under `bash -c`. With a port it must listen on `0.0.0.0:port`.
    pub command: String,
    /// Where the command runs, relative to the workspace root; created if it
    /// doesn't exist.
    #[serde(default)]
    pub dir: String,
    /// Where it serves HTTP. 0 is a background process.
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
}

impl PlaygroundProcess {
    /// A process that serves nothing.
    pub fn background(&self) -> bool {
        self.port == 0
    }
}

/// Stand-in for `playground.Route`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaygroundRoute {
    pub path: String,
    pub process: String,
}

/// Stand-in for `playground.Spec` (the package isn't ported; validation isn't
/// either).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaygroundSpec {
    #[serde(default)]
    pub repository: String,
    #[serde(default)]
    pub directory: String,
    #[serde(default)]
    pub services: Vec<Service>,
    #[serde(default)]
    pub setup: Vec<String>,
    #[serde(default)]
    pub processes: Vec<PlaygroundProcess>,
    #[serde(default)]
    pub routes: Vec<PlaygroundRoute>,
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub openapi: String,
    #[serde(default)]
    pub openapi_inferred: bool,
    #[serde(default)]
    pub openapi_commit: String,
    #[serde(default)]
    pub nix_packages: Vec<String>,
}

impl PlaygroundSpec {
    /// The process serving a request path: the longest route that is the path
    /// or a directory above it (`playground.Spec.Route`).
    pub fn route(&self, path: &str) -> Option<&PlaygroundProcess> {
        let under = |prefix: &str| {
            prefix == "/"
                || path == prefix
                || path
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with('/'))
        };
        let mut best: Option<&PlaygroundRoute> = None;
        for r in &self.routes {
            if under(&r.path) && best.is_none_or(|b| r.path.len() > b.path.len()) {
                best = Some(r);
            }
        }
        let best = best?;
        self.processes.iter().find(|p| p.name == best.process)
    }
}

/// One line a playground's container wrote (`playground.LogLine`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaygroundLogLine {
    #[serde(rename = "t")]
    pub time: chrono::DateTime<chrono::Utc>,
    /// `setup`, a process or a service.
    pub source: String,
    /// `stdout` or `stderr`.
    pub stream: String,
    pub text: String,
}

/// A playground as the backend starts it.
#[derive(Debug, Clone)]
pub struct PlaygroundRun {
    pub id: Uuid,
    /// Whose workspace it runs.
    pub run_id: String,
    pub spec: PlaygroundSpec,
}

/// A playground that couldn't start, with the end of the output that says why.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{msg}")]
pub struct PlaygroundError {
    pub msg: String,
    pub log: String,
}

/// Why a playground didn't start.
#[derive(Debug, thiserror::Error)]
pub enum PlaygroundStartError {
    #[error(transparent)]
    Playground(#[from] PlaygroundError),
    #[error(transparent)]
    Other(#[from] io::Error),
}

/// Reports a playground's start progress.
pub type StepFn<'a> = &'a (dyn Fn(&str) + Send + Sync);

/// Receives a playground's log lines; an error stops the stream.
pub type EmitLogFn<'a> = &'a mut (dyn FnMut(PlaygroundLogLine) -> io::Result<()> + Send);

/// Runs playgrounds (the microVM backend), and what the playground gateway
/// needs from whoever runs the containers (`playground.Backend`).
pub trait PlaygroundBackend: Send + Sync {
    /// Starts everything fresh, replacing what was running, and returns where
    /// each process listens as the runner reaches it.
    fn start_playground<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        pg: PlaygroundRun,
        step: StepFn<'a>,
    ) -> BoxFuture<'a, Result<HashMap<String, String>, PlaygroundStartError>>;
    /// Removes everything; safe to call more than once.
    fn stop_playground<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        id: Uuid,
    ) -> BoxFuture<'a, io::Result<()>>;
    /// The playgrounds with containers here.
    fn running_playgrounds<'a>(
        &'a self,
        ctx: &'a CancellationToken,
    ) -> BoxFuture<'a, io::Result<Vec<Uuid>>>;
    /// The install whose containers this backend owns.
    fn stack_name(&self) -> String;
    /// The network a turn joins to reach a playground.
    fn playground_network(&self, id: Uuid) -> String;
    /// Pulls an image unless it's here already, and says whether it pulled.
    fn pull_missing<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        image: &'a str,
    ) -> BoxFuture<'a, io::Result<bool>>;
    /// Reads a workspace-relative file as the playground sees it.
    fn read_file<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        id: Uuid,
        path: &'a str,
    ) -> BoxFuture<'a, io::Result<Vec<u8>>>;
    /// Sends the last `tail` lines of every container, oldest first, then, with
    /// `follow`, new lines until `ctx` ends.
    fn logs<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        id: Uuid,
        tail: usize,
        follow: bool,
        emit: EmitLogFn<'a>,
    ) -> BoxFuture<'a, io::Result<()>>;
}

/// Go's `time.Duration.String` ("15m0s", "1h2m3.5s", "100ms").
pub(crate) fn go_duration(d: Duration) -> String {
    fn frac(n: u32, unit_digits: usize) -> String {
        let s = format!("{n:0unit_digits$}");
        let t = s.trim_end_matches('0');
        if t.is_empty() {
            String::new()
        } else {
            format!(".{t}")
        }
    }
    if d.is_zero() {
        return "0s".to_string();
    }
    if d < Duration::from_secs(1) {
        let nanos = d.subsec_nanos();
        return if nanos >= 1_000_000 {
            format!("{}{}ms", nanos / 1_000_000, frac(nanos % 1_000_000, 6))
        } else if nanos >= 1_000 {
            format!("{}{}µs", nanos / 1_000, frac(nanos % 1_000, 3))
        } else {
            format!("{nanos}ns")
        };
    }
    let secs = d.as_secs();
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    let sec = format!("{s}{}s", frac(d.subsec_nanos(), 9));
    if h > 0 {
        format!("{h}h{m}m{sec}")
    } else if m > 0 {
        format!("{m}m{sec}")
    } else {
        sec
    }
}

/// The random end of a v7 UUID.
pub fn playground_key(id: Uuid) -> String {
    let h = id.simple().to_string();
    h[h.len() - 12..].to_string()
}

/// Names stay within a 63-character DNS label: the runner reaches each
/// process by its container name.
pub fn playground_network(id: Uuid) -> String {
    format!("vesper-play-{}", playground_key(id))
}

/// Installs `pkgs` into the playground profile, unless the last install there
/// was of the same packages and the profile still holds them: a restart would
/// otherwise evaluate nixpkgs again for nothing. The manifest check follows
/// the profile into the store, so packages Nix has since collected are
/// installed again.
pub fn nix_install_script(pkgs: &[String]) -> String {
    let want = shell_quote(&pkgs.join(" "));
    let stamp = shell_quote(&format!("{PLAYGROUND_PROFILE}.packages"));
    let profile = shell_quote(PLAYGROUND_PROFILE);
    format!(
        "if [ -e {profile}/manifest.json ] && [ \"$(cat {stamp} 2>/dev/null)\" = {want} ]; then\n  echo 'tools already installed'\n  exit 0\nfi\nnix profile install --profile {profile} {} && printf '%s\\n' {want} > {stamp}\n",
        quote_all(pkgs).join(" ")
    )
}

/// Names what a playground starts before its setup.
pub fn starting_step(spec: &PlaygroundSpec) -> String {
    let names: Vec<String> = spec.services.iter().map(|s| s.name.clone()).collect();
    match (names.is_empty(), spec.nix_packages.is_empty()) {
        (false, false) => format!("Starting {}, installing tools", join_and(&names)),
        (false, true) => format!("Starting {}", join_and(&names)),
        _ => "Installing tools".to_string(),
    }
}

pub fn join_and(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// Runs `command` in `dir`, which it creates as the container's user, with the
/// playground's Nix tools first on PATH.
pub fn process_script(dir: &str, command: &str) -> String {
    let mut script = format!("export PATH={PLAYGROUND_PROFILE}/bin:\"$PATH\"\n");
    if !dir.is_empty() {
        script.push_str(&format!(
            "mkdir -p -- {d} && cd -- {d} || exit 1\n",
            d = shell_quote(dir)
        ));
    }
    script.push_str(command);
    script
}

pub fn quote_all(ss: &[String]) -> Vec<String> {
    ss.iter().map(|s| shell_quote(s)).collect()
}

/// Runs each setup command from the workspace root, as the spec promises, in a
/// subshell of its own: a `cd` in one doesn't move the next, and a command
/// whose status is non-zero stops setup even when it's an `&&` chain, which
/// `set -e` alone lets through.
pub fn setup_script(cmds: &[String]) -> String {
    let mut b = String::from("set -e\n");
    for c in cmds {
        b.push_str(&format!("(cd {WORKSPACE_PATH} && {c}\n)\n"));
    }
    b
}

#[cfg(test)]
#[path = "sandbox_shared_tests.rs"]
mod tests;
