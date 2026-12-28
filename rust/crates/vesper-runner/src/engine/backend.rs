//! Backend contract and the host-process `Fake` backend.
//!
//! `ReadVideoFiles` and `OpenWorkspaceFile` are left out until the video-files types
//! (`VideoFilesRequest`, `VideoFile`) are ported.

use std::collections::HashMap;
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use super::dependencies::dependency_env;
use super::outbox::OutboxFile;
use super::root::Root;
use super::videofiles::{VideoFile, VideoFilesRequest};
use crate::microvm::driver::BoxFuture;

/// Env var holding a Claude Code OAuth token.
pub const CLAUDE_OAUTH_ENV: &str = "CLAUDE_CODE_OAUTH_TOKEN";
/// Claude plan login; only travels from the secret env to the backend.
pub const CLAUDE_AUTH_ENV: &str = "VESPER_CLAUDE_AUTH";
/// Scope of the Claude plan login.
pub const CLAUDE_AUTH_SCOPE_ENV: &str = "VESPER_CLAUDE_AUTH_SCOPE";
/// Codex plan login.
pub const CODEX_AUTH_ENV: &str = "VESPER_CODEX_AUTH";
/// Scope of the Codex plan login.
pub const CODEX_AUTH_SCOPE_ENV: &str = "VESPER_CODEX_AUTH_SCOPE";
/// Antigravity plan login.
pub const ANTIGRAVITY_AUTH_ENV: &str = "VESPER_ANTIGRAVITY_AUTH";
/// Scope of the Antigravity plan login.
pub const ANTIGRAVITY_AUTH_SCOPE_ENV: &str = "VESPER_ANTIGRAVITY_AUTH_SCOPE";

/// Quotes `s` for a POSIX shell.
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// One process in a run's workspace.
#[derive(Debug, Clone, Default)]
pub struct ExecSpec {
    /// Container/process name, for logs and cleanup.
    pub name: String,
    /// `argv[0]` is the program.
    pub argv: Vec<String>,
    /// Only these are passed (the fake backend adds the runner's own).
    pub env: HashMap<String, String>,
    /// Working directory relative to the workspace root ("" = the root). A
    /// delegated run's git worktree is one.
    pub dir: String,
    /// Written relative to the working directory before start.
    pub files: HashMap<String, Vec<u8>>,
    /// Networks the process joins besides the backend's own (only the microVM
    /// backend has networks).
    pub networks: Vec<String>,
}

/// Boxed async reader handed out by a [`Process`].
pub type ProcessReader = Box<dyn AsyncRead + Send + Unpin>;
/// Boxed async writer handed out by a [`Process`].
pub type ProcessWriter = Box<dyn AsyncWrite + Send + Unpin>;

/// A running [`ExecSpec`]. The streams are handed out once (`take_*`).
pub trait Process: Send + Sync {
    /// Only interactive guest processes implement terminal sizing.
    fn resize_pty(&self, _cols: u16, _rows: u16) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }
    fn take_stdin(&self) -> Option<ProcessWriter>;
    /// The harness event stream.
    fn take_stdout(&self) -> Option<ProcessReader>;
    fn take_stderr(&self) -> Option<ProcessReader>;
    /// SIGINT: let the harness end its turn.
    fn interrupt(&self) -> io::Result<()>;
    fn kill(&self) -> io::Result<()>;
    /// The exit code; a process killed by a signal reports `128 + signal`.
    fn wait(&self) -> BoxFuture<'_, io::Result<i32>>;
    /// Releases the read ends once the stream has been drained.
    fn close(&self) {}
    /// The Nix profile manifest read from the sandbox after the process exited; valid once `wait`
    /// has returned.
    fn nix_manifest(&self) -> Option<Vec<u8>> {
        None
    }
}

/// Runs processes in a run's persistent workspace.
pub trait Backend: Send + Sync {
    /// `docker` | `microvm` | `fake`.
    fn name(&self) -> &'static str;
    /// Whether turns run inside an isolated sandbox rather than unisolated
    /// host fake mode.
    fn isolates(&self) -> bool;
    /// Whether a workspace is a plain checkout on the person's own machine,
    /// so deleting it deletes the only copy of anything unsaved. A sweep over
    /// such a backend must prove the work is saved before removing anything.
    fn holds_only_copy(&self) -> bool {
        false
    }
    /// The checkout's path as processes see it.
    fn workspace_dir(&self, run_id: &str) -> String;
    /// Creates the run's workspace if it doesn't exist.
    fn ensure_workspace<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<()>>;
    /// Whether this backend holds the run's workspace.
    fn has_workspace<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<bool>>;
    fn remove_workspace<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<()>>;
    /// The run ids whose workspace this backend holds, when it can list them
    /// cheaply; `None` if it can't.
    fn list_workspaces<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
    ) -> BoxFuture<'a, io::Result<Option<Vec<String>>>> {
        Box::pin(async { Ok(None) })
    }
    /// Starts a process; cancelling `ctx` kills it.
    fn start<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        spec: ExecSpec,
    ) -> BoxFuture<'a, io::Result<Box<dyn Process>>>;
    /// An image-generating chat's outbox files, and what was skipped.
    fn read_outbox<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<(Vec<OutboxFile>, Vec<String>)>>;
    /// An image-generating chat's outbox files under explicit server-clamped
    /// limits (from a Space's `resource_overrides`).
    fn read_outbox_with_limits<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        _limits: super::outbox::OutboxLimits,
    ) -> BoxFuture<'a, io::Result<(Vec<OutboxFile>, Vec<String>)>> {
        self.read_outbox(ctx, run_id)
    }
    fn remove_outbox<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        names: &'a [String],
    ) -> BoxFuture<'a, io::Result<()>>;
    /// A chat's video job's changed files.
    fn read_video_files<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        req: &'a VideoFilesRequest,
    ) -> BoxFuture<'a, io::Result<Vec<VideoFile>>>;
    /// Opens one regular file of the workspace for reading, with its size;
    /// `NotFound` if it isn't there.
    fn open_workspace_file<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        rel: &'a str,
        limit: u64,
    ) -> BoxFuture<'a, io::Result<(ProcessReader, u64)>>;
    /// Removes processes a previous runner left behind.
    fn cleanup<'a>(&'a self, ctx: &'a CancellationToken) -> BoxFuture<'a, io::Result<()>>;
}

/// A backend that keeps a run's checkout in a folder on the person's machine.
pub trait HostFolders: Send + Sync {
    /// Where those folders go; "" when not configured.
    fn host_workspaces_dir(&self) -> String;
    /// `ensure_workspace` with the checkout in a host folder, which it
    /// returns ("" for a run that already has its workspace elsewhere).
    fn ensure_host_workspace<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<String>>;
}

/// Environment layered over the runner's own for each fake process, as
/// `NAME=value` pairs.
pub type FakeEnv = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

/// Runs turns as host processes in a directory per run, with every harness
/// replaced by a stand-in binary (`cmd/fake-harness`). It's for tests and
/// disposable instances that have no VM support: there is no isolation, so it
/// refuses to start a harness it has no stand-in for rather than fall through
/// to a real, logged-in CLI on `PATH`.
#[derive(Clone, Default)]
pub struct Fake {
    /// Root for run workspaces.
    pub dir: PathBuf,
    /// Maps a harness program to the binary to run instead. It applies to the
    /// harness wherever it appears in argv (turns are wrapped in
    /// `sh -c … "$@"`).
    pub bins: HashMap<String, String>,
    /// Layered over the runner's own environment for each process, so tests
    /// can script the fake harness without sharing process-wide state.
    pub env: Option<FakeEnv>,
}

/// The CLIs adapters invoke.
const HARNESS_PROGRAMS: [&str; 3] = ["claude", "codex", "agy"];

/// Lexically cleans a path.
pub fn clean_path(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() && !p.has_root() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// Absolute, cleaned form of `p`; `p` itself when the working directory is unknown.
pub fn abs_path(p: &Path) -> PathBuf {
    if p.is_absolute() {
        return clean_path(p);
    }
    match std::env::current_dir() {
        Ok(cwd) => clean_path(&cwd.join(p)),
        Err(_) => clean_path(p),
    }
}

/// Joins a workspace-relative directory to `root`, refusing escapes.
pub fn sub_dir(root: &Path, rel: &str) -> io::Result<PathBuf> {
    let p = clean_path(&root.join(rel));
    let root = clean_path(root);
    if p != root && !p.starts_with(&root) {
        return Err(io::Error::other(format!(
            "runner: directory {rel:?} escapes the workspace"
        )));
    }
    Ok(p)
}

/// Writes `files` under `root`, refusing paths that escape it.
pub fn write_files(root: &Path, files: &HashMap<String, Vec<u8>>) -> io::Result<()> {
    if files.is_empty() {
        return Ok(());
    }
    let r = Root::open(root)?;
    let clean_root = clean_path(root);
    for (rel, data) in files {
        let p = clean_path(&root.join(rel));
        if !p.starts_with(&clean_root) || p == clean_root {
            return Err(io::Error::other(format!(
                "runner: file {rel:?} escapes the workspace"
            )));
        }
        // A bare file name's parent is ".", not "" (which
        // Root, like os.Root, refuses as an empty path).
        let parent = match Path::new(rel).parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        r.mkdir_all(parent, 0o755)?;
        r.write_file(Path::new(rel), data, 0o600)?;
    }
    Ok(())
}

impl Fake {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Fake {
            dir: dir.into(),
            ..Fake::default()
        }
    }

    fn workspace_path(&self, run_id: &str) -> PathBuf {
        abs_path(&self.dir.join("runs").join(run_id).join("workspace"))
    }

    /// The fake backend keeps a turn gate's files beside the run's workspace.
    pub(crate) fn gate_dir(&self, run_id: &str, key: &str) -> PathBuf {
        let ws = self.workspace_path(run_id);
        ws.parent().unwrap_or(&ws).join("gates").join(key)
    }

    async fn start_inner(
        &self,
        ctx: &CancellationToken,
        run_id: &str,
        spec: ExecSpec,
    ) -> io::Result<Box<dyn Process>> {
        spawn_local_process(
            ctx,
            self.workspace_path(run_id),
            Some(&self.bins),
            self.env.as_ref(),
            self.dependency_cache_path(),
            spec,
        )
        .await
    }
}

/// Spawns `spec` as a host process in `workspace` (or its `spec.dir`). With
/// `bins`, a harness program in argv is replaced by its stand-in (and
/// refused without one); without, argv runs as given. `cache` is the shared
/// dependency cache; `env` is layered over the runner's own.
pub(crate) async fn spawn_local_process(
    ctx: &CancellationToken,
    workspace: PathBuf,
    bins: Option<&HashMap<String, String>>,
    env: Option<&FakeEnv>,
    cache: PathBuf,
    spec: ExecSpec,
) -> io::Result<Box<dyn Process>> {
    {
        let mut dir = workspace;
        if !spec.dir.is_empty() {
            dir = sub_dir(&dir, &spec.dir)?;
        }
        write_files(&dir, &spec.files)?;
        let mut argv = spec.argv.clone();
        if let Some(bins) = bins {
            for a in argv.iter_mut() {
                if !HARNESS_PROGRAMS.contains(&a.as_str()) {
                    continue;
                }
                let Some(b) = bins.get(a.as_str()) else {
                    return Err(io::Error::other(format!(
                        "runner: {a:?} has no fake binary configured"
                    )));
                };
                *a = b.clone();
                break; // the first match is the program; later ones are arguments
            }
        }
        let Some((program, args)) = argv.split_first() else {
            return Err(io::Error::other("runner: empty argv"));
        };
        let mut cmd = Command::new(program);
        cmd.args(args).current_dir(&dir);
        if let Some(env) = env {
            for kv in env() {
                if let Some((k, v)) = kv.split_once('=') {
                    cmd.env(k, v);
                }
            }
        }
        std::fs::create_dir_all(&cache)?;
        for (k, v) in dependency_env(&cache.to_string_lossy(), &dir.to_string_lossy()) {
            cmd.env(k, v);
        }
        for (k, v) in &spec.env {
            if matches!(
                k.as_str(),
                CLAUDE_OAUTH_ENV
                    | CLAUDE_AUTH_ENV
                    | CLAUDE_AUTH_SCOPE_ENV
                    | CODEX_AUTH_ENV
                    | CODEX_AUTH_SCOPE_ENV
                    | ANTIGRAVITY_AUTH_ENV
                    | ANTIGRAVITY_AUTH_SCOPE_ENV
            ) {
                continue; // a fake harness needs no login; keep real ones out of host processes
            }
            cmd.env(k, v);
        }
        cmd.process_group(0); // signal the whole tree
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn()?;
        let pid = child.id().and_then(|p| i32::try_from(p).ok());
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let done = CancellationToken::new();
        if let Some(pid) = pid {
            let ctx = ctx.clone();
            let done = done.clone();
            tokio::spawn(async move {
                tokio::select! {
                    () = ctx.cancelled() => { let _ = signal_group(pid, libc::SIGKILL); }
                    () = done.cancelled() => {}
                }
            });
        }
        Ok(Box::new(FakeProc {
            pid,
            child: tokio::sync::Mutex::new(child),
            stdin: Mutex::new(stdin),
            stdout: Mutex::new(stdout),
            stderr: Mutex::new(stderr),
            done,
        }))
    }
}

fn signal_group(pid: i32, sig: i32) -> io::Result<()> {
    // SAFETY: kill(2) takes plain integers; a negative pid signals the process group.
    if unsafe { libc::kill(-pid, sig) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

struct FakeProc {
    pid: Option<i32>,
    child: tokio::sync::Mutex<tokio::process::Child>,
    stdin: Mutex<Option<tokio::process::ChildStdin>>,
    stdout: Mutex<Option<tokio::process::ChildStdout>>,
    stderr: Mutex<Option<tokio::process::ChildStderr>>,
    done: CancellationToken,
}

impl Drop for FakeProc {
    fn drop(&mut self) {
        self.done.cancel();
    }
}

fn take<T>(slot: &Mutex<Option<T>>) -> Option<T> {
    slot.lock().unwrap_or_else(|e| e.into_inner()).take()
}

impl FakeProc {
    fn signal(&self, sig: i32) -> io::Result<()> {
        match self.pid {
            Some(pid) => signal_group(pid, sig),
            None => Err(io::Error::other("runner: process has no pid")),
        }
    }
}

impl Process for FakeProc {
    fn take_stdin(&self) -> Option<ProcessWriter> {
        take(&self.stdin).map(|s| Box::new(s) as ProcessWriter)
    }
    fn take_stdout(&self) -> Option<ProcessReader> {
        take(&self.stdout).map(|s| Box::new(s) as ProcessReader)
    }
    fn take_stderr(&self) -> Option<ProcessReader> {
        take(&self.stderr).map(|s| Box::new(s) as ProcessReader)
    }
    fn interrupt(&self) -> io::Result<()> {
        self.signal(libc::SIGINT)
    }
    fn kill(&self) -> io::Result<()> {
        self.signal(libc::SIGKILL)
    }
    fn wait(&self) -> BoxFuture<'_, io::Result<i32>> {
        Box::pin(async move {
            let status = self.child.lock().await.wait().await;
            self.done.cancel();
            let status = status?;
            if let Some(sig) = status.signal() {
                return Ok(128 + sig);
            }
            Ok(status.code().unwrap_or(0))
        })
    }
    fn close(&self) {
        drop(take(&self.stdin));
        drop(take(&self.stdout));
        drop(take(&self.stderr));
    }
}

impl Backend for Fake {
    fn name(&self) -> &'static str {
        "fake"
    }
    fn isolates(&self) -> bool {
        false
    }
    fn workspace_dir(&self, run_id: &str) -> String {
        self.workspace_path(run_id).to_string_lossy().into_owned()
    }
    fn ensure_workspace<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async move { std::fs::create_dir_all(self.workspace_path(run_id)) })
    }
    fn has_workspace<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<bool>> {
        Box::pin(async move {
            match std::fs::metadata(self.workspace_path(run_id)) {
                Ok(_) => Ok(true),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
                Err(e) => Err(e),
            }
        })
    }
    fn remove_workspace<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async move {
            match std::fs::remove_dir_all(clean_path(&self.dir.join("runs").join(run_id))) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        })
    }
    fn start<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        spec: ExecSpec,
    ) -> BoxFuture<'a, io::Result<Box<dyn Process>>> {
        Box::pin(self.start_inner(ctx, run_id, spec))
    }
    fn read_outbox<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<(Vec<OutboxFile>, Vec<String>)>> {
        Box::pin(async move { self.read_outbox_files(run_id) })
    }
    fn read_outbox_with_limits<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        run_id: &'a str,
        limits: super::outbox::OutboxLimits,
    ) -> BoxFuture<'a, io::Result<(Vec<OutboxFile>, Vec<String>)>> {
        Box::pin(async move { self.read_outbox_files_with_limits(run_id, limits) })
    }
    fn remove_outbox<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        run_id: &'a str,
        names: &'a [String],
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async move { self.remove_outbox_files(run_id, names) })
    }
    fn read_video_files<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        run_id: &'a str,
        req: &'a VideoFilesRequest,
    ) -> BoxFuture<'a, io::Result<Vec<VideoFile>>> {
        Box::pin(async move { Fake::read_video_files(self, run_id, req) })
    }
    fn open_workspace_file<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        run_id: &'a str,
        rel: &'a str,
        limit: u64,
    ) -> BoxFuture<'a, io::Result<(ProcessReader, u64)>> {
        Box::pin(async move { Fake::open_workspace_file(self, run_id, rel, limit) })
    }
    /// Processes die with the runner.
    fn cleanup<'a>(&'a self, _ctx: &'a CancellationToken) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    #[test]
    fn shell_quote_escapes_single_quotes() {
        assert_eq!(shell_quote("a'b"), r"'a'\''b'");
    }

    #[test]
    fn sub_dir_refuses_escapes() {
        let root = Path::new("/ws");
        assert_eq!(sub_dir(root, "a/b").expect("ok"), PathBuf::from("/ws/a/b"));
        assert!(sub_dir(root, "../x").is_err());
        assert!(sub_dir(root, "a/../../x").is_err());
    }

    #[tokio::test]
    async fn fake_refuses_harness_without_a_stand_in() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let f = Fake::new(tmp.path());
        let ctx = CancellationToken::new();
        f.ensure_workspace(&ctx, "r").await.expect("ensure");
        let spec = ExecSpec {
            argv: vec!["claude".into()],
            ..ExecSpec::default()
        };
        let err = f.start(&ctx, "r", spec).await.err().expect("error");
        assert_eq!(
            err.to_string(),
            "runner: \"claude\" has no fake binary configured"
        );
    }

    #[tokio::test]
    async fn fake_runs_in_the_workspace_and_filters_logins() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let f = Fake::new(tmp.path());
        let ctx = CancellationToken::new();
        f.ensure_workspace(&ctx, "r").await.expect("ensure");
        assert!(f.has_workspace(&ctx, "r").await.expect("has"));
        let mut spec = ExecSpec {
            argv: vec![
                "sh".into(),
                "-c".into(),
                "pwd; echo \"${VESPER_CODEX_AUTH:-none} $KEEP\"; cat f.txt; exit 3".into(),
            ],
            ..ExecSpec::default()
        };
        spec.env.insert(CODEX_AUTH_ENV.into(), "secret".into());
        spec.env.insert("KEEP".into(), "yes".into());
        spec.files.insert("f.txt".into(), b"hi\n".to_vec());
        let p = f.start(&ctx, "r", spec).await.expect("start");
        let mut out = String::new();
        p.take_stdout()
            .expect("stdout")
            .read_to_string(&mut out)
            .await
            .expect("read");
        assert_eq!(p.wait().await.expect("wait"), 3);
        p.close();
        let want = format!("{}\nnone yes\nhi\n", f.workspace_dir("r"));
        assert_eq!(out, want);
        f.remove_workspace(&ctx, "r").await.expect("remove");
        assert!(!f.has_workspace(&ctx, "r").await.expect("has"));
    }

    #[tokio::test]
    async fn cancelling_kills_the_process_group() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let f = Fake::new(tmp.path());
        let ctx = CancellationToken::new();
        f.ensure_workspace(&ctx, "r").await.expect("ensure");
        let spec = ExecSpec {
            argv: vec!["sh".into(), "-c".into(), "sleep 30".into()],
            ..ExecSpec::default()
        };
        let p = f.start(&ctx, "r", spec).await.expect("start");
        ctx.cancel();
        assert_eq!(p.wait().await.expect("wait"), 128 + libc::SIGKILL);
    }
}
