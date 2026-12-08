//! Persistent standalone dev-workspace VMs: a VM per workspace with its own
//! disks, a script runner and an interactive terminal.
//!
//! Ported from `server/internal/runner/microvm_dev_workspace.go`. Differences
//! from Go: disks come from the shared `create_disks`, which also sizes the Nix
//! disk after the test Docker disk under the in-memory driver (Go's dev path
//! always used the full-size template, which only matters to tests).

use std::collections::HashMap;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, DuplexStream, ReadBuf};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_guest_proto::ExecReq;

use super::microvm_backend::{MicroVm, guest_err, or_cancelled, stdin_pipe_closable, within};
use super::microvm_trust::apply_trust_env;
use super::sandbox_shared::{
    DevPty, DevWorkspaceBackend, HOME_PATH, ScriptOutcome, WORKSPACE_PATH,
};
use crate::microvm::driver::{BoxFuture, ByteStream};
use crate::microvm::{DriveSpec, Egress, EgressConfig, Vm, VmConfig};

/// Where `devworkspace.ProfilePath` puts the tools profile.
pub const DEV_PROFILE_PATH: &str = "/home/node/.local/share/vesper-dev/profile";
const DEV_TERMINAL_LANG: &str = "C.UTF-8";
const CONTAINER_PREFIX: &str = "microvm-dev-";
const MAX_SCRIPT_OUTPUT: usize = 4 << 20;

/// A dev workspace's running VM.
#[derive(Clone)]
pub struct DevWorkspaceVm {
    pub vm: Arc<dyn Vm>,
    /// Serves the VM's egress; dropped with it.
    _egress: Arc<Egress>,
}

/// Reads both streams to their ends into one buffer, keeping at most `limit`
/// bytes (but still draining past it so the guest never blocks).
pub(crate) async fn collect_output(
    stdout: Option<DuplexStream>,
    stderr: Option<DuplexStream>,
    limit: usize,
) -> Vec<u8> {
    let combined = Arc::new(StdMutex::new(Vec::<u8>::new()));
    let mut tasks = Vec::new();
    for r in [stdout, stderr].into_iter().flatten() {
        let (mut r, combined) = (r, combined.clone());
        tasks.push(tokio::spawn(async move {
            let mut buf = vec![0u8; 16 << 10];
            while let Ok(n) = r.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                let mut c = combined.lock().unwrap_or_else(|e| e.into_inner());
                if c.len() < limit {
                    c.extend_from_slice(&buf[..n]);
                }
            }
        }));
    }
    for t in tasks {
        let _ = t.await;
    }

    combined.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn dev_vm(b: &MicroVm, id: Uuid) -> Option<DevWorkspaceVm> {
    b.st.dev_vms
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .cloned()
}

/// An interactive terminal in a guest: reads the PTY's output, writes its
/// input.
pub(crate) struct GuestPty {
    rp: Arc<vesper_guest_proto::RemoteProcess<Box<dyn ByteStream>>>,
    out: DuplexStream,
    input: DuplexStream,
    close_stdin: CancellationToken,
    closed: AtomicBool,
    /// Called after the hang-up (a run's PTY releases its VM lease here).
    on_close: StdMutex<Option<BoxFuture<'static, ()>>>,
    /// Signal before closing stdin (the run PTY's order; the dev PTY's is the
    /// reverse).
    signal_first: bool,
}

impl GuestPty {
    pub(crate) fn new(
        mut rp: vesper_guest_proto::RemoteProcess<Box<dyn ByteStream>>,
        on_close: Option<BoxFuture<'static, ()>>,
        signal_first: bool,
    ) -> io::Result<GuestPty> {
        let out = rp
            .take_stdout()
            .ok_or_else(|| io::Error::other("microvm: pty has no output"))?;
        let close_stdin = CancellationToken::new();
        let input = stdin_pipe_closable(rp.stdin(), close_stdin.clone());
        Ok(GuestPty {
            rp: Arc::new(rp),
            out,
            input,
            close_stdin,
            closed: AtomicBool::new(false),
            on_close: StdMutex::new(on_close),
            signal_first,
        })
    }
}

impl AsyncRead for GuestPty {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.out).poll_read(cx, buf)
    }
}

impl AsyncWrite for GuestPty {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.input).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.input).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.input).poll_shutdown(cx)
    }
}

impl DevPty for GuestPty {
    fn resize<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        cols: i32,
        rows: i32,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async move {
            if cols <= 0 || rows <= 0 {
                return Ok(());
            }
            self.rp
                .resize((rows & 0xffff) as u16, (cols & 0xffff) as u16)
                .await
                .map_err(guest_err)
        })
    }

    fn close(&self) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async move {
            if self.closed.swap(true, Ordering::SeqCst) {
                return Ok(());
            }
            if self.signal_first {
                let _ = self.rp.signal(1).await; // SIGHUP
                self.close_stdin.cancel();
            } else {
                self.close_stdin.cancel();
                let _ = self.rp.signal(1).await; // SIGHUP
            }
            let hook = self
                .on_close
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(h) = hook {
                h.await;
            }
            Ok(())
        })
    }
}

/// The 16-bit terminal size Go's `uint16(cols)` gives, with a default for a
/// non-positive one.
pub(crate) fn term_size(cols: i32, rows: i32, default_cols: u16, default_rows: u16) -> (u16, u16) {
    let c = if cols > 0 {
        (cols & 0xffff) as u16
    } else {
        default_cols
    };
    let r = if rows > 0 {
        (rows & 0xffff) as u16
    } else {
        default_rows
    };
    (c, r)
}

impl MicroVm {
    fn dev_container_id(id: Uuid) -> String {
        format!("{CONTAINER_PREFIX}{id}")
    }

    fn dev_workspace_dir(&self, id: Uuid) -> io::Result<std::path::PathBuf> {
        if self.cfg.state_dir.as_os_str().is_empty() {
            return Err(io::Error::other("microvm: StateDir is required"));
        }
        Ok(self
            .cfg
            .state_dir
            .join("dev-workspaces")
            .join(id.to_string()))
    }

    /// The environment shared by dev workspace scripts and PTYs.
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

    /// Boots (or reuses) the workspace's VM and returns its container id.
    pub async fn ensure_dev_workspace_container(
        &self,
        ctx: &CancellationToken,
        workspace_id: Uuid,
    ) -> io::Result<String> {
        let existing = dev_vm(self, workspace_id);
        if let Some(dvm) = existing {
            let alive = within(Duration::from_secs(2), async {
                dvm.vm.client().ping().await.map(|_| ()).map_err(guest_err)
            })
            .await
            .is_ok();
            if alive {
                return Ok(Self::dev_container_id(workspace_id));
            }
            self.st
                .dev_vms
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&workspace_id);
            let _ = dvm.vm.stop().await;
        }

        let dir = self.dev_workspace_dir(workspace_id)?;
        self.create_disks(ctx, &dir).await?;
        let Some(driver) = &self.cfg.driver else {
            return Err(io::Error::other("microvm: Driver is required"));
        };

        let mut drives = vec![DriveSpec {
            path: self.cfg.rootfs_path.clone(),
            read_only: true,
        }];
        for f in ["workspace.ext4", "home.ext4", "docker.ext4", "nix.ext4"] {
            drives.push(DriveSpec {
                path: dir.join(f),
                read_only: false,
            });
        }
        if let Some(cs) = &self.cfg.cache_store {
            drives.extend(super::microvm_backend::cache_drives(cs));
        }

        let eg = Arc::new(Egress::new(EgressConfig {
            api_handler: self.api_handler(),
            cache_handler: self.cache_handler(),
            git_handler: self.cfg.git_handler.clone(),
            resolver: self.cfg.resolver.clone(),
            test_upstreams: self.cfg.test_upstreams.clone(),
            ..EgressConfig::default()
        }));
        let cpus = if self.cfg.cpus <= 0 { 2 } else { self.cfg.cpus };
        let mem_mb = if self.cfg.memory_mb <= 0 {
            2048
        } else {
            self.cfg.memory_mb
        };
        let vm = or_cancelled(
            ctx,
            driver.start(VmConfig {
                kernel_path: self.cfg.kernel_path.clone(),
                cpus: u32::try_from(cpus).unwrap_or(2),
                memory_bytes: u64::try_from(mem_mb).unwrap_or(0) << 20,
                drives,
                listeners: eg.listeners(),
                ..VmConfig::default()
            }),
        )
        .await?;
        let client = vm.client();
        self.trust_new_vm(&client).await;
        let nix_files: Vec<_> = self
            .nix_conf_file_write()
            .into_iter()
            .chain(self.nix_registry_file_write())
            .collect();
        if !nix_files.is_empty() {
            let wrote = or_cancelled(ctx, async {
                client.write_files(nix_files).await.map_err(guest_err)
            })
            .await;
            if let Err(e) = wrote {
                let _ = vm.stop().await;
                return Err(e);
            }
        }
        // nix-daemon reads nix.conf at start, so start it after the write above.
        let started = or_cancelled(ctx, async {
            client.start_nix_daemon().await.map_err(guest_err)
        })
        .await;
        if let Err(e) = started {
            let _ = vm.stop().await;
            return Err(e);
        }

        self.st
            .dev_vms
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(workspace_id, DevWorkspaceVm { vm, _egress: eg });
        Ok(Self::dev_container_id(workspace_id))
    }

    fn find_dev_vm(&self, container_id: &str) -> io::Result<DevWorkspaceVm> {
        let id_str = container_id
            .strip_prefix(CONTAINER_PREFIX)
            .unwrap_or(container_id);
        let ws_id = Uuid::parse_str(id_str).map_err(|e| {
            io::Error::other(format!(
                "invalid dev workspace container id {container_id:?}: {e}"
            ))
        })?;
        dev_vm(self, ws_id)
            .ok_or_else(|| io::Error::other(format!("dev workspace VM {ws_id} is not running")))
    }

    /// Runs `script` under `sh -c` in the workspace and returns its combined
    /// output and exit code (-1 when it couldn't run).
    pub async fn exec_dev_workspace_script(
        &self,
        ctx: &CancellationToken,
        container_id: &str,
        script: &str,
        env: &[String],
    ) -> ScriptOutcome {
        let fail = |output: String, code: i32, e: io::Error| ScriptOutcome {
            output,
            code,
            error: Some(e),
        };
        let dvm = match self.find_dev_vm(container_id) {
            Ok(d) => d,
            Err(e) => return fail(String::new(), -1, e),
        };
        let sctx = ctx.child_token();
        let mut env_map = self.dev_shell_env();
        for kv in env {
            if let Some((k, v)) = kv.split_once('=')
                && !k.is_empty()
            {
                env_map.insert(k.to_string(), v.to_string());
            }
        }
        let client = dvm.vm.client();
        let req = ExecReq {
            argv: vec!["sh".into(), "-c".into(), script.to_string()],
            env: env_map.into_iter().collect(),
            dir: WORKSPACE_PATH.to_string(),
            uid: 1000,
            gid: 1000,
            ..ExecReq::default()
        };
        let deadline = Duration::from_secs(15 * 60);
        let run = async {
            let mut rp = or_cancelled(&sctx, async {
                client.start_exec(&req).await.map_err(guest_err)
            })
            .await?;
            let _ = rp.stdin().close().await;
            let out = collect_output(rp.take_stdout(), rp.take_stderr(), MAX_SCRIPT_OUTPUT).await;
            Ok::<_, io::Error>((rp, out))
        };
        let (rp, out) = match tokio::time::timeout(deadline, run).await {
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

    pub async fn stop_dev_workspace_container(
        &self,
        ctx: &CancellationToken,
        workspace_id: Uuid,
    ) -> io::Result<()> {
        let dvm = self
            .st
            .dev_vms
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&workspace_id);
        let Some(dvm) = dvm else { return Ok(()) };
        let sctx = ctx.child_token();
        within(Duration::from_secs(10), or_cancelled(&sctx, dvm.vm.stop())).await
    }

    pub async fn open_dev_workspace_pty(
        &self,
        ctx: &CancellationToken,
        workspace_id: Uuid,
        cols: i32,
        rows: i32,
    ) -> io::Result<Box<dyn DevPty>> {
        self.ensure_dev_workspace_container(ctx, workspace_id)
            .await?;
        let dvm = dev_vm(self, workspace_id).ok_or_else(|| {
            io::Error::other(format!("dev workspace VM {workspace_id} is not running"))
        })?;
        let (r_cols, r_rows) = term_size(cols, rows, 80, 24);
        let mut env = self.dev_shell_env();
        env.insert("TERM".into(), "xterm-256color".into());
        let cmd = "if command -v tmux >/dev/null 2>&1; then exec tmux -u new-session -A -s main; fi; exec bash -l";
        let client = dvm.vm.client();
        let rp = or_cancelled(ctx, async {
            client
                .start_exec(&ExecReq {
                    argv: vec!["sh".into(), "-c".into(), cmd.to_string()],
                    env: env.into_iter().collect(),
                    dir: WORKSPACE_PATH.to_string(),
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
        .await?;
        Ok(Box::new(GuestPty::new(rp, None, false)?))
    }

    /// Stops every dev workspace VM.
    pub(crate) async fn cleanup_dev_workspaces(&self, ctx: &CancellationToken) {
        let list: Vec<DevWorkspaceVm> = self
            .st
            .dev_vms
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .map(|(_, v)| v)
            .collect();
        for dvm in list {
            let _ = or_cancelled(ctx, dvm.vm.stop()).await;
        }
    }
}

impl DevWorkspaceBackend for MicroVm {
    fn ensure_dev_workspace_container<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        workspace_id: Uuid,
    ) -> BoxFuture<'a, io::Result<String>> {
        Box::pin(MicroVm::ensure_dev_workspace_container(
            self,
            ctx,
            workspace_id,
        ))
    }

    fn exec_dev_workspace_script<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        container_id: &'a str,
        script: &'a str,
        env: &'a [String],
    ) -> BoxFuture<'a, ScriptOutcome> {
        Box::pin(MicroVm::exec_dev_workspace_script(
            self,
            ctx,
            container_id,
            script,
            env,
        ))
    }

    fn stop_dev_workspace_container<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        workspace_id: Uuid,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(MicroVm::stop_dev_workspace_container(
            self,
            ctx,
            workspace_id,
        ))
    }

    fn open_dev_workspace_pty<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        workspace_id: Uuid,
        cols: i32,
        rows: i32,
    ) -> BoxFuture<'a, io::Result<Box<dyn DevPty>>> {
        Box::pin(MicroVm::open_dev_workspace_pty(
            self,
            ctx,
            workspace_id,
            cols,
            rows,
        ))
    }
}

#[cfg(test)]
#[path = "microvm_dev_workspace_tests.rs"]
mod tests;
