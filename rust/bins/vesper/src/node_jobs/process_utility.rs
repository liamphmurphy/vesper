//! Model listings and usage checks on a process node (a Linux `bwrap` or
//! `host` runner, such as a Kubernetes pod), which has no microVM to run the
//! harness CLI in.
//!
//! Each job runs the harness's CLI as the microVM path does (the same argv
//! and stdio conversation, the same login files), but as a child process with
//! a cleared environment and a throwaway `0700` `$HOME` holding only the
//! workspace's login, scrubbed and removed afterwards. Like a process node's
//! turns, it keeps no refreshed login: the server's stored login is what the
//! next job gets.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncReadExt as _, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use vesper_node::executor::{ProcessTurnExecutorConfig, find_executable_on_path};
use vesper_node::{BoxNodeFuture, NodeJobContext, NodeJobHandler, NodeJobRegistry};
use vesper_node_proto::{NodeJobKind, NodeJobRequest, NodeJobResult};
use vesper_runner::chatmodels::{Model, discovery_argv, list_over_stdio};
use vesper_runner::engine::microvm_utility::{
    LIST_EXIT_WAIT, LIST_MODELS_TIMEOUT, PROBE_USAGE_TIMEOUT, utility_login, utility_prints_only,
};
use vesper_runner::engine::usage_checks::node_usage_output;
use vesper_runner::usage::{ProbeError, Snapshot};

use super::{err_result, ok_result};

/// CLIs listing or checking at once on one node.
const MAX_CONCURRENT: usize = 2;
/// Bytes of a failed CLI's stderr kept for its error.
const STDERR_LIMIT: u64 = 64 << 10;
/// Variables a CLI may need from the node's environment (an egress proxy or
/// extra CA certificates in a pod, the image's update switches). Nothing
/// else is passed: the node's own secrets stay out of the child.
const PASSTHROUGH_ENV: &[&str] = &[
    "LANG",
    "LC_ALL",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_EXTRA_CA_CERTS",
    "AGY_CLI_DISABLE_AUTO_UPDATE",
];

/// Runs harness CLIs for host jobs on a process node.
pub struct ProcessUtilityCli {
    /// Parent of each job's throwaway `$HOME` (under the node's data dir,
    /// which a turn's sandbox hides).
    scratch_parent: PathBuf,
    binary_overrides: BTreeMap<String, PathBuf>,
    path: String,
    slots: Semaphore,
}

impl ProcessUtilityCli {
    /// Finds CLIs as `cfg`'s turns do: its binary overrides, else its `PATH`.
    #[must_use]
    pub fn new(data_dir: &Path, cfg: &ProcessTurnExecutorConfig) -> Self {
        let path = cfg
            .extra_env
            .get("PATH")
            .cloned()
            .or_else(|| std::env::var("PATH").ok())
            .unwrap_or_default();
        Self {
            scratch_parent: data_dir.join("utility"),
            binary_overrides: cfg.binary_overrides.clone(),
            path,
            slots: Semaphore::new(MAX_CONCURRENT),
        }
    }

    /// Registers the model-listing and usage-check handlers on `registry`.
    pub fn register(self: Arc<Self>, registry: &mut NodeJobRegistry) {
        registry.register(
            NodeJobKind::ModelList,
            Arc::new(ModelListHandler(Arc::clone(&self))),
        );
        registry.register(NodeJobKind::UsageCheck, Arc::new(UsageCheckHandler(self)));
    }

    /// Lists the models `login` offers through `harness`'s CLI.
    pub async fn list_models(
        &self,
        cancel: &CancellationToken,
        harness: &str,
        login: &str,
    ) -> Result<Vec<Model>, String> {
        let argv = discovery_argv(harness).map_err(|e| e.to_string())?;
        let h = harness.to_owned();
        self.converse(
            cancel,
            LIST_MODELS_TIMEOUT,
            harness,
            login,
            argv,
            |stdin, stdout| async move {
                match stdin {
                    Some(mut input) => list_over_stdio(&h, &mut input, stdout).await,
                    None => list_over_stdio(&h, &mut tokio::io::sink(), stdout).await,
                }
                .map_err(|e| e.to_string())
            },
        )
        .await
    }

    /// Reads `login`'s allowance through `harness`'s usage CLI.
    pub async fn probe_usage(
        &self,
        cancel: &CancellationToken,
        harness: &str,
        login: &str,
    ) -> Result<Snapshot, ProbeError> {
        let argv = vesper_runner::usage::argv(harness)?;
        let h = harness.to_owned();
        self.converse(
            cancel,
            PROBE_USAGE_TIMEOUT,
            harness,
            login,
            argv,
            |stdin, stdout| async move {
                Ok(match stdin {
                    Some(input) => vesper_runner::usage::converse(&h, input, stdout).await,
                    None => vesper_runner::usage::converse(&h, tokio::io::sink(), stdout).await,
                })
            },
        )
        .await
        .map_err(ProbeError::Failed)?
    }

    /// Starts `argv` with `login` in a throwaway `$HOME`, hands its stdin
    /// (none for Antigravity, which only prints) and stdout to `converse`,
    /// then stops it and scrubs the home. A failure carries the CLI's stderr.
    async fn converse<T, F, Fut>(
        &self,
        cancel: &CancellationToken,
        timeout: Duration,
        harness: &str,
        login: &str,
        argv: Vec<String>,
        converse: F,
    ) -> Result<T, String>
    where
        F: FnOnce(Option<ChildStdin>, BufReader<ChildStdout>) -> Fut,
        Fut: std::future::Future<Output = Result<T, String>>,
    {
        let _slot = tokio::select! {
            s = self.slots.acquire() => s.map_err(|e| e.to_string())?,
            () = cancel.cancelled() => return Err("context canceled".into()),
        };
        let (program, args) = argv.split_first().ok_or("empty command")?;
        let bin = self.resolve(program)?;
        let home = ScratchHome::create(&self.scratch_parent)?;
        let env = self.child_env(harness, login, &home)?;

        let mut child = Command::new(&bin)
            .args(args)
            .env_clear()
            .envs(&env)
            // Away from any repository's instructions, hooks and MCP config.
            .current_dir(home.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("start {program}: {e}"))?;
        let stdout = BufReader::new(child.stdout.take().ok_or("no stdout")?);
        let mut stdin = child.stdin.take();
        if utility_prints_only(harness) {
            stdin = None; // Dropping it closes the CLI's stdin.
        }
        let stderr_task = child.stderr.take().map(|err| {
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let _ = err.take(STDERR_LIMIT).read_to_end(&mut buf).await;
                buf
            })
        });

        let conversed = tokio::select! {
            r = converse(stdin, stdout) => r,
            () = cancel.cancelled() => Err("context canceled".to_string()),
            () = tokio::time::sleep(timeout) => Err("context deadline exceeded".to_string()),
        };
        stop(&mut child).await;
        let stderr = match stderr_task {
            Some(t) => t.await.unwrap_or_default(),
            None => Vec::new(),
        };
        drop(home);

        conversed.map_err(|e| {
            let msg = vesper_runner::engine::model_listings::clean_cli_stderr(
                &String::from_utf8_lossy(&stderr),
            );
            if msg.is_empty() {
                e
            } else {
                format!("{e}: {msg}")
            }
        })
    }

    fn resolve(&self, program: &str) -> Result<PathBuf, String> {
        match self.binary_overrides.get(program) {
            Some(bin) if bin.is_file() => Ok(bin.clone()),
            Some(_) => Err(format!("{program} is not installed on this runner")),
            None => find_executable_on_path(program, &self.path)
                .ok_or_else(|| format!("{program} is not installed on this runner")),
        }
    }

    /// The child's whole environment: the node's `PATH`, the throwaway home,
    /// the pass-through variables, and the login (as variables, or files
    /// written into the home: see [`utility_login`]).
    fn child_env(
        &self,
        harness: &str,
        login: &str,
        home: &ScratchHome,
    ) -> Result<BTreeMap<String, String>, String> {
        let home_str = home.path().to_string_lossy().into_owned();
        let mut env: BTreeMap<String, String> = PASSTHROUGH_ENV
            .iter()
            .filter_map(|k| std::env::var(k).ok().map(|v| ((*k).to_owned(), v)))
            .collect();
        env.insert("PATH".into(), self.path.clone());
        env.insert("HOME".into(), home_str.clone());
        env.insert("TMPDIR".into(), home_str);
        let supplied = utility_login(harness, login).map_err(|e| e.to_string())?;
        env.extend(supplied.env);
        for (rel, data) in &supplied.home_files {
            home.write(rel, data)?;
        }
        Ok(env)
    }
}

async fn stop(child: &mut Child) {
    if tokio::time::timeout(LIST_EXIT_WAIT, child.wait())
        .await
        .is_err()
    {
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
}

/// A `0700` directory standing in for `$HOME`. Dropping it overwrites every
/// file in it (the login, and anything the CLI refreshed or cached) with zeros
/// before removing it.
struct ScratchHome(tempfile::TempDir);

impl ScratchHome {
    fn create(parent: &Path) -> Result<Self, String> {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
        let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        let dir = tempfile::Builder::new()
            .prefix("home-")
            .tempdir_in(parent)
            .map_err(|e| format!("create scratch home: {e}"))?;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("protect scratch home: {e}"))?;
        Ok(Self(dir))
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    /// Writes `data` to `rel` under the home as a `0600` file, refusing any
    /// path that leaves it.
    fn write(&self, rel: &str, data: &[u8]) -> Result<(), String> {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let rel = Path::new(rel);
        if rel.as_os_str().is_empty()
            || rel
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return Err(format!("refusing login path {}", rel.display()));
        }
        let dest = self.path().join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("create login dir: {e}"))?;
        }
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&dest)
            .map_err(|e| format!("write login file: {e}"))?;
        f.write_all(data)
            .map_err(|e| format!("write login file: {e}"))
    }
}

impl Drop for ScratchHome {
    fn drop(&mut self) {
        scrub(self.0.path());
    }
}

/// Overwrites each regular file under `dir` with zeros (never following a
/// link out of it). Removal is left to the caller.
fn scrub(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        let path = entry.path();
        if ft.is_dir() {
            scrub(&path);
        } else if ft.is_file()
            && let Ok(meta) = entry.metadata()
            && let Ok(mut f) = std::fs::OpenOptions::new().write(true).open(&path)
        {
            use std::io::Write as _;
            let zeros = vec![0_u8; 8192];
            let mut left = meta.len();
            while left > 0 {
                let n = usize::try_from(left.min(8192)).unwrap_or(8192);
                if f.write_all(&zeros[..n]).is_err() {
                    break;
                }
                left -= n as u64;
            }
            let _ = f.sync_all();
        }
    }
}

struct ModelListHandler(Arc<ProcessUtilityCli>);

impl NodeJobHandler for ModelListHandler {
    fn handle(&self, ctx: NodeJobContext, req: NodeJobRequest) -> BoxNodeFuture<NodeJobResult> {
        let cli = Arc::clone(&self.0);
        Box::pin(async move {
            let harness = req
                .payload
                .get("harness")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned();
            let login = req.secrets.get("login").cloned().unwrap_or_default();
            match cli.list_models(&ctx.cancel, &harness, &login).await {
                Ok(models) => ok_result(&req, json!({ "models": models })),
                Err(err) => err_result(&req, err),
            }
        })
    }
}

struct UsageCheckHandler(Arc<ProcessUtilityCli>);

impl NodeJobHandler for UsageCheckHandler {
    fn handle(&self, ctx: NodeJobContext, req: NodeJobRequest) -> BoxNodeFuture<NodeJobResult> {
        let cli = Arc::clone(&self.0);
        Box::pin(async move {
            let harness = req
                .payload
                .get("harness")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned();
            let login = req.secrets.get("login").cloned().unwrap_or_default();
            match node_usage_output(cli.probe_usage(&ctx.cancel, &harness, &login).await) {
                Ok(output) => ok_result(&req, output),
                Err(msg) => err_result(&req, msg),
            }
        })
    }
}

#[cfg(test)]
#[path = "process_utility_tests.rs"]
mod tests;
