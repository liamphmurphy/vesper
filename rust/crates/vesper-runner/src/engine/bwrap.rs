//! Rootless Linux `bubblewrap` (`bwrap`) sandbox [`Backend`].
//!
//! Provides process, mount, UTS, IPC, and (best-effort) user namespace
//! isolation on Linux hosts without `/dev/kvm`. Host OS roots are mounted
//! read-only (`--ro-bind-try`), only the run's workspace, isolated home dir,
//! and dependency cache are writable, and the environment is scrubbed with
//! `--clearenv` before re-injecting explicit `--setenv` entries.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;

use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use super::backend::{
    Backend, ExecSpec, Fake, Process, ProcessReader, ProcessWriter, abs_path, clean_path, sub_dir,
    write_files,
};
use super::dependencies::dependency_env;
use super::microvm_backend::host_only_env;
use super::outbox::OutboxFile;
use super::videofiles::{VideoFile, VideoFilesRequest};
use crate::microvm::driver::BoxFuture;

/// Default PATH injected inside the bubblewrap sandbox when not overridden.
const DEFAULT_SANDBOX_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// Host OS directories exposed read-only inside the sandbox.
const HOST_RO_ROOTS: [&str; 6] = ["/usr", "/bin", "/lib", "/lib64", "/etc", "/nix"];

/// Rootless Linux `bwrap` sandbox backend.
#[derive(Debug, Clone)]
pub struct BwrapBackend {
    /// Root directory for per-run workspaces (`<dir>/runs/<run_id>/workspace`).
    pub dir: PathBuf,
    /// `bwrap` binary name or explicit path (defaults to `"bwrap"` on `PATH`).
    pub bwrap_bin: PathBuf,
    /// Optional additional host paths to expose read-only inside the sandbox.
    pub extra_ro_binds: Vec<PathBuf>,
    /// Optional baseline environment variables passed into every sandboxed process.
    pub extra_env: HashMap<String, String>,
}

impl BwrapBackend {
    /// Creates a `BwrapBackend` rooted at `dir` using `bwrap` from `PATH`.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            bwrap_bin: PathBuf::from("bwrap"),
            extra_ro_binds: Vec::new(),
            extra_env: HashMap::new(),
        }
    }

    /// Creates a `BwrapBackend` with an explicit `bwrap` binary path (useful
    /// for custom installations and tests).
    pub fn with_bwrap_bin(dir: impl Into<PathBuf>, bwrap_bin: impl Into<PathBuf>) -> Self {
        Self {
            bwrap_bin: bwrap_bin.into(),
            ..Self::new(dir)
        }
    }

    /// Reports whether `bwrap` is installed and executable on `PATH`.
    pub fn is_available() -> bool {
        Self::is_bin_available(Path::new("bwrap"))
    }

    /// Reports whether `bin` (either an explicit path or a program name on
    /// `PATH`) exists and is executable.
    pub fn is_bin_available(bin: &Path) -> bool {
        if bin.components().count() > 1 || bin.is_absolute() {
            return is_executable(bin);
        }
        let Some(path_env) = std::env::var_os("PATH") else {
            return false;
        };
        for dir in std::env::split_paths(&path_env) {
            if is_executable(&dir.join(bin)) {
                return true;
            }
        }
        false
    }

    fn run_dir(&self, run_id: &str) -> PathBuf {
        abs_path(&self.dir.join("runs").join(run_id))
    }

    fn workspace_path(&self, run_id: &str) -> PathBuf {
        self.run_dir(run_id).join("workspace")
    }

    fn home_path(&self, run_id: &str) -> PathBuf {
        self.run_dir(run_id).join("home")
    }

    fn cache_path(&self) -> PathBuf {
        abs_path(&self.dir.join("cache"))
    }

    fn host_fs_helper(&self) -> Fake {
        Fake::new(&self.dir)
    }

    async fn start_inner(
        &self,
        ctx: &CancellationToken,
        run_id: &str,
        spec: ExecSpec,
    ) -> io::Result<Box<dyn Process>> {
        if spec.argv.is_empty() {
            return Err(io::Error::other("runner(bwrap): empty argv"));
        }

        let workspace = self.workspace_path(run_id);
        let work_dir = if spec.dir.is_empty() {
            workspace.clone()
        } else {
            sub_dir(&workspace, &spec.dir)?
        };
        std::fs::create_dir_all(&work_dir)?;
        write_files(&work_dir, &spec.files)?;

        let home_dir = self.home_path(run_id);
        std::fs::create_dir_all(&home_dir)?;

        let cache_dir = self.cache_path();
        std::fs::create_dir_all(&cache_dir)?;

        let host_path = std::env::var("PATH").ok();
        let bwrap_args = build_bwrap_args(
            &workspace,
            &work_dir,
            &home_dir,
            &cache_dir,
            &self.extra_ro_binds,
            &self.extra_env,
            host_path.as_deref(),
            &spec,
        )?;

        let mut cmd = Command::new(&self.bwrap_bin);
        cmd.args(&bwrap_args)
            .current_dir(&work_dir)
            .process_group(0)
            .stdin(Stdio::piped())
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

        Ok(Box::new(BwrapProcess {
            pid,
            child: tokio::sync::Mutex::new(child),
            stdin: Mutex::new(stdin),
            stdout: Mutex::new(stdout),
            stderr: Mutex::new(stderr),
            done,
        }))
    }
}

/// Builds the complete `bwrap` argument list for one [`ExecSpec`].
#[allow(clippy::too_many_arguments)]
pub fn build_bwrap_args(
    workspace: &Path,
    work_dir: &Path,
    home_dir: &Path,
    cache_dir: &Path,
    extra_ro_binds: &[PathBuf],
    extra_env: &HashMap<String, String>,
    host_path: Option<&str>,
    spec: &ExecSpec,
) -> io::Result<Vec<String>> {
    if spec.argv.is_empty() {
        return Err(io::Error::other("runner(bwrap): empty argv"));
    }

    let ws_str = workspace.to_string_lossy().into_owned();
    let work_str = work_dir.to_string_lossy().into_owned();
    let home_str = home_dir.to_string_lossy().into_owned();
    let cache_str = cache_dir.to_string_lossy().into_owned();

    let mut args: Vec<String> = vec![
        "--unshare-user-try".to_owned(),
        "--unshare-pid".to_owned(),
        "--unshare-uts".to_owned(),
        "--unshare-ipc".to_owned(),
        "--die-with-parent".to_owned(),
        "--new-session".to_owned(),
    ];

    for root in HOST_RO_ROOTS {
        args.push("--ro-bind-try".to_owned());
        args.push(root.to_owned());
        args.push(root.to_owned());
    }
    for extra in extra_ro_binds {
        let s = extra.to_string_lossy().into_owned();
        args.push("--ro-bind-try".to_owned());
        args.push(s.clone());
        args.push(s);
    }

    args.extend([
        "--dev".to_owned(),
        "/dev".to_owned(),
        "--proc".to_owned(),
        "/proc".to_owned(),
        "--tmpfs".to_owned(),
        "/tmp".to_owned(),
        "--bind".to_owned(),
        ws_str.clone(),
        ws_str,
        "--bind".to_owned(),
        home_str.clone(),
        home_str.clone(),
        "--bind".to_owned(),
        cache_str.clone(),
        cache_str.clone(),
        "--chdir".to_owned(),
        work_str.clone(),
        "--clearenv".to_owned(),
    ]);

    // Build deterministic scrubbed environment.
    let mut env_map: BTreeMap<String, String> = BTreeMap::new();
    let default_path = host_path
        .filter(|p| !p.trim().is_empty())
        .unwrap_or(DEFAULT_SANDBOX_PATH);
    env_map.insert("PATH".to_owned(), default_path.to_owned());
    env_map.insert("HOME".to_owned(), home_str);
    env_map.insert("TMPDIR".to_owned(), "/tmp".to_owned());
    env_map.insert("LANG".to_owned(), "C.UTF-8".to_owned());

    for (k, v) in dependency_env(&cache_str, &work_str) {
        env_map.insert(k, v);
    }
    for (k, v) in extra_env {
        if !host_only_env(k) {
            env_map.insert(k.clone(), v.clone());
        }
    }
    for (k, v) in &spec.env {
        if !host_only_env(k) {
            env_map.insert(k.clone(), v.clone());
        }
    }

    for (k, v) in env_map {
        args.push("--setenv".to_owned());
        args.push(k);
        args.push(v);
    }

    args.push("--".to_owned());
    args.extend(spec.argv.iter().cloned());

    Ok(args)
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if meta.is_dir() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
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

fn take_slot<T>(slot: &Mutex<Option<T>>) -> Option<T> {
    slot.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// A running process launched inside a `bwrap` sandbox.
pub struct BwrapProcess {
    pid: Option<i32>,
    child: tokio::sync::Mutex<tokio::process::Child>,
    stdin: Mutex<Option<tokio::process::ChildStdin>>,
    stdout: Mutex<Option<tokio::process::ChildStdout>>,
    stderr: Mutex<Option<tokio::process::ChildStderr>>,
    done: CancellationToken,
}

impl Drop for BwrapProcess {
    fn drop(&mut self) {
        self.done.cancel();
    }
}

impl BwrapProcess {
    fn signal(&self, sig: i32) -> io::Result<()> {
        match self.pid {
            Some(pid) => signal_group(pid, sig),
            None => Err(io::Error::other("runner(bwrap): process has no pid")),
        }
    }
}

impl Process for BwrapProcess {
    fn take_stdin(&self) -> Option<ProcessWriter> {
        take_slot(&self.stdin).map(|s| Box::new(s) as ProcessWriter)
    }

    fn take_stdout(&self) -> Option<ProcessReader> {
        take_slot(&self.stdout).map(|s| Box::new(s) as ProcessReader)
    }

    fn take_stderr(&self) -> Option<ProcessReader> {
        take_slot(&self.stderr).map(|s| Box::new(s) as ProcessReader)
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
        drop(take_slot(&self.stdin));
        drop(take_slot(&self.stdout));
        drop(take_slot(&self.stderr));
    }

    fn nix_manifest(&self) -> Option<Vec<u8>> {
        None
    }
}

impl Backend for BwrapBackend {
    fn name(&self) -> &'static str {
        "bwrap"
    }

    fn isolates(&self) -> bool {
        true
    }

    fn workspace_dir(&self, run_id: &str) -> String {
        self.workspace_path(run_id).to_string_lossy().into_owned()
    }

    fn ensure_workspace<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async move {
            std::fs::create_dir_all(self.workspace_path(run_id))?;
            std::fs::create_dir_all(self.home_path(run_id))?;
            Ok(())
        })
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
        Box::pin(async move { self.host_fs_helper().read_outbox_files(run_id) })
    }

    fn read_outbox_with_limits<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        run_id: &'a str,
        limits: super::outbox::OutboxLimits,
    ) -> BoxFuture<'a, io::Result<(Vec<OutboxFile>, Vec<String>)>> {
        Box::pin(async move {
            self.host_fs_helper()
                .read_outbox_files_with_limits(run_id, limits)
        })
    }

    fn remove_outbox<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        run_id: &'a str,
        names: &'a [String],
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async move { self.host_fs_helper().remove_outbox_files(run_id, names) })
    }

    fn read_video_files<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        run_id: &'a str,
        req: &'a VideoFilesRequest,
    ) -> BoxFuture<'a, io::Result<Vec<VideoFile>>> {
        Box::pin(async move { self.host_fs_helper().read_video_files(run_id, req) })
    }

    fn open_workspace_file<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        run_id: &'a str,
        rel: &'a str,
        limit: u64,
    ) -> BoxFuture<'a, io::Result<(ProcessReader, u64)>> {
        Box::pin(async move {
            self.host_fs_helper()
                .open_workspace_file(run_id, rel, limit)
        })
    }

    fn cleanup<'a>(&'a self, _ctx: &'a CancellationToken) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    #[test]
    fn build_bwrap_args_sets_isolation_binds_and_clearenv() {
        let mut spec = ExecSpec {
            argv: vec!["echo".into(), "hello".into()],
            ..ExecSpec::default()
        };
        spec.env.insert("FOO".into(), "bar".into());

        let args = build_bwrap_args(
            Path::new("/runs/r1/workspace"),
            Path::new("/runs/r1/workspace/sub"),
            Path::new("/runs/r1/home"),
            Path::new("/runs/cache"),
            &[PathBuf::from("/opt/tools")],
            &HashMap::from([("BASE".to_owned(), "1".to_owned())]),
            Some("/usr/bin:/bin"),
            &spec,
        )
        .expect("build args");

        for flag in [
            "--unshare-user-try",
            "--unshare-pid",
            "--unshare-uts",
            "--unshare-ipc",
            "--die-with-parent",
            "--new-session",
            "--clearenv",
        ] {
            assert!(args.iter().any(|a| a == flag), "missing {flag}");
        }

        for ro in HOST_RO_ROOTS {
            assert!(
                args.windows(3).any(|w| w == ["--ro-bind-try", ro, ro]),
                "missing ro bind {ro}"
            );
        }
        assert!(
            args.windows(3)
                .any(|w| w == ["--ro-bind-try", "/opt/tools", "/opt/tools"])
        );
        assert!(
            args.windows(3)
                .any(|w| w == ["--bind", "/runs/r1/workspace", "/runs/r1/workspace"])
        );
        assert!(
            args.windows(3)
                .any(|w| w == ["--bind", "/runs/r1/home", "/runs/r1/home"])
        );
        assert!(
            args.windows(2)
                .any(|w| w == ["--chdir", "/runs/r1/workspace/sub"])
        );
        assert!(
            args.windows(3)
                .any(|w| w == ["--setenv", "HOME", "/runs/r1/home"])
        );
        assert!(
            args.windows(3)
                .any(|w| w == ["--setenv", "PATH", "/usr/bin:/bin"])
        );
        assert!(args.windows(3).any(|w| w == ["--setenv", "FOO", "bar"]));
        assert!(args.windows(3).any(|w| w == ["--setenv", "BASE", "1"]));

        let sep = args.iter().position(|a| a == "--").expect("-- separator");
        assert_eq!(&args[sep + 1..], &["echo", "hello"]);
    }

    #[test]
    fn build_bwrap_args_strips_host_only_env() {
        let mut spec = ExecSpec {
            argv: vec!["echo".into(), "ok".into()],
            ..ExecSpec::default()
        };
        spec.env.insert("SAFE_VAR".to_owned(), "keep".to_owned());
        spec.env
            .insert("VESPER_HOST_REPO_KEY".to_owned(), "org/repo".to_owned());
        spec.env
            .insert("VESPER_HOST_ALLOW_MAC_SANDBOX".to_owned(), "1".to_owned());
        spec.env
            .insert("GH_TOKEN".to_owned(), "test-token-value".to_owned());

        let args = build_bwrap_args(
            Path::new("/runs/r1/workspace"),
            Path::new("/runs/r1/workspace"),
            Path::new("/runs/r1/home"),
            Path::new("/runs/cache"),
            &[],
            &HashMap::from([("GITHUB_TOKEN".to_owned(), "test-extra-token".to_owned())]),
            Some("/usr/bin:/bin"),
            &spec,
        )
        .expect("build args");

        assert!(
            args.windows(3)
                .any(|w| w == ["--setenv", "SAFE_VAR", "keep"])
        );
        for stripped in [
            "VESPER_HOST_REPO_KEY",
            "VESPER_HOST_ALLOW_MAC_SANDBOX",
            "GH_TOKEN",
            "GITHUB_TOKEN",
        ] {
            assert!(
                !args.iter().any(|a| a == stripped),
                "host-only env {stripped} leaked into bwrap args"
            );
        }
    }

    #[test]
    fn build_bwrap_args_rejects_empty_argv() {
        let err = build_bwrap_args(
            Path::new("/ws"),
            Path::new("/ws"),
            Path::new("/home"),
            Path::new("/cache"),
            &[],
            &HashMap::new(),
            None,
            &ExecSpec::default(),
        )
        .expect_err("empty argv");
        assert!(err.to_string().contains("empty argv"), "{err}");
    }

    fn write_mock_bwrap(dir: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        // Mock wrapper that strips bwrap options up to "--" and execs the inner command.
        let path = dir.join("mock-bwrap");
        let script = r#"#!/bin/sh
while [ $# -gt 0 ]; do
    if [ "$1" = "--" ]; then
        shift
        break
    fi
    shift
done
exec "$@"
"#;
        std::fs::write(&path, script).expect("write mock-bwrap");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod mock-bwrap");
        path
    }

    #[tokio::test]
    async fn bwrap_backend_spawn_stdout_exit_code_and_interrupt_via_mock() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mock_bin = write_mock_bwrap(tmp.path());
        let backend = BwrapBackend::with_bwrap_bin(tmp.path().join("data"), &mock_bin);
        assert_eq!(backend.name(), "bwrap");
        assert!(backend.isolates());
        assert!(BwrapBackend::is_bin_available(&mock_bin));

        let ctx = CancellationToken::new();
        backend.ensure_workspace(&ctx, "r1").await.expect("ensure");
        assert!(backend.has_workspace(&ctx, "r1").await.expect("has"));

        // 1. Stdout + files + exit code.
        let mut spec = ExecSpec {
            argv: vec!["sh".into(), "-c".into(), "cat msg.txt; exit 7".into()],
            ..ExecSpec::default()
        };
        spec.files
            .insert("msg.txt".into(), b"inside-sandbox\n".to_vec());
        let proc = backend.start(&ctx, "r1", spec).await.expect("start");
        let mut stdout = String::new();
        proc.take_stdout()
            .expect("stdout")
            .read_to_string(&mut stdout)
            .await
            .expect("read stdout");
        let code = proc.wait().await.expect("wait");
        proc.close();
        assert_eq!(stdout, "inside-sandbox\n");
        assert_eq!(code, 7);
        assert!(proc.nix_manifest().is_none());

        // 2. Interrupt via SIGINT.
        let sleep_spec = ExecSpec {
            argv: vec![
                "sh".into(),
                "-c".into(),
                "trap 'exit 42' INT; sleep 30".into(),
            ],
            ..ExecSpec::default()
        };
        let proc2 = backend
            .start(&ctx, "r1", sleep_spec)
            .await
            .expect("start sleep");
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        proc2.interrupt().expect("interrupt");
        let code2 = proc2.wait().await.expect("wait interrupted");
        assert!(
            code2 == 42 || code2 == 128 + libc::SIGINT,
            "expected trap 42 or SIGINT exit, got {code2}"
        );

        // 3. Workspace cleanup.
        backend.remove_workspace(&ctx, "r1").await.expect("remove");
        assert!(!backend.has_workspace(&ctx, "r1").await.expect("has"));
    }

    #[tokio::test]
    async fn bwrap_real_smoke_test_if_available() {
        if !BwrapBackend::is_available() {
            return;
        }
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = BwrapBackend::new(tmp.path().join("real"));
        let ctx = CancellationToken::new();
        backend
            .ensure_workspace(&ctx, "smoke")
            .await
            .expect("ensure");
        let spec = ExecSpec {
            argv: vec!["/bin/sh".into(), "-c".into(), "echo bwrap-ok".into()],
            ..ExecSpec::default()
        };
        let Ok(proc) = backend.start(&ctx, "smoke", spec).await else {
            return;
        };
        let mut out = String::new();
        if let Some(mut stdout) = proc.take_stdout() {
            let _ = stdout.read_to_string(&mut out).await;
        }
        let Ok(code) = proc.wait().await else {
            return;
        };
        // Unprivileged containers may block user namespaces; skip cleanly if bwrap
        // itself fails to set up namespaces.
        if code == 0 {
            assert_eq!(out.trim(), "bwrap-ok");
        }
    }
}
