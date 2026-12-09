//! Nix package job runner for Custom Apps (sync `run` and background `start`),
//! ported from `server/internal/customapps/nix.go`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use base64::Engine as _;
use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::PgPool;
use tokio::io::AsyncWriteExt;
use tokio::sync::oneshot;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::CustomAppNixJob;

use crate::customapps::manifest::{
    MAX_NIX_PACKAGES, Mounts, clean_posix_path, valid_mount_name, valid_nix_package,
};
use crate::customapps::nix_profile::build_vm_nix_exec_script;
use crate::customapps::rpc_broker::{AppRpcBroker, AppRpcHandler, INTERNAL_APP_RPC_URL};
use crate::customapps::vm::{VmAppSpec, VmBackend, VmExecRequest, VmFileWrite};

const NIX_DEFAULT_MAX_TIMEOUT: Duration = Duration::from_secs(3600);
const NIX_DEFAULT_START_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const NIX_DEFAULT_RUN_TIMEOUT: Duration = Duration::from_secs(60);
const NIX_DEFAULT_MAX_RUN_TIMEOUT: Duration = Duration::from_secs(110);
const NIX_DEFAULT_MAX_STDOUT_BYTES: usize = 1 << 20;
const NIX_DEFAULT_MAX_STDERR_BYTES: usize = 64 << 10;
const NIX_DEFAULT_MAX_READ_BYTES: i64 = 10 << 20;
const NIX_DEFAULT_MAX_CONCURRENT_PER_APP: usize = 4;
const NIX_MAX_ARGS: usize = 256;
const NIX_MAX_ARGS_BYTES: usize = 64 << 10;
const NIX_MAX_STDIN_BYTES: usize = 1 << 20;
const NIX_MAX_ENV_VARS: usize = 32;
const NIX_MAX_INLINE_FILES: usize = 20;
const NIX_MAX_INLINE_FILE_BYTES: usize = 1 << 20;
const NIX_MAX_WORK_FILES: usize = 200;
const NIX_INTERRUPTED_TEXT: &str = "job was interrupted (Vesper restarted); start it again";
const ALLOW_HOST_NIX_ENV: &str = "VESPER_ALLOW_HOST_NIX";
const VM_WORK_DIR_PREFIX: &str = "vm:";

#[allow(clippy::expect_used)]
static NIX_ENV_KEY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]{0,63}$").expect("static regex"));

pub fn host_nix_allowed(explicit: bool) -> bool {
    explicit
        || std::env::var(ALLOW_HOST_NIX_ENV)
            .map(|v| v.trim() == "1")
            .unwrap_or(false)
}

pub fn is_blocked_nix_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "PATH"
            | "HOME"
            | "TMPDIR"
            | "IFS"
            | "ENV"
            | "BASH_ENV"
            | "NODE_OPTIONS"
            | "PYTHONPATH"
            | "PYTHONHOME"
    ) {
        return true;
    }
    ["LD_", "DYLD_", "XDG_", "NIX_", "VESPER_"]
        .iter()
        .any(|p| upper.starts_with(p))
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct NixStartInput {
    pub packages: Vec<String>,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub stdin: String,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub mounts: Vec<String>,
    #[serde(default)]
    pub files: HashMap<String, String>,
    #[serde(default)]
    pub timeout_sec: i32,
    #[serde(default)]
    pub keep_files: bool,
    #[serde(skip)]
    pub allow_public: bool,
    #[serde(skip)]
    pub app_files: HashMap<String, String>,
    #[serde(skip)]
    pub rpc_handler: Option<AppRpcHandler>,
}

impl std::fmt::Debug for NixStartInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NixStartInput")
            .field("packages", &self.packages)
            .field("command", &self.command)
            .field("args", &self.args)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NixFile {
    pub path: String,
    pub size: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NixJob {
    pub id: Uuid,
    pub packages: Vec<String>,
    pub command: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub files: Vec<NixFile>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

struct ActiveNixJob {
    app_id: Uuid,
    cancel: Option<oneshot::Sender<()>>,
}

#[derive(Default)]
struct NixState {
    vm_backend: Option<Arc<dyn VmBackend>>,
    rpc_broker: Option<Arc<AppRpcBroker>>,
    active: HashMap<Uuid, ActiveNixJob>,
    profile_hashes: HashMap<Uuid, String>,
}

/// Runs approved Nix packages in per-job scratch directories or microVMs.
#[derive(Clone)]
pub struct Nix {
    pub pool: PgPool,
    pub scratch_dir: Option<PathBuf>,
    pub nix_binary: Option<String>,
    pub flake_ref_override: Option<String>,
    pub allow_host_fallback: bool,
    pub max_timeout: Duration,
    pub default_start_timeout: Duration,
    pub default_run_timeout: Duration,
    pub max_run_timeout: Duration,
    pub max_stdout_bytes: usize,
    pub max_stderr_bytes: usize,
    pub max_read_bytes: i64,
    pub max_concurrent_per_app: usize,
    state: Arc<Mutex<NixState>>,
}

impl std::fmt::Debug for Nix {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Nix")
            .field("allow_host_fallback", &self.allow_host_fallback)
            .finish_non_exhaustive()
    }
}

impl Nix {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            scratch_dir: None,
            nix_binary: None,
            flake_ref_override: None,
            allow_host_fallback: false,
            max_timeout: NIX_DEFAULT_MAX_TIMEOUT,
            default_start_timeout: NIX_DEFAULT_START_TIMEOUT,
            default_run_timeout: NIX_DEFAULT_RUN_TIMEOUT,
            max_run_timeout: NIX_DEFAULT_MAX_RUN_TIMEOUT,
            max_stdout_bytes: NIX_DEFAULT_MAX_STDOUT_BYTES,
            max_stderr_bytes: NIX_DEFAULT_MAX_STDERR_BYTES,
            max_read_bytes: NIX_DEFAULT_MAX_READ_BYTES,
            max_concurrent_per_app: NIX_DEFAULT_MAX_CONCURRENT_PER_APP,
            state: Arc::new(Mutex::new(NixState::default())),
        }
    }

    pub fn rpc_broker(&self) -> Arc<AppRpcBroker> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref b) = st.rpc_broker {
            return Arc::clone(b);
        }
        let b = Arc::new(AppRpcBroker::new());
        st.rpc_broker = Some(Arc::clone(&b));
        b
    }

    pub fn set_vm(&self, vm: Option<Arc<dyn VmBackend>>) {
        let broker = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.vm_backend = vm.clone();
            if vm.is_some() && st.rpc_broker.is_none() {
                st.rpc_broker = Some(Arc::new(AppRpcBroker::new()));
            }
            st.rpc_broker.clone()
        };
        if let (Some(vm), Some(broker)) = (vm, broker) {
            vm.set_app_rpc_handler(broker);
        }
    }

    pub fn vm(&self) -> Option<Arc<dyn VmBackend>> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .vm_backend
            .clone()
    }

    pub fn flake_ref(&self) -> String {
        if let Some(ref s) = self.flake_ref_override
            && !s.trim().is_empty()
        {
            return s.trim().to_string();
        }
        if let Ok(s) = std::env::var("VESPER_NIXPKGS_REF")
            && !s.trim().is_empty()
        {
            return s.trim().to_string();
        }
        "nixpkgs".to_string()
    }

    pub(crate) fn cached_profile_hash(&self, app_id: Uuid) -> Option<String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .profile_hashes
            .get(&app_id)
            .cloned()
    }

    pub(crate) fn record_profile_hash(&self, app_id: Uuid, hash: Option<String>) {
        if app_id.is_nil() {
            return;
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match hash {
            Some(h) if !h.is_empty() => {
                st.profile_hashes.insert(app_id, h);
            }
            _ => {
                st.profile_hashes.remove(&app_id);
            }
        }
    }

    fn scratch_root(&self) -> PathBuf {
        self.scratch_dir
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("vesper-custom-app-nix"))
    }

    /// Starts a background Nix job and returns immediately with `state = "running"`.
    pub async fn start(
        &self,
        app_id: Uuid,
        slug: &str,
        app_mounts: &Mounts,
        input: NixStartInput,
    ) -> Result<NixJob, AppError> {
        let timeout = if input.timeout_sec > 0 {
            Duration::from_secs(input.timeout_sec as u64).min(self.max_timeout)
        } else {
            self.default_start_timeout
        };
        let (job, _done_rx) = self
            .start_internal(app_id, slug, app_mounts, input, timeout)
            .await?;
        Ok(job)
    }

    /// Runs a short synchronous Nix job and waits for completion.
    pub async fn run(
        &self,
        app_id: Uuid,
        slug: &str,
        app_mounts: &Mounts,
        input: NixStartInput,
    ) -> Result<NixJob, AppError> {
        let timeout = if input.timeout_sec > 0 {
            Duration::from_secs(input.timeout_sec as u64).min(self.max_run_timeout)
        } else {
            self.default_run_timeout
        };
        let keep_files = input.keep_files;
        let (job, done_rx) = self
            .start_internal(app_id, slug, app_mounts, input, timeout)
            .await?;
        let _ = done_rx.await;
        let finished = self.status(app_id, job.id).await?;
        if !keep_files {
            let _ = self.delete(app_id, job.id).await;
        }
        Ok(finished)
    }

    async fn start_internal(
        &self,
        app_id: Uuid,
        slug: &str,
        app_mounts: &Mounts,
        input: NixStartInput,
        timeout: Duration,
    ) -> Result<(NixJob, oneshot::Receiver<()>), AppError> {
        let validated = validate_nix_input(slug, app_mounts, &input)?;
        let vm = self.vm();
        if vm.is_none() && !host_nix_allowed(self.allow_host_fallback) {
            return Err(AppError::conflict(
                "Nix package execution requires an isolated microVM backend (set VESPER_ALLOW_HOST_NIX=1 only for local development/tests)",
            ));
        }

        // Concurrency limit per app
        {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let active_count = st.active.values().filter(|j| j.app_id == app_id).count();
            if active_count >= self.max_concurrent_per_app {
                return Err(AppError::conflict(format!(
                    "at most {} concurrent Nix jobs per app",
                    self.max_concurrent_per_app
                )));
            }
        }

        let job_id = Uuid::now_v7();
        let work_dir = if vm.is_some() {
            format!("{VM_WORK_DIR_PREFIX}/workspace/.vesper-jobs/{job_id}")
        } else {
            let root = self
                .scratch_root()
                .join(app_id.to_string())
                .join(job_id.to_string())
                .join("work");
            std::fs::create_dir_all(&root).map_err(AppError::internal)?;
            root.to_string_lossy().into_owned()
        };

        let row: CustomAppNixJob = sqlx::query_as(
            "INSERT INTO custom_app_nix_jobs (id, app_id, packages, command, state, work_dir, stdout, stderr, error)
             VALUES ($1, $2, $3, $4, 'running', $5, '', '', '')
             RETURNING id, app_id, packages, command, state, exit_code, work_dir, stdout, stderr, error, created_at, updated_at",
        )
        .bind(job_id)
        .bind(app_id)
        .bind(&validated.packages)
        .bind(&validated.command)
        .bind(&work_dir)
        .fetch_one(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let (cancel_tx, cancel_rx) = oneshot::channel();
        let (done_tx, done_rx) = oneshot::channel();
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.active.insert(
                job_id,
                ActiveNixJob {
                    app_id,
                    cancel: Some(cancel_tx),
                },
            );
        }

        let this = self.clone();
        let slug_owned = slug.to_string();
        let mounts_owned = app_mounts.clone();
        let allow_public = input.allow_public;
        let rpc_handler = input.rpc_handler;
        tokio::spawn(async move {
            this.execute_job(
                job_id,
                app_id,
                slug_owned,
                mounts_owned,
                validated,
                work_dir,
                allow_public,
                rpc_handler,
                timeout,
                vm,
                cancel_rx,
            )
            .await;
            {
                let mut st = this.state.lock().unwrap_or_else(|e| e.into_inner());
                st.active.remove(&job_id);
            }
            let _ = done_tx.send(());
        });

        Ok((nix_job_from_row(row, Vec::new()), done_rx))
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_job(
        &self,
        job_id: Uuid,
        app_id: Uuid,
        slug: String,
        app_mounts: Mounts,
        validated: ValidatedNixInput,
        work_dir: String,
        allow_public: bool,
        rpc_handler: Option<AppRpcHandler>,
        timeout: Duration,
        vm: Option<Arc<dyn VmBackend>>,
        mut cancel_rx: oneshot::Receiver<()>,
    ) {
        let mut _revoker = None;
        let mut rpc_url = String::new();
        let mut rpc_token = String::new();
        if let Some(handler) = rpc_handler {
            let broker = self.rpc_broker();
            let (tok, rev) = broker.register(handler);
            rpc_token = tok;
            _revoker = Some(rev);
            if vm.is_some() {
                rpc_url = INTERNAL_APP_RPC_URL.to_string();
            } else if let Ok(url) = broker.loopback_url().await {
                rpc_url = url;
            }
        }

        let exec_res = if let Some(vm) = vm {
            self.run_in_vm(
                vm,
                app_id,
                &slug,
                &app_mounts,
                &validated,
                work_dir.trim_start_matches(VM_WORK_DIR_PREFIX),
                allow_public,
                &rpc_url,
                &rpc_token,
                timeout,
                &mut cancel_rx,
            )
            .await
        } else {
            self.run_on_host(
                &validated,
                Path::new(&work_dir),
                &rpc_url,
                &rpc_token,
                timeout,
                &mut cancel_rx,
            )
            .await
        };

        let (state, exit_code, stdout, stderr, err_msg) = match exec_res {
            Ok((code, out, err)) => {
                let st = if code == 0 { "done" } else { "failed" };
                (st, Some(code), out, err, String::new())
            }
            Err((state, out, err, msg)) => (state, None, out, err, msg),
        };

        let _ = sqlx::query(
            "UPDATE custom_app_nix_jobs
             SET state = $2, exit_code = $3, stdout = $4, stderr = $5, error = $6, updated_at = now()
             WHERE id = $1",
        )
        .bind(job_id)
        .bind(state)
        .bind(exit_code)
        .bind(sanitize_job_text(&stdout))
        .bind(sanitize_job_text(&stderr))
        .bind(sanitize_job_text(&err_msg))
        .execute(&self.pool)
        .await;
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_in_vm(
        &self,
        vm: Arc<dyn VmBackend>,
        app_id: Uuid,
        slug: &str,
        app_mounts: &Mounts,
        validated: &ValidatedNixInput,
        guest_work_dir: &str,
        allow_public: bool,
        rpc_url: &str,
        rpc_token: &str,
        timeout: Duration,
        cancel_rx: &mut oneshot::Receiver<()>,
    ) -> Result<(i32, String, String), (&'static str, String, String, String)> {
        let mut files = Vec::new();
        for (rel, content) in &validated.app_files {
            files.push(VmFileWrite {
                path: format!("{guest_work_dir}/.vesper-app/{rel}"),
                data: content.as_bytes().to_vec(),
                mode: 0o644,
            });
        }
        for (rel, content) in &validated.files {
            files.push(VmFileWrite {
                path: format!("{guest_work_dir}/{rel}"),
                data: content.as_bytes().to_vec(),
                mode: 0o644,
            });
        }

        let script = build_vm_nix_exec_script(
            &self.flake_ref(),
            &validated.packages,
            &validated.command,
            &validated.args,
        );

        let mut env = validated.env.clone();
        env.insert("HOME".to_string(), "/tmp/vesper-job-home".to_string());
        env.insert("TMPDIR".to_string(), "/tmp".to_string());
        env.insert(
            "VESPER_APP_DIR".to_string(),
            format!("{guest_work_dir}/.vesper-app"),
        );
        if !rpc_url.is_empty() && !rpc_token.is_empty() {
            env.insert("VESPER_RPC_URL".to_string(), rpc_url.to_string());
            env.insert("VESPER_RPC_TOKEN".to_string(), rpc_token.to_string());
        }

        let proc = vm
            .start_app_vm_process(VmExecRequest {
                app: VmAppSpec {
                    app_id,
                    slug: slug.to_string(),
                    mounts: app_mounts.clone(),
                    allow_public,
                    allow_cache_upstream: false,
                },
                argv: vec!["/bin/sh".to_string(), "-c".to_string(), script],
                env,
                dir: guest_work_dir.to_string(),
                files,
            })
            .await
            .map_err(|e| ("failed", String::new(), String::new(), e))?;

        if !validated.stdin.is_empty() {
            let _ = proc.write_stdin(validated.stdin.as_bytes().to_vec()).await;
        }
        let _ = proc.close_stdin().await;

        let wait_fut = proc.wait();
        let outcome = tokio::select! {
            _ = cancel_rx => {
                let _ = proc.kill(Duration::from_secs(2)).await;
                let _ = proc.close().await;
                return Err(("canceled", String::new(), String::new(), "job canceled".to_string()));
            }
            res = tokio::time::timeout(timeout, wait_fut) => res,
        };

        let stdout = String::from_utf8_lossy(&proc.read_stdout().await.unwrap_or_default())
            .chars()
            .take(self.max_stdout_bytes)
            .collect::<String>();
        let stderr = String::from_utf8_lossy(&proc.read_stderr().await.unwrap_or_default())
            .chars()
            .take(self.max_stderr_bytes)
            .collect::<String>();
        let _ = proc.close().await;

        match outcome {
            Ok(Ok(code)) => Ok((code, stdout, stderr)),
            Ok(Err(e)) => Err(("failed", stdout, stderr, e)),
            Err(_) => {
                let _ = proc.kill(Duration::from_secs(2)).await;
                Err(("failed", stdout, stderr, "job timed out".to_string()))
            }
        }
    }

    async fn run_on_host(
        &self,
        validated: &ValidatedNixInput,
        work_dir: &Path,
        rpc_url: &str,
        rpc_token: &str,
        timeout: Duration,
        cancel_rx: &mut oneshot::Receiver<()>,
    ) -> Result<(i32, String, String), (&'static str, String, String, String)> {
        stage_host_nix_files(work_dir, &validated.files, &validated.app_files)
            .map_err(|e| ("failed", String::new(), String::new(), e.to_string()))?;

        let mut cmd = tokio::process::Command::new(&validated.command);
        cmd.args(&validated.args)
            .current_dir(work_dir)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        for (k, v) in &validated.env {
            cmd.env(k, v);
        }
        if !rpc_url.is_empty() && !rpc_token.is_empty() {
            cmd.env("VESPER_RPC_URL", rpc_url);
            cmd.env("VESPER_RPC_TOKEN", rpc_token);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| ("failed", String::new(), String::new(), e.to_string()))?;

        if let Some(mut stdin) = child.stdin.take() {
            if !validated.stdin.is_empty() {
                let _ = stdin.write_all(validated.stdin.as_bytes()).await;
            }
            drop(stdin);
        }

        let out_fut = child.wait_with_output();
        tokio::select! {
            _ = cancel_rx => {
                Err(("canceled", String::new(), String::new(), "job canceled".to_string()))
            }
            res = tokio::time::timeout(timeout, out_fut) => {
                match res {
                    Ok(Ok(output)) => {
                        let code = output.status.code().unwrap_or(-1);
                        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
                        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
                        Ok((code, stdout, stderr))
                    }
                    Ok(Err(e)) => Err(("failed", String::new(), String::new(), e.to_string())),
                    Err(_) => Err(("failed", String::new(), String::new(), "job timed out".to_string())),
                }
            }
        }
    }

    pub async fn status(&self, app_id: Uuid, id: Uuid) -> Result<NixJob, AppError> {
        let mut row: CustomAppNixJob = sqlx::query_as(
            "SELECT id, app_id, packages, command, state, exit_code, work_dir, stdout, stderr, error, created_at, updated_at
             FROM custom_app_nix_jobs
             WHERE id = $1 AND app_id = $2",
        )
        .bind(id)
        .bind(app_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?
        .ok_or(AppError::NotFound)?;

        if row.state == "running" && !self.is_active(id) {
            sqlx::query(
                "UPDATE custom_app_nix_jobs
                 SET state = 'failed', error = $2, updated_at = now()
                 WHERE id = $1",
            )
            .bind(id)
            .bind(NIX_INTERRUPTED_TEXT)
            .execute(&self.pool)
            .await
            .map_err(AppError::internal)?;
            row.state = "failed".to_string();
            row.error = NIX_INTERRUPTED_TEXT.to_string();
        }

        let files = if row.work_dir.starts_with(VM_WORK_DIR_PREFIX) {
            Vec::new()
        } else {
            list_work_files(Path::new(&row.work_dir))
        };
        Ok(nix_job_from_row(row, files))
    }

    pub async fn cancel(&self, app_id: Uuid, id: Uuid) -> Result<NixJob, AppError> {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(active) = st.active.get_mut(&id)
                && active.app_id == app_id
                && let Some(tx) = active.cancel.take()
            {
                let _ = tx.send(());
            }
        }
        self.status(app_id, id).await
    }

    pub async fn delete(&self, app_id: Uuid, id: Uuid) -> Result<(), AppError> {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(active) = st.active.get_mut(&id)
                && active.app_id == app_id
                && let Some(tx) = active.cancel.take()
            {
                let _ = tx.send(());
            }
        }
        let work_dir: Option<String> = sqlx::query_scalar(
            "DELETE FROM custom_app_nix_jobs WHERE id = $1 AND app_id = $2 RETURNING work_dir",
        )
        .bind(id)
        .bind(app_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let work_dir = work_dir.ok_or(AppError::NotFound)?;
        if let Some(guest_dir) = work_dir.strip_prefix(VM_WORK_DIR_PREFIX) {
            if let Some(vm) = self.vm() {
                let _ = vm
                    .unlink_app_vm_paths(
                        VmAppSpec {
                            app_id,
                            ..Default::default()
                        },
                        vec![guest_dir.to_string()],
                        true,
                    )
                    .await;
            }
        } else if !work_dir.is_empty() {
            let _ = std::fs::remove_dir_all(&work_dir);
        }
        Ok(())
    }

    /// Resolves a relative file path inside a host Nix job's working directory.
    pub async fn resolve_job_file(
        &self,
        app_id: Uuid,
        job_id: Uuid,
        rel_path: &str,
    ) -> Result<(PathBuf, String, u64), AppError> {
        let work_dir: Option<String> = sqlx::query_scalar(
            "SELECT work_dir FROM custom_app_nix_jobs WHERE id = $1 AND app_id = $2",
        )
        .bind(job_id)
        .bind(app_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let work_dir = work_dir.ok_or(AppError::NotFound)?;
        if work_dir.starts_with(VM_WORK_DIR_PREFIX) {
            return Err(AppError::invalid(
                "path",
                "file lives inside microVM; use read_file",
            ));
        }
        let clean_rel = clean_posix_path(rel_path.trim().trim_start_matches('/'));
        if clean_rel.is_empty()
            || clean_rel == "."
            || clean_rel.starts_with("..")
            || clean_rel.contains("/../")
        {
            return Err(AppError::invalid("path", "invalid relative path"));
        }
        let full = Path::new(&work_dir).join(&clean_rel);
        let meta = std::fs::metadata(&full).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                AppError::NotFound
            } else {
                AppError::internal(e)
            }
        })?;
        if !meta.is_file() {
            return Err(AppError::invalid("path", "not a regular file"));
        }
        Ok((full, clean_rel, meta.len()))
    }

    /// Reads a file produced by a Nix job (host or microVM) in `utf8` or `base64`.
    pub async fn read_file(
        &self,
        app_id: Uuid,
        job_id: Uuid,
        rel_path: &str,
        encoding: &str,
    ) -> Result<Map<String, Value>, AppError> {
        let enc = if encoding.trim().is_empty() {
            "utf8"
        } else {
            encoding.trim()
        };
        if enc != "utf8" && enc != "base64" {
            return Err(AppError::invalid("encoding", "must be utf8 or base64"));
        }

        let work_dir: Option<String> = sqlx::query_scalar(
            "SELECT work_dir FROM custom_app_nix_jobs WHERE id = $1 AND app_id = $2",
        )
        .bind(job_id)
        .bind(app_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let work_dir = work_dir.ok_or(AppError::NotFound)?;
        let clean_rel = clean_posix_path(rel_path.trim().trim_start_matches('/'));
        if clean_rel.is_empty()
            || clean_rel == "."
            || clean_rel.starts_with("..")
            || clean_rel.contains("/../")
        {
            return Err(AppError::invalid("path", "invalid relative path"));
        }

        let raw = if let Some(guest_dir) = work_dir.strip_prefix(VM_WORK_DIR_PREFIX) {
            let vm = self
                .vm()
                .ok_or_else(|| AppError::conflict("microVM backend unavailable"))?;
            let guest_path = format!("{guest_dir}/{clean_rel}");
            vm.read_app_vm_file(
                VmAppSpec {
                    app_id,
                    ..Default::default()
                },
                guest_path,
                self.max_read_bytes + 1,
            )
            .await
            .map_err(AppError::internal)?
        } else {
            let full = Path::new(&work_dir).join(&clean_rel);
            std::fs::read(&full).map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    AppError::NotFound
                } else {
                    AppError::internal(e)
                }
            })?
        };

        if raw.len() as i64 > self.max_read_bytes {
            return Err(AppError::invalid(
                "path",
                format!("file exceeds {} MB read limit", self.max_read_bytes >> 20),
            ));
        }

        let mut out = Map::new();
        out.insert("path".to_string(), Value::String(clean_rel));
        out.insert("encoding".to_string(), Value::String(enc.to_string()));
        out.insert("size".to_string(), Value::from(raw.len() as i64));
        if enc == "base64" {
            out.insert(
                "content".to_string(),
                Value::String(base64::engine::general_purpose::STANDARD.encode(&raw)),
            );
        } else {
            out.insert(
                "content".to_string(),
                Value::String(String::from_utf8_lossy(&raw).into_owned()),
            );
        }
        Ok(out)
    }

    pub fn forget(&self, rows: &[(Uuid, String)]) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        for (id, work_dir) in rows {
            if let Some(mut active) = st.active.remove(id)
                && let Some(tx) = active.cancel.take()
            {
                let _ = tx.send(());
            }
            if !work_dir.is_empty() && !work_dir.starts_with(VM_WORK_DIR_PREFIX) {
                let _ = std::fs::remove_dir_all(work_dir);
            }
        }
    }

    pub async fn close(&self) {
        let broker = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            for (_, mut active) in st.active.drain() {
                if let Some(tx) = active.cancel.take() {
                    let _ = tx.send(());
                }
            }
            st.rpc_broker.take()
        };
        if let Some(b) = broker {
            b.close().await;
        }
    }

    fn is_active(&self, id: Uuid) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active
            .contains_key(&id)
    }
}

pub struct ValidatedNixInput {
    pub packages: Vec<String>,
    pub command: String,
    pub args: Vec<String>,
    pub stdin: String,
    pub env: HashMap<String, String>,
    pub files: HashMap<String, String>,
    pub app_files: HashMap<String, String>,
}

pub fn validate_nix_packages_and_command(
    packages: &[String],
    command: &str,
) -> Result<(Vec<String>, String), AppError> {
    if packages.is_empty() {
        return Err(AppError::invalid(
            "packages",
            "at least one Nix package is required",
        ));
    }
    if packages.len() > MAX_NIX_PACKAGES {
        return Err(AppError::invalid(
            "packages",
            format!("at most {MAX_NIX_PACKAGES} Nix packages allowed"),
        ));
    }
    let mut seen = HashSet::with_capacity(packages.len());
    let mut clean_pkgs = Vec::with_capacity(packages.len());
    for raw in packages {
        let pkg = valid_nix_package(raw)?;
        if seen.insert(pkg.clone()) {
            clean_pkgs.push(pkg);
        }
    }
    let cmd = command.trim();
    if cmd.is_empty() || cmd.contains(['/', '\\', '\0']) || cmd == "." || cmd == ".." {
        return Err(AppError::invalid(
            "command",
            "command must be a binary name without path separators",
        ));
    }
    Ok((clean_pkgs, cmd.to_string()))
}

pub fn validate_nix_input(
    _slug: &str,
    app_mounts: &Mounts,
    input: &NixStartInput,
) -> Result<ValidatedNixInput, AppError> {
    let (packages, command) = validate_nix_packages_and_command(&input.packages, &input.command)?;
    if input.args.len() > NIX_MAX_ARGS {
        return Err(AppError::invalid(
            "args",
            format!("at most {NIX_MAX_ARGS} arguments allowed"),
        ));
    }
    let total_arg_bytes: usize = input.args.iter().map(String::len).sum();
    if total_arg_bytes > NIX_MAX_ARGS_BYTES {
        return Err(AppError::invalid("args", "arguments exceed size limit"));
    }
    if input.stdin.len() > NIX_MAX_STDIN_BYTES {
        return Err(AppError::invalid("stdin", "stdin exceeds 1 MB limit"));
    }
    if input.env.len() > NIX_MAX_ENV_VARS {
        return Err(AppError::invalid(
            "env",
            format!("at most {NIX_MAX_ENV_VARS} env vars allowed"),
        ));
    }
    let mut env = HashMap::with_capacity(input.env.len());
    for (k, v) in &input.env {
        if !NIX_ENV_KEY_RE.is_match(k) || is_blocked_nix_env_key(k) {
            return Err(AppError::invalid(
                "env",
                format!("disallowed env key {k:?}"),
            ));
        }
        if v.contains('\0') {
            return Err(AppError::invalid(
                "env",
                format!("invalid env value for {k:?}"),
            ));
        }
        env.insert(k.clone(), v.clone());
    }

    for raw_mount in &input.mounts {
        let name = valid_mount_name(raw_mount)?;
        if !app_mounts.contains_key(&name) {
            return Err(AppError::invalid(
                "mounts",
                format!("mount {name:?} is not configured for this app"),
            ));
        }
    }

    let files = validate_nix_inline_files(&input.files)?;
    let app_files = sanitize_nix_app_files(&input.app_files);

    Ok(ValidatedNixInput {
        packages,
        command,
        args: input.args.clone(),
        stdin: input.stdin.clone(),
        env,
        files,
        app_files,
    })
}

pub fn validate_nix_inline_files(
    files: &HashMap<String, String>,
) -> Result<HashMap<String, String>, AppError> {
    if files.len() > NIX_MAX_INLINE_FILES {
        return Err(AppError::invalid(
            "files",
            format!("at most {NIX_MAX_INLINE_FILES} inline files allowed"),
        ));
    }
    let mut out = HashMap::with_capacity(files.len());
    for (raw_name, content) in files {
        if raw_name.contains('\0') || raw_name.contains('\\') {
            return Err(AppError::invalid(
                "files",
                format!("invalid path {raw_name:?}"),
            ));
        }
        let clean = clean_posix_path(raw_name.trim().trim_start_matches('/'));
        if clean.is_empty() || clean == "." || clean.starts_with("..") || clean.contains("/../") {
            return Err(AppError::invalid(
                "files",
                format!("invalid path {raw_name:?}"),
            ));
        }
        if content.len() > NIX_MAX_INLINE_FILE_BYTES {
            return Err(AppError::invalid(
                "files",
                format!("inline file {clean:?} exceeds 1 MB limit"),
            ));
        }
        out.insert(clean, content.clone());
    }
    Ok(out)
}

pub fn sanitize_nix_app_files(files: &HashMap<String, String>) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for (raw, content) in files {
        if raw.contains('\0') || raw.contains('\\') {
            continue;
        }
        let clean = clean_posix_path(raw.trim().trim_start_matches('/'));
        if clean.is_empty() || clean == "." || clean.starts_with("..") || clean.contains("/../") {
            continue;
        }
        out.insert(clean, content.clone());
    }
    out
}

fn stage_host_nix_files(
    work_dir: &Path,
    inline_files: &HashMap<String, String>,
    app_files: &HashMap<String, String>,
) -> std::io::Result<()> {
    for (rel, content) in app_files {
        let p = work_dir.join(".vesper-app").join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(p, content)?;
    }
    for (rel, content) in inline_files {
        let p = work_dir.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(p, content)?;
    }
    Ok(())
}

fn nix_job_from_row(r: CustomAppNixJob, files: Vec<NixFile>) -> NixJob {
    NixJob {
        id: r.id,
        packages: r.packages,
        command: r.command,
        state: r.state,
        exit_code: r.exit_code,
        stdout: r.stdout,
        stderr: r.stderr,
        files,
        error: r.error,
        created_at: r.created_at,
        updated_at: r.updated_at,
    }
}

fn list_work_files(work_dir: &Path) -> Vec<NixFile> {
    let mut out = Vec::new();
    if !work_dir.exists() {
        return out;
    }
    fn walk(root: &Path, cur: &Path, out: &mut Vec<NixFile>) {
        if out.len() >= NIX_MAX_WORK_FILES {
            return;
        }
        let Ok(entries) = std::fs::read_dir(cur) else {
            return;
        };
        for entry in entries.flatten() {
            if out.len() >= NIX_MAX_WORK_FILES {
                break;
            }
            let path = entry.path();
            let name = entry.file_name();
            if name == ".vesper-app" {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                walk(root, &path, out);
            } else if meta.is_file()
                && let Ok(rel) = path.strip_prefix(root)
            {
                out.push(NixFile {
                    path: rel.to_string_lossy().replace('\\', "/"),
                    size: meta.len() as i64,
                });
            }
        }
    }
    walk(work_dir, work_dir, &mut out);
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

pub fn sanitize_job_text(s: &str) -> String {
    s.replace('\0', "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nix_validation_and_shell_quote() {
        assert!(is_blocked_nix_env_key("LD_PRELOAD"));
        assert!(is_blocked_nix_env_key("VESPER_RPC_TOKEN"));
        assert!(is_blocked_nix_env_key("PATH"));
        assert!(!is_blocked_nix_env_key("MY_APP_FLAG"));

        assert_eq!(shell_quote("a'b"), "'a'\"'\"'b'");

        let (pkgs, cmd) = validate_nix_packages_and_command(
            &["python3".to_string(), "python3".to_string()],
            "python3",
        )
        .unwrap();
        assert_eq!(pkgs, vec!["python3"]);
        assert_eq!(cmd, "python3");

        assert!(validate_nix_packages_and_command(&["python3".to_string()], "/bin/sh").is_err());
    }
}
