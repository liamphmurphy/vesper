//! Stepping into a chat run's VM: an interactive terminal in its checkout and
//! quick non-interactive git commands.
//!
//! Ported from `server/internal/runner/microvm_step_into_run.go`.

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;
use vesper_guest_proto::{ExecReq, FileWrite, PORT_DISPLAY, StartDesktopReq};

use super::microvm_backend::{MicroVm, RunVm, guest_err, or_cancelled, path_clean, path_join};
use super::microvm_trust::apply_trust_env;
use super::sandbox_shared::{
    DevPty, HOME_PATH, RunPtyBackend, ScriptOutcome, WORKSPACE_PATH, WorktreeFileEntry,
    WorktreeFileWrite,
};
use super::terminal_shared::{
    DEV_PROFILE_PATH, DEV_TERMINAL_LANG, GuestPty, collect_output, term_size,
};
use super::worktree_sync::{is_reserved_sync_path, validate_sync_rel_path};
use crate::microvm::Vm;
use crate::microvm::driver::{BoxFuture, ByteStream};

const MAX_GIT_OUTPUT: usize = 256 << 10;

/// The guest directory a run's PTY or git command starts in: the workspace
/// root, or `repo_dir` under it (an absolute one is used as given).
pub fn resolve_run_work_dir(repo_dir: &str) -> String {
    let repo_dir = repo_dir.trim();
    if repo_dir.is_empty() || repo_dir == "." {
        return WORKSPACE_PATH.to_string();
    }
    if repo_dir.starts_with('/') {
        return path_clean(repo_dir);
    }
    path_clean(&path_join(WORKSPACE_PATH, repo_dir))
}

impl MicroVm {
    /// Environment for Step Into Run interactive PTY sessions.
    pub(crate) fn dev_shell_env(&self) -> HashMap<String, String> {
        let mut env: HashMap<String, String> = [
            ("HOME", HOME_PATH.to_string()),
            ("USER", "node".to_string()),
            ("LOGNAME", "node".to_string()),
            ("TMPDIR", "/tmp".to_string()),
            ("LANG", DEV_TERMINAL_LANG.to_string()),
            ("NIX_REMOTE", "daemon".to_string()),
            (
                "PATH",
                format!(
                    "{DEV_PROFILE_PATH}/bin:{HOME_PATH}/.nix-profile/bin:/usr/local/go/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/nix/var/nix/profiles/default/bin"
                ),
            ),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        self.apply_cache_env(&mut env);
        apply_trust_env(&self.cfg.extra_ca_certs, &mut env);
        env
    }

    async fn leased_vm(&self, rvm: &Arc<RunVm>) -> Option<Arc<dyn Vm>> {
        rvm.st.lock().await.vm.clone()
    }

    /// Attaches an interactive tmux/LazyVim PTY directly inside a chat run's
    /// microVM checkout, holding a VM reference until the PTY closes so the
    /// guest stays awake and at full memory while the person edits.
    pub async fn open_run_pty(
        &self,
        ctx: &CancellationToken,
        run_id: &str,
        work_dir: &str,
        cols: i32,
        rows: i32,
    ) -> io::Result<Box<dyn DevPty>> {
        let rvm = self.acquire_vm(ctx, run_id).await?;
        let Some(vm) = self.leased_vm(&rvm).await else {
            self.release_vm(&rvm).await;
            return Err(io::Error::other(format!(
                "run microVM {run_id} is not running"
            )));
        };
        let (r_cols, r_rows) = term_size(cols, rows, 120, 36);
        let mut env = self.dev_shell_env();
        env.insert("TERM".into(), "xterm-256color".into());
        env.insert("VESPER_STEP_INTO_RUN".into(), "1".into());
        let dir = resolve_run_work_dir(work_dir);

        let cmd = "if command -v tmux >/dev/null 2>&1; then exec tmux -u new-session -A -s vesper-run; fi; exec bash -l";
        let client = vm.client();
        let started = or_cancelled(ctx, async {
            client
                .start_exec(&ExecReq {
                    argv: vec!["sh".into(), "-c".into(), cmd.to_string()],
                    env: env.into_iter().collect(),
                    dir,
                    uid: 1000,
                    gid: 1000,
                    tty: true,
                    rows: r_rows,
                    cols: r_cols,
                    ..ExecReq::default()
                })
                .await
                .map_err(guest_err)
        })
        .await;
        let rp = match started {
            Ok(rp) => rp,
            Err(e) => {
                self.release_vm(&rvm).await;
                return Err(e);
            }
        };
        let b = self.clone();
        let release: BoxFuture<'static, ()> = Box::pin(async move { b.release_vm(&rvm).await });
        Ok(Box::new(GuestPty::new(rp, Some(release), true)?))
    }

    /// Lazily attaches a live `PORT_DISPLAY` stream to an already-running chat
    /// run microVM without ever spinning up a separate VM. Fails cleanly if
    /// the run VM is not running or does not have a desktop compositor installed.
    pub async fn open_run_display_stream(
        &self,
        ctx: &CancellationToken,
        run_id: &str,
        width: u32,
        height: u32,
        scale_x100: u16,
    ) -> io::Result<Box<dyn ByteStream>> {
        let vm = self.running_run_vm(run_id).await.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("run microVM {run_id} is not currently running"),
            )
        })?;
        let req = StartDesktopReq {
            width: if width == 0 { 1280 } else { width },
            height: if height == 0 { 800 } else { height },
            scale_x100: if scale_x100 == 0 { 200 } else { scale_x100 },
            session_cmd: String::new(),
        };
        or_cancelled(ctx, async {
            vm.client().start_desktop(&req).await.map_err(guest_err)
        })
        .await?;
        or_cancelled(ctx, async {
            tokio::time::timeout(Duration::from_secs(5), vm.dial_vsock(PORT_DISPLAY))
                .await
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::TimedOut, "timed out dialing PORT_DISPLAY")
                })?
        })
        .await
    }

    /// Runs a short non-interactive git command inside the chat run's microVM
    /// checkout (for checkpointing base_sha, computing human diffs, or
    /// reverting edits) and releases the VM lease immediately on completion.
    pub async fn exec_run_git(
        &self,
        ctx: &CancellationToken,
        run_id: &str,
        work_dir: &str,
        script: &str,
    ) -> ScriptOutcome {
        let fail = |output: String, code: i32, e: io::Error| ScriptOutcome {
            output,
            code,
            error: Some(e),
        };
        let rvm = match self.acquire_vm(ctx, run_id).await {
            Ok(r) => r,
            Err(e) => return fail(String::new(), -1, e),
        };
        let out = self
            .exec_run_git_leased(ctx, &rvm, run_id, work_dir, script)
            .await;
        self.release_vm(&rvm).await;
        out
    }

    async fn exec_run_git_leased(
        &self,
        ctx: &CancellationToken,
        rvm: &Arc<RunVm>,
        run_id: &str,
        work_dir: &str,
        script: &str,
    ) -> ScriptOutcome {
        let fail = |output: String, code: i32, e: io::Error| ScriptOutcome {
            output,
            code,
            error: Some(e),
        };
        let Some(vm) = self.leased_vm(rvm).await else {
            return fail(
                String::new(),
                -1,
                io::Error::other(format!("run microVM {run_id} is not running")),
            );
        };
        let client = vm.client();
        let req = ExecReq {
            argv: vec!["sh".into(), "-c".into(), script.to_string()],
            env: self.dev_shell_env().into_iter().collect(),
            dir: resolve_run_work_dir(work_dir),
            uid: 1000,
            gid: 1000,
            ..ExecReq::default()
        };
        let sctx = ctx.child_token();
        let run = async {
            let mut rp = or_cancelled(&sctx, async {
                client.start_exec(&req).await.map_err(guest_err)
            })
            .await?;
            let _ = rp.stdin().close().await;
            let out = collect_output(rp.take_stdout(), rp.take_stderr(), MAX_GIT_OUTPUT).await;
            Ok::<_, io::Error>((rp, out))
        };
        let (rp, out) = match tokio::time::timeout(Duration::from_secs(20), run).await {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => return fail(String::new(), -1, e),
            Err(_) => {
                return fail(
                    String::new(),
                    -1,
                    io::Error::other("context deadline exceeded"),
                );
            }
        };
        let text = String::from_utf8_lossy(&out).into_owned();
        match rp.wait().await {
            Err(e) => fail(text, -1, guest_err(e)),
            Ok(ex) if !ex.error.is_empty() && ex.code == 0 => {
                fail(text, 1, io::Error::other(ex.error))
            }
            Ok(ex) => ScriptOutcome {
                output: text,
                code: i32::try_from(ex.code).unwrap_or(-1),
                error: None,
            },
        }
    }

    /// Walks regular files inside the chat run's microVM worktree, excluding
    /// reserved metadata directories (`.git`, `.vesper-run`, `.lazyagents`).
    pub async fn walk_run_worktree(
        &self,
        ctx: &CancellationToken,
        run_id: &str,
        work_dir: &str,
    ) -> io::Result<Vec<WorktreeFileEntry>> {
        let rvm = self.acquire_vm(ctx, run_id).await?;
        let res = async {
            let vm = self
                .leased_vm(&rvm)
                .await
                .ok_or_else(|| io::Error::other(format!("run microVM {run_id} is not running")))?;
            let root = resolve_run_work_dir(work_dir);
            let entries = or_cancelled(ctx, async {
                vm.client().walk_dir(&root, 0).await.map_err(guest_err)
            })
            .await?;
            let mut out = Vec::new();
            for e in entries {
                if e.is_dir {
                    continue;
                }
                let rel = e.rel.trim_start_matches("./").trim_start_matches('/');
                if rel.is_empty() || is_reserved_sync_path(rel) {
                    continue;
                }
                if validate_sync_rel_path(rel).is_err() {
                    continue;
                }
                out.push(WorktreeFileEntry {
                    path: rel.to_string(),
                    size: u64::try_from(e.size).unwrap_or(0),
                    mode: e.mode,
                    mod_time_unix_ns: e.mod_time_unix_ns,
                });
            }
            Ok(out)
        }
        .await;
        self.release_vm(&rvm).await;
        res
    }

    /// Reads one relative file from the chat run's microVM worktree.
    pub async fn read_run_worktree_file(
        &self,
        ctx: &CancellationToken,
        run_id: &str,
        work_dir: &str,
        rel_path: &str,
        limit: usize,
    ) -> io::Result<Vec<u8>> {
        let rel = validate_sync_rel_path(rel_path)
            .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;
        let rvm = self.acquire_vm(ctx, run_id).await?;
        let res = async {
            let vm = self
                .leased_vm(&rvm)
                .await
                .ok_or_else(|| io::Error::other(format!("run microVM {run_id} is not running")))?;
            let root = resolve_run_work_dir(work_dir);
            let full = path_clean(&path_join(&root, &rel));
            let lim = i64::try_from(limit).unwrap_or(i64::MAX);
            or_cancelled(ctx, async {
                vm.client().read_file(&full, lim).await.map_err(guest_err)
            })
            .await
        }
        .await;
        self.release_vm(&rvm).await;
        res
    }

    /// Writes a batch of files into the chat run's microVM worktree as uid/gid 1000.
    pub async fn write_run_worktree_files(
        &self,
        ctx: &CancellationToken,
        run_id: &str,
        work_dir: &str,
        files: Vec<WorktreeFileWrite>,
    ) -> io::Result<()> {
        if files.is_empty() {
            return Ok(());
        }
        let root = resolve_run_work_dir(work_dir);
        let mut guest_files = Vec::with_capacity(files.len());
        for f in files {
            let rel = validate_sync_rel_path(&f.path)
                .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;
            let full = path_clean(&path_join(&root, &rel));
            guest_files.push(FileWrite {
                path: full,
                data: f.data,
                mode: if f.mode == 0 { 0o644 } else { f.mode & 0o777 },
                uid: 1000,
                gid: 1000,
            });
        }
        let rvm = self.acquire_vm(ctx, run_id).await?;
        let res = async {
            let vm = self
                .leased_vm(&rvm)
                .await
                .ok_or_else(|| io::Error::other(format!("run microVM {run_id} is not running")))?;
            or_cancelled(ctx, async {
                vm.client()
                    .write_files(guest_files)
                    .await
                    .map_err(guest_err)
            })
            .await
        }
        .await;
        self.release_vm(&rvm).await;
        res
    }

    /// Deletes a batch of relative paths from the chat run's microVM worktree.
    pub async fn delete_run_worktree_files(
        &self,
        ctx: &CancellationToken,
        run_id: &str,
        work_dir: &str,
        rel_paths: Vec<String>,
    ) -> io::Result<()> {
        if rel_paths.is_empty() {
            return Ok(());
        }
        let root = resolve_run_work_dir(work_dir);
        let mut full_paths = Vec::with_capacity(rel_paths.len());
        for p in rel_paths {
            let rel = validate_sync_rel_path(&p)
                .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;
            full_paths.push(path_clean(&path_join(&root, &rel)));
        }
        let rvm = self.acquire_vm(ctx, run_id).await?;
        let res = async {
            let vm = self
                .leased_vm(&rvm)
                .await
                .ok_or_else(|| io::Error::other(format!("run microVM {run_id} is not running")))?;
            or_cancelled(ctx, async {
                vm.client()
                    .unlink_paths(full_paths, false)
                    .await
                    .map_err(guest_err)
            })
            .await
        }
        .await;
        self.release_vm(&rvm).await;
        res
    }
}

impl RunPtyBackend for MicroVm {
    fn open_run_pty<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        work_dir: &'a str,
        cols: i32,
        rows: i32,
    ) -> BoxFuture<'a, io::Result<Box<dyn DevPty>>> {
        Box::pin(MicroVm::open_run_pty(
            self, ctx, run_id, work_dir, cols, rows,
        ))
    }

    fn exec_run_git<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        work_dir: &'a str,
        script: &'a str,
    ) -> BoxFuture<'a, ScriptOutcome> {
        Box::pin(MicroVm::exec_run_git(self, ctx, run_id, work_dir, script))
    }

    fn open_run_display_stream<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        width: u32,
        height: u32,
        scale_x100: u16,
    ) -> BoxFuture<'a, io::Result<Box<dyn ByteStream>>> {
        Box::pin(MicroVm::open_run_display_stream(
            self, ctx, run_id, width, height, scale_x100,
        ))
    }

    fn walk_run_worktree<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        work_dir: &'a str,
    ) -> BoxFuture<'a, io::Result<Vec<WorktreeFileEntry>>> {
        Box::pin(MicroVm::walk_run_worktree(self, ctx, run_id, work_dir))
    }

    fn read_run_worktree_file<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        work_dir: &'a str,
        rel_path: &'a str,
        limit: usize,
    ) -> BoxFuture<'a, io::Result<Vec<u8>>> {
        Box::pin(MicroVm::read_run_worktree_file(
            self, ctx, run_id, work_dir, rel_path, limit,
        ))
    }

    fn write_run_worktree_files<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        work_dir: &'a str,
        files: Vec<WorktreeFileWrite>,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(MicroVm::write_run_worktree_files(
            self, ctx, run_id, work_dir, files,
        ))
    }

    fn delete_run_worktree_files<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        work_dir: &'a str,
        rel_paths: Vec<String>,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(MicroVm::delete_run_worktree_files(
            self, ctx, run_id, work_dir, rel_paths,
        ))
    }
}

#[cfg(test)]
#[path = "microvm_step_into_run_tests.rs"]
mod tests;
