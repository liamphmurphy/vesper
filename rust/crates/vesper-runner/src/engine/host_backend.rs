//! The backend for runs the person asked to run directly on this Mac.
//!
//! A host node's `ProcessTurnExecutor` keeps each run's checkout in
//! `<data_dir>/workspaces/<run_id>`. This backend runs processes in those same
//! directories, so the control service (push staging, PR gates) sees exactly
//! the checkout the turns edited. It runs real programs: unlike [`super::backend::Fake`]
//! it never swaps a harness for a stand-in.
//!
//! The node, not this backend, owns the workspaces' lifecycle: it creates them
//! for a turn and sweeps them when the run ends. So [`Backend::remove_workspace`]
//! deletes nothing, and a `Runner` over this backend must only serve control
//! jobs (never `Runner::run` or the host sweeps).

use std::io;
use std::path::{Path, PathBuf};

use tokio_util::sync::CancellationToken;

use super::backend::{
    Backend, ExecSpec, FakeEnv, Process, ProcessReader, abs_path, spawn_local_process,
};
use super::outbox::OutboxFile;
use super::videofiles::{VideoFile, VideoFilesRequest, open_local_workspace_file};
use crate::microvm::driver::BoxFuture;

/// Runs processes in a host node's run workspaces.
#[derive(Clone)]
pub struct HostWorkspaces {
    data_dir: PathBuf,
    env: Option<FakeEnv>,
}

impl HostWorkspaces {
    /// `data_dir` is the host node's data directory (the one its
    /// `ProcessTurnExecutor` is configured with).
    pub fn new(data_dir: impl AsRef<Path>) -> Self {
        Self {
            data_dir: abs_path(data_dir.as_ref()),
            env: None,
        }
    }

    /// Layers `env` over the runner's own for each process (the node's
    /// login-shell `PATH`, so `git` resolves as it does for its turns).
    #[must_use]
    pub fn with_env(mut self, env: FakeEnv) -> Self {
        self.env = Some(env);
        self
    }

    fn root(&self) -> PathBuf {
        self.data_dir.join("workspaces")
    }

    /// `<data_dir>/workspaces/<run_id>`; a run id that isn't one plain path
    /// segment is refused.
    fn workspace_path(&self, run_id: &str) -> io::Result<PathBuf> {
        let mut parts = Path::new(run_id).components();
        match (parts.next(), parts.next()) {
            (Some(std::path::Component::Normal(_)), None) => Ok(self.root().join(run_id)),
            _ => Err(io::Error::other(format!(
                "runner: run id {run_id:?} isn't a single path segment"
            ))),
        }
    }
}

impl Backend for HostWorkspaces {
    fn name(&self) -> &'static str {
        "host"
    }
    fn isolates(&self) -> bool {
        false
    }
    fn workspace_dir(&self, run_id: &str) -> String {
        self.workspace_path(run_id)
            .unwrap_or_else(|_| self.root().join("invalid-run-id"))
            .to_string_lossy()
            .into_owned()
    }
    fn ensure_workspace<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async move { std::fs::create_dir_all(self.workspace_path(run_id)?) })
    }
    fn has_workspace<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<bool>> {
        Box::pin(async move {
            match std::fs::metadata(self.workspace_path(run_id)?) {
                Ok(_) => Ok(true),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
                Err(e) => Err(e),
            }
        })
    }
    /// Does nothing: the host node's executor owns these directories and
    /// removes them itself when the run ends.
    fn remove_workspace<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async { Ok(()) })
    }
    fn start<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        spec: ExecSpec,
    ) -> BoxFuture<'a, io::Result<Box<dyn Process>>> {
        Box::pin(async move {
            spawn_local_process(
                ctx,
                self.workspace_path(run_id)?,
                None,
                self.env.as_ref(),
                self.data_dir.join("cache"),
                spec,
            )
            .await
        })
    }
    /// Images a host chat generates are collected by the node's executor, not
    /// through the control service.
    fn read_outbox<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<(Vec<OutboxFile>, Vec<String>)>> {
        Box::pin(async { Ok((Vec::new(), Vec::new())) })
    }
    fn remove_outbox<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _run_id: &'a str,
        _names: &'a [String],
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async { Ok(()) })
    }
    fn read_video_files<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _run_id: &'a str,
        _req: &'a VideoFilesRequest,
    ) -> BoxFuture<'a, io::Result<Vec<VideoFile>>> {
        Box::pin(async { Err(io::Error::other("runner: host runs have no video jobs")) })
    }
    fn open_workspace_file<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        run_id: &'a str,
        rel: &'a str,
        limit: u64,
    ) -> BoxFuture<'a, io::Result<(ProcessReader, u64)>> {
        Box::pin(
            async move { open_local_workspace_file(&self.workspace_path(run_id)?, rel, limit) },
        )
    }
    /// Nothing to clean: processes die with the control service's jobs.
    fn cleanup<'a>(&'a self, _ctx: &'a CancellationToken) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    #[tokio::test]
    async fn runs_in_the_node_layout_and_never_removes_workspaces() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let b = HostWorkspaces::new(tmp.path());
        assert_eq!(b.name(), "host");
        let ws = tmp.path().join("workspaces").join("r1");
        assert_eq!(b.workspace_dir("r1"), ws.to_string_lossy());
        let ctx = CancellationToken::new();
        assert!(!b.has_workspace(&ctx, "r1").await.expect("has"));
        b.ensure_workspace(&ctx, "r1").await.expect("ensure");
        std::fs::write(ws.join("f.txt"), "hi").expect("write");
        b.remove_workspace(&ctx, "r1").await.expect("remove");
        assert!(ws.join("f.txt").exists(), "the node owns the workspace");
        // Harness names run as given (no stand-in lookup).
        let spec = ExecSpec {
            argv: vec!["sh".into(), "-c".into(), "pwd; cat f.txt".into()],
            ..ExecSpec::default()
        };
        let p = b.start(&ctx, "r1", spec).await.expect("start");
        let mut out = String::new();
        p.take_stdout()
            .expect("stdout")
            .read_to_string(&mut out)
            .await
            .expect("read");
        assert_eq!(p.wait().await.expect("wait"), 0);
        assert_eq!(
            out,
            format!("{}\nhi", ws.canonicalize().unwrap().to_string_lossy())
        );
        assert!(b.ensure_workspace(&ctx, "../x").await.is_err());
    }
}
