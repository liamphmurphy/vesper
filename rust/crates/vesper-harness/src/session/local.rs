//! Spawns harness processes on this machine (the Go fake backend's job).

use std::path::{Component, Path, PathBuf};
use std::process::Stdio;

use futures_util::future::BoxFuture;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::watch;

use super::{ProcessHandle, SpawnedProcess, Spawner};
use crate::core::{HarnessError, Invocation};

/// Starts harness processes with tokio, each in its own process group.
#[derive(Clone, Debug)]
pub struct LocalSpawner {
    /// Pass this process's environment to the child under `inv.env` (Go's
    /// fake backend does); false gives the child `inv.env` alone.
    pub inherit_env: bool,
}

impl Default for LocalSpawner {
    fn default() -> Self {
        LocalSpawner { inherit_env: true }
    }
}

/// `rel` under `root`, refusing absolute paths and `..` that would escape it.
fn contained(root: &Path, rel: &str) -> Result<PathBuf, HarnessError> {
    let mut out = root.to_path_buf();
    let mut depth = 0usize;
    for c in Path::new(rel).components() {
        match c {
            Component::Normal(p) => {
                out.push(p);
                depth += 1;
            }
            Component::CurDir => {}
            Component::ParentDir if depth > 0 => {
                out.pop();
                depth -= 1;
            }
            _ => {
                return Err(HarnessError::Spawn(format!(
                    "file {rel:?} escapes the workspace"
                )));
            }
        }
    }
    if depth == 0 {
        return Err(HarnessError::Spawn(format!(
            "file {rel:?} escapes the workspace"
        )));
    }
    Ok(out)
}

async fn write_files(root: &Path, inv: &Invocation) -> Result<(), HarnessError> {
    for (rel, data) in &inv.files {
        let path = contained(root, rel)?;
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        // Generated files carry tokens and policy config: owner-only, as Go
        // writes them.
        let mut f = tokio::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)
            .await?;
        f.write_all(data).await?;
        f.flush().await?;
    }
    Ok(())
}

impl Spawner for LocalSpawner {
    fn spawn<'a>(
        &'a self,
        inv: &'a Invocation,
        dir: &'a str,
    ) -> BoxFuture<'a, Result<SpawnedProcess, HarnessError>> {
        Box::pin(async move {
            let root = Path::new(dir);
            if !root.is_absolute() {
                return Err(HarnessError::Spawn(format!(
                    "working directory {dir:?} is not absolute"
                )));
            }
            let Some((program, args)) = inv.argv.split_first() else {
                return Err(HarnessError::Spawn("empty argv".into()));
            };
            write_files(root, inv).await?;
            let mut cmd = Command::new(program);
            cmd.args(args)
                .current_dir(root)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                // Its own group, so signals reach every process the CLI starts.
                .process_group(0)
                .kill_on_drop(true);
            if !self.inherit_env {
                cmd.env_clear();
            }
            cmd.envs(&inv.env);
            let mut child = cmd
                .spawn()
                .map_err(|e| HarnessError::Spawn(format!("{program}: {e}")))?;
            let pid = child.id().and_then(|p| i32::try_from(p).ok());
            let (Some(stdin), Some(stdout), Some(stderr), Some(pid)) = (
                child.stdin.take(),
                child.stdout.take(),
                child.stderr.take(),
                pid,
            ) else {
                let _ = child.start_kill();
                return Err(HarnessError::Spawn(format!("{program}: no pipes or pid")));
            };
            let (tx, rx) = watch::channel(None);
            // The waiter owns the child so `kill` and `interrupt` never wait
            // behind `wait`; they signal the group by pid instead.
            tokio::spawn(async move {
                let status = child
                    .wait()
                    .await
                    .map(|s| s.code().unwrap_or(-1))
                    .map_err(|e| e.to_string());
                let _ = tx.send(Some(status));
            });
            Ok(SpawnedProcess {
                stdin: Box::new(stdin),
                stdout: Box::new(stdout),
                stderr: Box::new(stderr),
                handle: Box::new(LocalProcess { pid, exit: rx }),
            })
        })
    }
}

type ExitStatus = Option<Result<i32, String>>;

struct LocalProcess {
    pid: i32,
    exit: watch::Receiver<ExitStatus>,
}

impl LocalProcess {
    fn signal(&self, sig: libc::c_int) -> Result<(), HarnessError> {
        // Once reaped, the pid (and group id) may belong to someone else.
        if self.exit.borrow().is_some() {
            return Ok(());
        }
        // SAFETY: kill(2) takes plain integers and touches no memory; a
        // negative pid addresses the child's own process group.
        let rc = unsafe { libc::kill(-self.pid, sig) };
        if rc == 0 {
            return Ok(());
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ESRCH) {
            return Ok(()); // already gone
        }
        Err(err.into())
    }
}

impl ProcessHandle for LocalProcess {
    fn interrupt(&self) -> Result<(), HarnessError> {
        self.signal(libc::SIGINT)
    }

    fn kill(&self) -> Result<(), HarnessError> {
        self.signal(libc::SIGKILL)
    }

    fn wait(&self) -> BoxFuture<'_, Result<i32, HarnessError>> {
        let mut rx = self.exit.clone();
        Box::pin(async move {
            let status = rx
                .wait_for(Option::is_some)
                .await
                .map_err(|_| HarnessError::Spawn("process waiter ended without a status".into()))?
                .clone();
            match status {
                Some(Ok(code)) => Ok(code),
                Some(Err(e)) => Err(HarnessError::Spawn(e)),
                None => Err(HarnessError::Spawn(
                    "process waiter ended without a status".into(),
                )),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contained_paths() {
        let root = Path::new("/ws");
        assert_eq!(
            contained(root, ".vesper-run/a.md").unwrap(),
            PathBuf::from("/ws/.vesper-run/a.md")
        );
        assert_eq!(contained(root, "a/../b").unwrap(), PathBuf::from("/ws/b"));
        for bad in ["../x", "/etc/passwd", "a/../../x", ".", ""] {
            assert!(contained(root, bad).is_err(), "{bad}");
        }
    }
}
