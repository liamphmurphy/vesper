//! Utility microVMs: sign-in CLIs, model listings and usage probes, each in a
//! throwaway VM with only the agent image (no workspace or home disk), so
//! `/home/node` lives on tmpfs and is wiped when the VM stops.
//!
//! These are inherent methods ([`MicroVm::start_login`], [`MicroVm::list_models`],
//! [`MicroVm::probe_usage`]) and [`LoginSpec`]/[`LoginProcess`] stand in for the sign-in types.
//!
//! A CLI that never answers can't hold the VM up: the converse is abandoned when the
//! deadline or `ctx` ends, so the VM is torn down on time.

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio_util::sync::CancellationToken;
use vesper_guest_proto::ExecReq;
use vesper_harness::agentdef::{HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX};

use super::auth_sync::AuthHarness;
use super::backend::{CLAUDE_OAUTH_ENV, ProcessReader, ProcessWriter};
use super::microvm_backend::{
    MicroVm, guest_err, or_cancelled, path_clean, path_join, stdin_writer, within,
};
use super::microvm_trust::apply_trust_env;
use super::sandbox_shared::HOME_PATH;
use crate::chatmodels::{
    Model, claude_oauth_token, discovery_argv, list_over_stdio, parse_antigravity_auth,
    parse_claude_auth, parse_codex_auth,
};
use crate::microvm::driver::BoxFuture;
use crate::microvm::{Egress, EgressConfig, Vm, VmConfig};
use crate::usage::{ProbeError, Snapshot, converse};

/// Caps the utility VMs listing models at once (`maxConcurrentListings`).
pub const MAX_CONCURRENT_LISTINGS: usize = 4;
/// Caps the utility VMs checking usage at once (`maxConcurrentUsageChecks`).
pub const MAX_CONCURRENT_USAGE_CHECKS: usize = 2;
/// Bounds a model listing (`listModelsTimeout`).
pub const LIST_MODELS_TIMEOUT: Duration = Duration::from_secs(60);
/// Bounds a usage probe, VM start included (`probeUsageTimeout`).
pub const PROBE_USAGE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long the CLI gets to exit after its stdin closes (`listExitWait`).
pub const LIST_EXIT_WAIT: Duration = Duration::from_secs(5);
const STDERR_LIMIT: usize = 64 << 10;

/// What a sign-in CLI needs to start.
#[derive(Debug, Clone, Default)]
pub struct LoginSpec {
    pub name: String,
    pub label: String,
    pub argv: Vec<String>,
    pub env: HashMap<String, String>,
    /// Gives the CLI a terminal the runner can type into (Claude's
    /// setup-token reads the pasted code from one).
    pub tty: bool,
}

/// A sign-in CLI in a throwaway VM.
pub trait LoginProcess: Send + Sync {
    /// Stdout and stderr together; handed out once.
    fn take_output(&self) -> Option<ProcessReader>;
    /// The terminal input; `None` without a TTY, and after the first call.
    fn take_input(&self) -> Option<ProcessWriter>;
    fn wait(&self) -> BoxFuture<'_, io::Result<i32>>;
    /// Reads a file the CLI wrote, after it exited and before `close`.
    fn read_file<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        file: &'a str,
    ) -> BoxFuture<'a, io::Result<Vec<u8>>>;
    fn kill(&self) -> io::Result<()>;
    fn close(&self) -> BoxFuture<'_, ()>;
    /// This process as a reader of home files, when it is one.
    fn home_files_reader(&self) -> Option<&dyn HomeFilesReader> {
        None
    }
}

/// Captures what an Antigravity login wrote under the home (`homeFilesReader`).
pub trait HomeFilesReader: Send + Sync {
    /// Files under `/home/node` that `keep(rel, size)` accepts.
    fn read_home_files<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        keep: &'a (dyn Fn(&str, i64) -> bool + Send + Sync),
    ) -> BoxFuture<'a, io::Result<HashMap<String, Vec<u8>>>>;
}

/// Collapses a CLI's stderr into one line (`cleanCLIStderr`): the last
/// carriage-return segment of each line, blanks dropped, joined with "; ".
pub fn clean_cli_stderr(raw: &str) -> String {
    raw.split('\n')
        .map(|line| line.rsplit('\r').next().unwrap_or(line).trim())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("; ")
}

pub(crate) fn limit_str(r: Option<DuplexStream>, limit: usize) -> tokio::task::JoinHandle<Vec<u8>> {
    tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(mut r) = r {
            // Keep draining past the cap so the guest never blocks on stderr.
            let mut chunk = [0u8; 8192];
            while let Ok(n) = r.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                let rem = limit.saturating_sub(buf.len());
                buf.extend_from_slice(&chunk[..n.min(rem)]);
            }
        }
        buf
    })
}

impl MicroVm {
    /// Starts a minimal ephemeral microVM with only the agent image.
    async fn boot_utility_vm(
        &self,
        ctx: &CancellationToken,
    ) -> io::Result<(Arc<dyn Vm>, Arc<Egress>)> {
        let Some(driver) = &self.cfg.driver else {
            return Err(io::Error::other("microvm: Driver is required"));
        };
        let eg = Arc::new(Egress::new(EgressConfig {
            cache_handler: self.cache_handler(),
            resolver: self.cfg.resolver.clone(),
            test_upstreams: self.cfg.test_upstreams.clone(),
            ..EgressConfig::default()
        }));
        let vm = or_cancelled(
            ctx,
            driver.start(VmConfig {
                kernel_path: self.cfg.kernel_path.clone(),
                cpus: 1,
                memory_bytes: 512 << 20,
                drives: vec![crate::microvm::DriveSpec {
                    path: self.cfg.rootfs_path.clone(),
                    read_only: true,
                }],
                listeners: eg.listeners(),
                ..VmConfig::default()
            }),
        )
        .await?;
        self.trust_new_vm(&vm.client()).await;
        Ok((vm, eg))
    }

    fn utility_base_env(&self, extra: &HashMap<String, String>) -> HashMap<String, String> {
        let mut env: HashMap<String, String> = [
            ("HOME", HOME_PATH.to_string()),
            ("USER", "node".to_string()),
            ("LOGNAME", "node".to_string()),
            ("TMPDIR", "/tmp".to_string()),
            (
                "PATH",
                format!(
                    "{HOME_PATH}/.nix-profile/bin:/usr/local/go/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/nix/var/nix/profiles/default/bin"
                ),
            ),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        apply_trust_env(&self.cfg.extra_ca_certs, &mut env);
        env.extend(extra.iter().map(|(k, v)| (k.clone(), v.clone())));
        env
    }

    /// Runs a sign-in CLI in a throwaway VM.
    pub async fn start_login(
        &self,
        ctx: &CancellationToken,
        spec: LoginSpec,
    ) -> io::Result<Box<dyn LoginProcess>> {
        let (vm, eg) = self.boot_utility_vm(ctx).await?;

        let mut env = self.utility_base_env(&spec.env);
        if spec.tty {
            env.entry("TERM".to_string())
                .or_insert_with(|| "xterm-256color".to_string());
        }

        let client = vm.client();
        let started = or_cancelled(ctx, async {
            client
                .start_exec(&ExecReq {
                    argv: spec.argv.clone(),
                    env: env.into_iter().collect(),
                    dir: HOME_PATH.to_string(),
                    uid: 1000,
                    gid: 1000,
                    tty: spec.tty,
                    rows: 24,
                    cols: 120,
                    ..ExecReq::default()
                })
                .await
                .map_err(guest_err)
        })
        .await;
        let mut rp = match started {
            Ok(rp) => rp,
            Err(e) => {
                let _ = vm.stop().await;
                drop(eg);
                return Err(e);
            }
        };

        // Stdout and stderr share one pipe; it ends when both have.
        let (out_r, mut out_w) = tokio::io::duplex(64 << 10);
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(16);
        for src in [rp.take_stdout(), rp.take_stderr()].into_iter().flatten() {
            let (mut src, tx) = (src, tx.clone());
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                while let Ok(n) = src.read(&mut buf).await {
                    if n == 0 || tx.send(buf[..n].to_vec()).await.is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        tokio::spawn(async move {
            while let Some(chunk) = rx.recv().await {
                if out_w.write_all(&chunk).await.is_err() {
                    break;
                }
            }
        });
        let mut stdin = rp.stdin();
        let input = if spec.tty {
            Some(stdin_writer(stdin))
        } else {
            let _ = stdin.close().await;
            None
        };
        Ok(Box::new(MicroVmLoginProc {
            vm,
            _egress: eg,
            rp: Arc::new(rp),
            out: StdMutex::new(Some(Box::new(out_r))),
            input: StdMutex::new(input),
            closed: AtomicBool::new(false),
        }))
    }
}

/// A sign-in CLI running in a utility VM.
struct MicroVmLoginProc {
    vm: Arc<dyn Vm>,
    /// Serves the VM's egress; dropped with the process.
    _egress: Arc<Egress>,
    rp: Arc<vesper_guest_proto::RemoteProcess<Box<dyn crate::microvm::ByteStream>>>,
    out: StdMutex<Option<ProcessReader>>,
    input: StdMutex<Option<ProcessWriter>>,
    closed: AtomicBool,
}

fn guest_path(file: &str) -> String {
    if file.starts_with('/') {
        path_clean(file)
    } else {
        path_join(HOME_PATH, file)
    }
}

impl LoginProcess for MicroVmLoginProc {
    fn take_output(&self) -> Option<ProcessReader> {
        self.out.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    fn take_input(&self) -> Option<ProcessWriter> {
        self.input.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    fn wait(&self) -> BoxFuture<'_, io::Result<i32>> {
        Box::pin(async move {
            let ex = self.rp.wait().await.map_err(guest_err)?;
            if !ex.error.is_empty() && ex.code == 0 {
                return Err(io::Error::other(ex.error));
            }
            Ok(i32::try_from(ex.code).unwrap_or(-1))
        })
    }

    fn read_file<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        file: &'a str,
    ) -> BoxFuture<'a, io::Result<Vec<u8>>> {
        Box::pin(async move {
            let client = self.vm.client();
            or_cancelled(ctx, async {
                client
                    .read_file(&guest_path(file), 2 << 20)
                    .await
                    .map_err(guest_err)
            })
            .await
        })
    }

    fn home_files_reader(&self) -> Option<&dyn HomeFilesReader> {
        Some(self)
    }

    fn kill(&self) -> io::Result<()> {
        let rp = self.rp.clone();
        tokio::spawn(async move {
            if let Err(e) = rp.kill(vesper_guest_proto::KILL_GRACE).await {
                tracing::warn!(err = %e, "microvm: kill login process");
            }
        });
        Ok(())
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if self.closed.swap(true, Ordering::SeqCst) {
                return;
            }
            let _ = self.rp.stdin().close().await;
            let _ = self.rp.signal(9).await;
            let _ = within(Duration::from_secs(5), self.vm.stop()).await;
        })
    }
}

impl HomeFilesReader for MicroVmLoginProc {
    fn read_home_files<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        keep: &'a (dyn Fn(&str, i64) -> bool + Send + Sync),
    ) -> BoxFuture<'a, io::Result<HashMap<String, Vec<u8>>>> {
        Box::pin(async move {
            let client = self.vm.client();
            let entries = or_cancelled(ctx, async {
                client.walk_dir(HOME_PATH, 0).await.map_err(guest_err)
            })
            .await?;
            let mut files = HashMap::new();
            for ent in entries {
                if ent.is_dir {
                    continue;
                }
                let rel = ent.rel.trim_start_matches('/');
                if rel.is_empty() || rel == "." || !keep(rel, ent.size) {
                    continue;
                }
                let read = or_cancelled(ctx, async {
                    client
                        .read_file(&path_join(HOME_PATH, rel), ent.size + 1)
                        .await
                        .map_err(guest_err)
                })
                .await;
                if let Ok(data) = read {
                    files.insert(rel.to_string(), data);
                }
            }
            Ok(files)
        })
    }
}

impl MicroVm {
    /// Lists the models a plan login offers, in a throwaway VM running the
    /// harness's discovery CLI. `codex_scope` is where a refreshed login is
    /// stored.
    pub async fn list_models(
        &self,
        ctx: &CancellationToken,
        harness: &str,
        login: &str,
        codex_scope: &str,
    ) -> Result<Vec<Model>, String> {
        let argv = discovery_argv(harness).map_err(|e| e.to_string())?;
        let _permit = tokio::select! {
            p = self.st.list_sem.acquire() => p.map_err(|e| e.to_string())?,
            () = ctx.cancelled() => return Err("context canceled".into()),
        };
        let timeout = if self.cfg.models_timeout.is_zero() {
            LIST_MODELS_TIMEOUT
        } else {
            self.cfg.models_timeout
        };
        let h = harness.to_string();
        self.converse_utility_cli(
            ctx,
            timeout,
            harness,
            login,
            codex_scope,
            argv,
            move |mut input, out| async move {
                list_over_stdio(&h, &mut input, out)
                    .await
                    .map_err(|e| e.to_string())
            },
        )
        .await
    }

    /// Reads a plan login's allowance in a throwaway VM running the harness's
    /// usage CLI.
    pub async fn probe_usage(
        &self,
        ctx: &CancellationToken,
        harness: &str,
        login: &str,
        codex_scope: &str,
    ) -> Result<Snapshot, ProbeError> {
        let argv = crate::usage::argv(harness)?;
        let _permit = tokio::select! {
            p = self.st.usage_sem.acquire() => p.map_err(|e| ProbeError::Failed(e.to_string()))?,
            () = ctx.cancelled() => return Err(ProbeError::Failed("context canceled".into())),
        };
        let timeout = if self.cfg.usage_timeout.is_zero() {
            PROBE_USAGE_TIMEOUT
        } else {
            self.cfg.usage_timeout
        };
        let h = harness.to_string();

        self.converse_utility_cli(
            ctx,
            timeout,
            harness,
            login,
            codex_scope,
            argv,
            move |input, out| async move { Ok(converse(&h, input, out).await) },
        )
        .await
        .map_err(ProbeError::Failed)?
    }

    /// Runs `argv` in a utility VM with the harness's login in place, hands its
    /// stdin/stdout to `converse`, then reads back any refreshed Claude, Codex
    /// or Antigravity login before the VM goes (persisting it and pushing it to
    /// any active run VMs). A failed converse carries the CLI's stderr.
    #[allow(clippy::too_many_arguments)]
    async fn converse_utility_cli<T, F, Fut>(
        &self,
        ctx: &CancellationToken,
        timeout: Duration,
        harness: &str,
        login: &str,
        codex_scope: &str,
        argv: Vec<String>,
        converse: F,
    ) -> Result<T, String>
    where
        F: FnOnce(ProcessWriter, BufReader<DuplexStream>) -> Fut,
        Fut: std::future::Future<Output = Result<T, String>>,
    {
        let ctx = ctx.child_token();
        let deadline = tokio::time::Instant::now() + timeout;
        // Serialize concurrent utility VMs (usage probes / model listings) for
        // the same `(scope, harness)` so they don't race on a rotating refresh
        // token; chat/run VMs never block on this lock.
        let auth_harness = utility_auth_harness(harness, login);
        let _utility_guard = if let Some(ah) = auth_harness {
            tokio::select! {
                g = self.st.auth_sync.lock_utility(codex_scope, ah) => g,
                () = ctx.cancelled() => return Err("context canceled".to_string()),
                () = tokio::time::sleep_until(deadline) => return Err("context deadline exceeded".to_string()),
            }
        } else {
            None
        };
        let (vm, eg) = tokio::time::timeout_at(deadline, self.boot_utility_vm(&ctx))
            .await
            .map_err(|_| "context deadline exceeded".to_string())?
            .map_err(|e| e.to_string())?;
        let res = self
            .converse_in_vm(
                &ctx,
                deadline,
                &vm,
                harness,
                login,
                codex_scope,
                argv,
                converse,
            )
            .await;
        let _ = within(Duration::from_secs(5), vm.stop()).await;
        drop(eg);
        res
    }

    #[allow(clippy::too_many_arguments)]
    async fn converse_in_vm<T, F, Fut>(
        &self,
        ctx: &CancellationToken,
        deadline: tokio::time::Instant,
        vm: &Arc<dyn Vm>,
        harness: &str,
        login: &str,
        codex_scope: &str,
        argv: Vec<String>,
        converse: F,
    ) -> Result<T, String>
    where
        F: FnOnce(ProcessWriter, BufReader<DuplexStream>) -> Fut,
        Fut: std::future::Future<Output = Result<T, String>>,
    {
        let mut env = self.utility_base_env(&HashMap::new());
        let mut writes = Vec::new();
        let mut effective_auth: Option<(AuthHarness, String)> = None;
        if harness == HARNESS_CLAUDE_CODE && claude_oauth_token(login) {
            env.insert(CLAUDE_OAUTH_ENV.to_string(), login.to_string());
        } else if let Some(ah) = utility_auth_harness(harness, login) {
            let hooks = self.auth_hooks(ah);
            let effective = self
                .st
                .auth_sync
                .prepare_auth(codex_scope, ah, login.to_string(), &hooks)
                .await;
            if let Ok(fw) = ah.file_writes(&effective) {
                writes.extend(fw);
                effective_auth = Some((ah, effective));
            }
        }

        let client = vm.client();
        let req = ExecReq {
            argv,
            env: env.into_iter().collect(),
            dir: HOME_PATH.to_string(),
            uid: 1000,
            gid: 1000,
            files: writes,
            ..ExecReq::default()
        };
        let mut rp = tokio::time::timeout_at(
            deadline,
            or_cancelled(ctx, async {
                client.start_exec(&req).await.map_err(guest_err)
            }),
        )
        .await
        .map_err(|_| "context deadline exceeded".to_string())?
        .map_err(|e| e.to_string())?;

        let stderr_task = limit_str(rp.take_stderr(), STDERR_LIMIT);
        let mut stdin = rp.stdin();
        let input: ProcessWriter = if utility_prints_only(harness) {
            let _ = stdin.close().await;
            Box::new(tokio::io::sink())
        } else {
            stdin_writer(stdin)
        };
        let out = BufReader::new(rp.take_stdout().ok_or("no stdout")?);

        let conversed = tokio::select! {
            r = converse(input, out) => r,
            () = ctx.cancelled() => Err("context canceled".to_string()),
            () = tokio::time::sleep_until(deadline) => Err("context deadline exceeded".to_string()),
        };
        // `input` was dropped with the converse, which closes the CLI's stdin.

        let rp = Arc::new(rp);
        let waiter = {
            let rp = rp.clone();
            tokio::spawn(async move { rp.wait().await })
        };
        if tokio::time::timeout(LIST_EXIT_WAIT, waiter).await.is_err() {
            let _ = rp.signal(9).await;
        }
        let stderr = stderr_task.await.unwrap_or_default();

        // Read refreshed Claude, Codex, or Antigravity credentials back after
        // the CLI exits, before VM destruction, persisting and pushing updates
        // to any active run VMs.
        if let Some((ah, baseline)) = effective_auth {
            let hooks = self.auth_hooks(ah);
            let _ = tokio::time::timeout(Duration::from_secs(3), async {
                self.st
                    .auth_sync
                    .sync_from_guest(codex_scope, ah, &client, &baseline, None, &hooks)
                    .await
            })
            .await;
        }

        match conversed {
            Ok(v) => Ok(v),
            Err(e) => {
                let msg = clean_cli_stderr(&String::from_utf8_lossy(&stderr));
                if msg.is_empty() {
                    Err(e)
                } else {
                    Err(format!("{e}: {msg}"))
                }
            }
        }
    }
}

/// Whether `harness`'s utility CLIs (model listing, usage check) only print:
/// their stdin is closed as they start.
#[must_use]
pub fn utility_prints_only(harness: &str) -> bool {
    harness == HARNESS_ANTIGRAVITY
}

/// How a utility CLI run outside a VM receives a plan login: environment
/// variables, and files at paths relative to its `$HOME`.
#[derive(Debug, Default)]
pub struct UtilityLogin {
    pub env: Vec<(String, String)>,
    pub home_files: Vec<(String, Vec<u8>)>,
}

/// [`UtilityLogin`] for `login`: a Claude OAuth token as its variable, a
/// login file bundle as the files the VM path writes under its home, and
/// anything else (an empty login) as nothing.
pub fn utility_login(harness: &str, login: &str) -> io::Result<UtilityLogin> {
    let mut out = UtilityLogin::default();
    if harness == HARNESS_CLAUDE_CODE && claude_oauth_token(login) {
        out.env
            .push((CLAUDE_OAUTH_ENV.to_string(), login.to_string()));
    } else if let Some(ah) = utility_auth_harness(harness, login) {
        for w in ah.file_writes(login)? {
            let rel = w
                .path
                .strip_prefix(HOME_PATH)
                .map(|r| r.trim_start_matches('/'))
                .ok_or_else(|| io::Error::other(format!("unexpected login path {}", w.path)))?;
            out.home_files.push((rel.to_string(), w.data));
        }
    }
    Ok(out)
}

/// The harness whose login files `login` is, if it is one (not a Claude
/// OAuth token, which goes in an environment variable instead).
pub fn utility_auth_harness(harness: &str, login: &str) -> Option<AuthHarness> {
    match harness {
        HARNESS_CLAUDE_CODE if !claude_oauth_token(login) && parse_claude_auth(login).is_some() => {
            Some(AuthHarness::Claude)
        }
        HARNESS_CODEX if parse_codex_auth(login).is_some() => Some(AuthHarness::Codex),
        HARNESS_ANTIGRAVITY if parse_antigravity_auth(login).is_some() => {
            Some(AuthHarness::Antigravity)
        }
        _ => None,
    }
}

#[cfg(test)]
#[path = "microvm_utility_tests.rs"]
mod tests;

impl super::signin::LoginStarter for MicroVm {
    fn start_login<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        spec: LoginSpec,
    ) -> BoxFuture<'a, io::Result<Box<dyn LoginProcess>>> {
        Box::pin(MicroVm::start_login(self, ctx, spec))
    }
}

impl super::model_listings::ModelLister for MicroVm {
    fn list_models<'a>(
        &'a self,
        ctx: &'a super::execution::Ctx,
        _claim: &'a str,
        harness: &'a str,
        login: &'a str,
        codex_scope: &'a str,
    ) -> futures_util::future::BoxFuture<'a, Result<Vec<Model>, String>> {
        Box::pin(MicroVm::list_models(
            self,
            &ctx.cancel,
            harness,
            login,
            codex_scope,
        ))
    }
}

impl super::usage_checks::UsageProber for MicroVm {
    fn probe_usage<'a>(
        &'a self,
        ctx: &'a super::execution::Ctx,
        _claim: &'a str,
        harness: &'a str,
        login: &'a str,
        codex_scope: &'a str,
    ) -> futures_util::future::BoxFuture<'a, Result<Snapshot, ProbeError>> {
        Box::pin(MicroVm::probe_usage(
            self,
            &ctx.cancel,
            harness,
            login,
            codex_scope,
        ))
    }
}
