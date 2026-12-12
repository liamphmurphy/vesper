//! Supervised stdio MCP process manager (`server_stdio`).
//!
//! Spawns and reuses managed MCP stdio processes lazily on first `tools/list`
//! or `tools/call`, speaks newline-delimited JSON-RPC 2.0 over stdin/stdout,
//! captures ring-buffered `stderr` logs, tracks crash backoff, and reaps idle
//! processes automatically.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, Weak};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::bundle::materialize_bundle;
use super::connectors::{
    CallToolResult, LaunchSpec, SOURCE_LOCAL_BINARY, SOURCE_NIX_FLAKE, SOURCE_NPX_UVX,
    SOURCE_SCRIPTED_BUNDLE, Tool, classify_tool, interpolate_vars,
};

const MAX_LOG_LINES: usize = 500;
const DEFAULT_IDLE_TIMEOUT_SEC: u64 = 300;
const REAPER_INTERVAL: Duration = Duration::from_secs(30);
const RPC_INIT_TIMEOUT: Duration = Duration::from_secs(20);
const RPC_CALL_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const MAX_BACKOFF_SEC: u64 = 60;

/// One captured stderr/stdout log line from a managed MCP process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLine {
    pub ts: DateTime<Utc>,
    pub stream: String,
    pub message: String,
}

/// Runtime status snapshot for a managed stdio MCP process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessRuntimeStatus {
    pub state: String,
    pub pid: Option<u32>,
    pub started_at: Option<DateTime<Utc>>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub restart_count: u32,
    pub last_error: String,
}

impl Default for ProcessRuntimeStatus {
    fn default() -> Self {
        Self {
            state: "stopped".to_string(),
            pid: None,
            started_at: None,
            last_used_at: None,
            restart_count: 0,
            last_error: String::new(),
        }
    }
}

struct ProcessMeta {
    state: String,
    pid: Option<u32>,
    started_at: Option<DateTime<Utc>>,
    last_used_at: Option<DateTime<Utc>>,
    restart_count: u32,
    last_error: String,
    backoff_until: Option<DateTime<Utc>>,
    idle_timeout: Duration,
}

impl Default for ProcessMeta {
    fn default() -> Self {
        Self {
            state: "stopped".to_string(),
            pid: None,
            started_at: None,
            last_used_at: None,
            restart_count: 0,
            last_error: String::new(),
            backoff_until: None,
            idle_timeout: Duration::from_secs(DEFAULT_IDLE_TIMEOUT_SEC),
        }
    }
}

struct RunningChild {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    spec_fingerprint: String,
    stderr_task: tokio::task::JoinHandle<()>,
}

impl RunningChild {
    async fn shutdown(mut self) {
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
        self.stderr_task.abort();
    }
}

struct ProcessEntry {
    rpc_lock: AsyncMutex<Option<RunningChild>>,
    meta: StdMutex<ProcessMeta>,
    logs: Arc<StdMutex<VecDeque<LogLine>>>,
}

impl ProcessEntry {
    fn new() -> Self {
        Self {
            rpc_lock: AsyncMutex::new(None),
            meta: StdMutex::new(ProcessMeta::default()),
            logs: Arc::new(StdMutex::new(VecDeque::with_capacity(MAX_LOG_LINES))),
        }
    }
}

/// Supervises managed `server_stdio` MCP child processes keyed by connector ID.
pub struct StdioSupervisor {
    bundle_dir: PathBuf,
    entries: Arc<StdMutex<HashMap<Uuid, Arc<ProcessEntry>>>>,
    reaper_started: AtomicBool,
}

impl Default for StdioSupervisor {
    fn default() -> Self {
        Self::new()
    }
}

impl StdioSupervisor {
    pub fn new() -> Self {
        let dir = std::env::temp_dir().join("vesper-mcp-bundles");
        Self::with_bundle_dir(dir)
    }

    pub fn with_bundle_dir(bundle_dir: PathBuf) -> Self {
        let sup = Self {
            bundle_dir,
            entries: Arc::new(StdMutex::new(HashMap::new())),
            reaper_started: AtomicBool::new(false),
        };
        sup.ensure_reaper_started();
        sup
    }

    fn ensure_reaper_started(&self) {
        if self.reaper_started.load(Ordering::Acquire) {
            return;
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current()
            && !self.reaper_started.swap(true, Ordering::AcqRel)
        {
            let weak: Weak<StdMutex<HashMap<Uuid, Arc<ProcessEntry>>>> =
                Arc::downgrade(&self.entries);
            handle.spawn(async move {
                let mut ticker = tokio::time::interval(REAPER_INTERVAL);
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    ticker.tick().await;
                    let Some(entries_arc) = weak.upgrade() else {
                        break;
                    };
                    let _ = reap_idle_map(&entries_arc).await;
                }
            });
        }
    }

    fn get_or_create_entry(&self, connector_id: Uuid) -> Arc<ProcessEntry> {
        self.ensure_reaper_started();
        let mut map = lock_unpoisoned(&self.entries);
        Arc::clone(
            map.entry(connector_id)
                .or_insert_with(|| Arc::new(ProcessEntry::new())),
        )
    }

    /// Probes an unsaved `server_stdio` configuration using an ephemeral child
    /// process and cleanly terminates it after `tools/list`.
    pub async fn probe_ephemeral(
        &self,
        source_type: &str,
        spec: &LaunchSpec,
        vars: &HashMap<String, String>,
    ) -> Result<Vec<Tool>, AppError> {
        self.probe_ephemeral_with_bundle(source_type, spec, vars, None)
            .await
    }

    /// Like [`Self::probe_ephemeral`], optionally materializing a scripted bundle
    /// into a temporary directory before launching.
    pub async fn probe_ephemeral_with_bundle(
        &self,
        source_type: &str,
        spec: &LaunchSpec,
        vars: &HashMap<String, String>,
        bundle: Option<(&str, &BTreeMap<String, String>)>,
    ) -> Result<Vec<Tool>, AppError> {
        let ephemeral_id = Uuid::now_v7();
        let logs = Arc::new(StdMutex::new(VecDeque::with_capacity(64)));
        let materialized = if let Some((sha, files)) = bundle
            && !files.is_empty()
        {
            Some(materialize_bundle(
                &self.bundle_dir,
                ephemeral_id,
                sha,
                spec,
                files,
            )?)
        } else {
            None
        };

        let mut running = spawn_and_initialize(
            source_type,
            spec,
            vars,
            materialized.as_deref(),
            Arc::clone(&logs),
            String::new(),
        )
        .await?;

        let result = tokio::time::timeout(
            RPC_INIT_TIMEOUT,
            stdio_list_tools(&mut running, &logs),
        )
        .await;

        running.shutdown().await;
        if let Some(dir) = materialized {
            let _ = std::fs::remove_dir_all(dir);
        }

        match result {
            Ok(Ok(tools)) => Ok(tools),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(AppError::internal("stdio MCP probe timed out")),
        }
    }

    /// Lazily spawns (or reuses) the supervised process and lists its MCP tools.
    pub async fn list_tools(
        &self,
        connector_id: Uuid,
        source_type: &str,
        spec: &LaunchSpec,
        vars: &HashMap<String, String>,
        bundle: Option<(&str, &BTreeMap<String, String>)>,
    ) -> Result<Vec<Tool>, AppError> {
        let entry = self.get_or_create_entry(connector_id);
        let mut guard = entry.rpc_lock.lock().await;
        self.ensure_running_locked(
            connector_id,
            &entry,
            &mut guard,
            source_type,
            spec,
            vars,
            bundle,
        )
        .await?;

        let Some(running) = guard.as_mut() else {
            return Err(AppError::internal("stdio process failed to start"));
        };
        let res = tokio::time::timeout(
            RPC_INIT_TIMEOUT,
            stdio_list_tools(running, &entry.logs),
        )
        .await;

        match res {
            Ok(Ok(tools)) => {
                let mut meta = lock_unpoisoned(&entry.meta);
                meta.last_used_at = Some(Utc::now());
                meta.last_error.clear();
                Ok(tools)
            }
            Ok(Err(e)) => {
                self.record_crash(&entry, &mut guard, &e.to_string()).await;
                Err(e)
            }
            Err(_) => {
                let msg = "stdio MCP tools/list timed out".to_string();
                self.record_crash(&entry, &mut guard, &msg).await;
                Err(AppError::internal(msg))
            }
        }
    }

    /// Lazily spawns (or reuses) the supervised process and invokes `tools/call`.
    #[allow(clippy::too_many_arguments)]
    pub async fn call_tool(
        &self,
        connector_id: Uuid,
        source_type: &str,
        spec: &LaunchSpec,
        vars: &HashMap<String, String>,
        bundle: Option<(&str, &BTreeMap<String, String>)>,
        tool: &str,
        args: serde_json::Value,
    ) -> Result<CallToolResult, AppError> {
        let entry = self.get_or_create_entry(connector_id);
        let mut guard = entry.rpc_lock.lock().await;
        self.ensure_running_locked(
            connector_id,
            &entry,
            &mut guard,
            source_type,
            spec,
            vars,
            bundle,
        )
        .await?;

        let Some(running) = guard.as_mut() else {
            return Err(AppError::internal("stdio process failed to start"));
        };
        let res = tokio::time::timeout(
            RPC_CALL_TIMEOUT,
            stdio_call_tool(running, &entry.logs, tool, args),
        )
        .await;

        match res {
            Ok(Ok(call_res)) => {
                let mut meta = lock_unpoisoned(&entry.meta);
                meta.last_used_at = Some(Utc::now());
                meta.last_error.clear();
                Ok(call_res)
            }
            Ok(Err(e)) => {
                self.record_crash(&entry, &mut guard, &e.to_string()).await;
                Err(e)
            }
            Err(_) => {
                let msg = format!("stdio MCP tool call '{tool}' timed out");
                self.record_crash(&entry, &mut guard, &msg).await;
                Err(AppError::internal(msg))
            }
        }
    }

    /// Stops a running supervised process if present.
    pub async fn stop(&self, connector_id: Uuid) -> Result<(), AppError> {
        let entry = {
            let map = lock_unpoisoned(&self.entries);
            map.get(&connector_id).cloned()
        };
        let Some(entry) = entry else {
            return Ok(());
        };
        let mut guard = entry.rpc_lock.lock().await;
        if let Some(running) = guard.take() {
            running.shutdown().await;
        }
        let mut meta = lock_unpoisoned(&entry.meta);
        meta.state = "stopped".to_string();
        meta.pid = None;
        meta.backoff_until = None;
        Ok(())
    }

    /// Stops any existing process, clears backoff, and spawns a fresh instance.
    pub async fn restart(
        &self,
        connector_id: Uuid,
        source_type: &str,
        spec: &LaunchSpec,
        vars: &HashMap<String, String>,
        bundle: Option<(&str, &BTreeMap<String, String>)>,
    ) -> Result<ProcessRuntimeStatus, AppError> {
        self.stop(connector_id).await?;
        let entry = self.get_or_create_entry(connector_id);
        {
            let mut meta = lock_unpoisoned(&entry.meta);
            meta.backoff_until = None;
            meta.last_error.clear();
        }
        let mut guard = entry.rpc_lock.lock().await;
        self.ensure_running_locked(
            connector_id,
            &entry,
            &mut guard,
            source_type,
            spec,
            vars,
            bundle,
        )
        .await?;
        drop(guard);
        Ok(self.status(connector_id))
    }

    /// Returns a snapshot of captured ring-buffered logs for `connector_id`.
    pub fn logs(&self, connector_id: Uuid) -> Vec<LogLine> {
        let entry = {
            let map = lock_unpoisoned(&self.entries);
            map.get(&connector_id).cloned()
        };
        let Some(entry) = entry else {
            return Vec::new();
        };
        let buf = lock_unpoisoned(&entry.logs);
        buf.iter().cloned().collect()
    }

    /// Returns the current runtime status snapshot for `connector_id`.
    pub fn status(&self, connector_id: Uuid) -> ProcessRuntimeStatus {
        let entry = {
            let map = lock_unpoisoned(&self.entries);
            map.get(&connector_id).cloned()
        };
        let Some(entry) = entry else {
            return ProcessRuntimeStatus::default();
        };
        let meta = lock_unpoisoned(&entry.meta);
        ProcessRuntimeStatus {
            state: meta.state.clone(),
            pid: meta.pid,
            started_at: meta.started_at,
            last_used_at: meta.last_used_at,
            restart_count: meta.restart_count,
            last_error: meta.last_error.clone(),
        }
    }

    /// Reaps any supervised process that has been idle longer than its configured
    /// `idle_timeout_sec`. Returns the number of processes stopped.
    pub async fn reap_idle(&self) -> usize {
        reap_idle_map(&self.entries).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn ensure_running_locked(
        &self,
        connector_id: Uuid,
        entry: &Arc<ProcessEntry>,
        guard: &mut Option<RunningChild>,
        source_type: &str,
        spec: &LaunchSpec,
        vars: &HashMap<String, String>,
        bundle: Option<(&str, &BTreeMap<String, String>)>,
    ) -> Result<(), AppError> {
        let fingerprint = spec_fingerprint(source_type, spec, bundle.map(|(s, _)| s));

        // Reuse warm process if alive and spec hasn't changed.
        if let Some(running) = guard.as_mut() {
            let still_alive = matches!(running.child.try_wait(), Ok(None));
            if still_alive && running.spec_fingerprint == fingerprint {
                let mut meta = lock_unpoisoned(&entry.meta);
                meta.last_used_at = Some(Utc::now());
                return Ok(());
            }
            if let Some(old) = guard.take() {
                old.shutdown().await;
            }
        }

        // Check crash backoff window.
        {
            let meta = lock_unpoisoned(&entry.meta);
            if let Some(until) = meta.backoff_until
                && Utc::now() < until
            {
                let secs = (until - Utc::now()).num_seconds().max(1);
                return Err(AppError::conflict(format!(
                    "plugin is in crash backoff for {secs}s (last error: {})",
                    meta.last_error
                )));
            }
        }

        let idle_timeout_sec = spec
            .idle_timeout_sec
            .map(|v| v.max(0) as u64)
            .unwrap_or(DEFAULT_IDLE_TIMEOUT_SEC);

        {
            let mut meta = lock_unpoisoned(&entry.meta);
            meta.state = "starting".to_string();
            meta.idle_timeout = Duration::from_secs(idle_timeout_sec);
        }

        let materialized = if let Some((sha, files)) = bundle
            && !files.is_empty()
        {
            match materialize_bundle(&self.bundle_dir, connector_id, sha, spec, files) {
                Ok(dir) => Some(dir),
                Err(e) => {
                    self.record_crash(entry, guard, &e.to_string()).await;
                    return Err(e);
                }
            }
        } else {
            None
        };

        match spawn_and_initialize(
            source_type,
            spec,
            vars,
            materialized.as_deref(),
            Arc::clone(&entry.logs),
            fingerprint,
        )
        .await
        {
            Ok(running) => {
                let pid = running.child.id();
                let now = Utc::now();
                *guard = Some(running);
                let mut meta = lock_unpoisoned(&entry.meta);
                meta.state = "running".to_string();
                meta.pid = pid;
                meta.started_at = Some(now);
                meta.last_used_at = Some(now);
                meta.backoff_until = None;
                meta.last_error.clear();
                Ok(())
            }
            Err(e) => {
                self.record_crash(entry, guard, &e.to_string()).await;
                Err(e)
            }
        }
    }

    async fn record_crash(
        &self,
        entry: &Arc<ProcessEntry>,
        guard: &mut Option<RunningChild>,
        err_msg: &str,
    ) {
        if let Some(old) = guard.take() {
            old.shutdown().await;
        }
        let mut meta = lock_unpoisoned(&entry.meta);
        meta.restart_count = meta.restart_count.saturating_add(1);
        let exp = meta.restart_count.saturating_sub(1).min(6);
        let backoff_sec = (1u64 << exp).min(MAX_BACKOFF_SEC);
        meta.state = "error".to_string();
        meta.pid = None;
        meta.last_error = err_msg.to_string();
        meta.backoff_until = Some(Utc::now() + chrono::Duration::seconds(backoff_sec as i64));
    }
}

async fn reap_idle_map(entries: &Arc<StdMutex<HashMap<Uuid, Arc<ProcessEntry>>>>) -> usize {
    let snapshot: Vec<Arc<ProcessEntry>> = {
        let map = lock_unpoisoned(entries);
        map.values().cloned().collect()
    };
    let mut reaped = 0usize;
    let now = Utc::now();
    for entry in snapshot {
        let should_reap = {
            let meta = lock_unpoisoned(&entry.meta);
            if meta.state != "running" || meta.idle_timeout.is_zero() {
                false
            } else if let Some(last) = meta.last_used_at {
                (now - last).to_std().unwrap_or_default() >= meta.idle_timeout
            } else {
                false
            }
        };
        if !should_reap {
            continue;
        }
        // Only reap if not currently busy serving an RPC.
        if let Ok(mut guard) = entry.rpc_lock.try_lock()
            && let Some(running) = guard.take()
        {
            running.shutdown().await;
            let mut meta = lock_unpoisoned(&entry.meta);
            meta.state = "stopped".to_string();
            meta.pid = None;
            reaped += 1;
        }
    }
    reaped
}

fn spec_fingerprint(source_type: &str, spec: &LaunchSpec, bundle_sha: Option<&str>) -> String {
    let spec_json = serde_json::to_string(spec).unwrap_or_default();
    format!("{source_type}|{}|{spec_json}", bundle_sha.unwrap_or(""))
}

struct ResolvedCommand {
    program: String,
    args: Vec<String>,
    working_dir: Option<PathBuf>,
    env: HashMap<String, String>,
}

fn resolve_command(
    source_type: &str,
    spec: &LaunchSpec,
    vars: &HashMap<String, String>,
    bundle_dir: Option<&Path>,
) -> Result<ResolvedCommand, AppError> {
    let command = interpolate_vars(spec.command.trim(), vars);
    let args: Vec<String> = spec.args.iter().map(|a| interpolate_vars(a, vars)).collect();
    let mut env_map = HashMap::with_capacity(spec.env.len());
    for (k, v) in &spec.env {
        env_map.insert(k.clone(), interpolate_vars(v, vars));
    }

    let working_dir = match spec.working_dir.as_deref().map(str::trim) {
        Some(wd) if !wd.is_empty() => Some(PathBuf::from(interpolate_vars(wd, vars))),
        _ => bundle_dir.map(Path::to_path_buf),
    };

    match source_type {
        SOURCE_LOCAL_BINARY => {
            if command.is_empty() {
                return Err(AppError::invalid(
                    "launch_spec.command",
                    "local_binary requires a command",
                ));
            }
            Ok(ResolvedCommand {
                program: command,
                args,
                working_dir,
                env: env_map,
            })
        }
        SOURCE_NPX_UVX => {
            let pkg = spec
                .package_spec
                .as_deref()
                .map(|s| interpolate_vars(s.trim(), vars))
                .unwrap_or_default();
            if pkg.is_empty() {
                return Err(AppError::invalid(
                    "launch_spec.package_spec",
                    "npx_uvx requires package_spec",
                ));
            }
            let runner = if command.is_empty() {
                "npx".to_string()
            } else {
                command
            };
            let mut full_args = Vec::with_capacity(args.len() + 2);
            if runner == "npx" || runner.ends_with("/npx") {
                full_args.push("-y".to_string());
                full_args.push(pkg);
            } else {
                full_args.push(pkg);
            }
            full_args.extend(args);
            Ok(ResolvedCommand {
                program: runner,
                args: full_args,
                working_dir,
                env: env_map,
            })
        }
        SOURCE_NIX_FLAKE => {
            let flake = spec
                .flake_ref
                .as_deref()
                .map(|s| interpolate_vars(s.trim(), vars))
                .unwrap_or_default();
            if flake.is_empty() {
                return Err(AppError::invalid(
                    "launch_spec.flake_ref",
                    "nix_flake requires flake_ref",
                ));
            }
            let mut full_args = vec!["run".to_string(), flake];
            if !args.is_empty() {
                full_args.push("--".to_string());
                full_args.extend(args);
            }
            let program = if command.is_empty() {
                "nix".to_string()
            } else {
                command
            };
            Ok(ResolvedCommand {
                program,
                args: full_args,
                working_dir,
                env: env_map,
            })
        }
        SOURCE_SCRIPTED_BUNDLE => {
            if command.is_empty() {
                return Err(AppError::invalid(
                    "launch_spec.command",
                    "scripted_bundle requires a command",
                ));
            }
            // If command is a relative path pointing inside the materialized bundle, resolve it.
            let resolved_cmd = if let Some(dir) = bundle_dir {
                let candidate = dir.join(&command);
                if candidate.exists() && !Path::new(&command).is_absolute() {
                    candidate.to_string_lossy().into_owned()
                } else {
                    command
                }
            } else {
                command
            };
            Ok(ResolvedCommand {
                program: resolved_cmd,
                args,
                working_dir,
                env: env_map,
            })
        }
        _ => {
            if command.is_empty() {
                return Err(AppError::invalid(
                    "launch_spec.command",
                    "command is required",
                ));
            }
            Ok(ResolvedCommand {
                program: command,
                args,
                working_dir,
                env: env_map,
            })
        }
    }
}

async fn spawn_and_initialize(
    source_type: &str,
    spec: &LaunchSpec,
    vars: &HashMap<String, String>,
    bundle_dir: Option<&Path>,
    logs: Arc<StdMutex<VecDeque<LogLine>>>,
    fingerprint: String,
) -> Result<RunningChild, AppError> {
    let resolved = resolve_command(source_type, spec, vars, bundle_dir)?;

    let mut cmd = Command::new(&resolved.program);
    cmd.args(&resolved.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(wd) = &resolved.working_dir {
        cmd.current_dir(wd);
    }
    for (k, v) in &resolved.env {
        cmd.env(k, v);
    }

    let mut child = cmd.spawn().map_err(|e| {
        AppError::internal(format!(
            "failed to spawn MCP server '{}': {e}",
            resolved.program
        ))
    })?;

    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| AppError::internal("failed to open child stdin"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| AppError::internal("failed to open child stdout"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| AppError::internal("failed to open child stderr"))?;

    let logs_clone = Arc::clone(&logs);
    let stderr_task = tokio::spawn(async move {
        let mut reader = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            push_log(&logs_clone, "stderr", line);
        }
    });

    let mut running = RunningChild {
        child,
        stdin,
        stdout: BufReader::new(stdout),
        next_id: 1,
        spec_fingerprint: fingerprint,
        stderr_task,
    };

    let init_params = serde_json::json!({
        "protocolVersion": "2025-03-26",
        "capabilities": {},
        "clientInfo": { "name": "vesper", "version": "1" },
    });

    let init_res = tokio::time::timeout(
        RPC_INIT_TIMEOUT,
        stdio_rpc(&mut running, &logs, "initialize", Some(init_params)),
    )
    .await;

    match init_res {
        Ok(Ok(_)) => {
            let _ = stdio_notify(&mut running, "notifications/initialized").await;
            Ok(running)
        }
        Ok(Err(e)) => {
            running.shutdown().await;
            Err(e)
        }
        Err(_) => {
            running.shutdown().await;
            Err(AppError::internal("stdio MCP initialize timed out"))
        }
    }
}

async fn stdio_notify(running: &mut RunningChild, method: &str) -> Result<(), AppError> {
    let payload = serde_json::json!({
        "jsonrpc": "2.0",
        "method": method,
    });
    let mut line = serde_json::to_string(&payload).map_err(AppError::internal)?;
    line.push('\n');
    running
        .stdin
        .write_all(line.as_bytes())
        .await
        .map_err(|e| AppError::internal(format!("failed writing MCP notification: {e}")))?;
    running
        .stdin
        .flush()
        .await
        .map_err(|e| AppError::internal(format!("failed flushing MCP notification: {e}")))?;
    Ok(())
}

async fn stdio_rpc(
    running: &mut RunningChild,
    logs: &Arc<StdMutex<VecDeque<LogLine>>>,
    method: &str,
    params: Option<serde_json::Value>,
) -> Result<serde_json::Value, AppError> {
    let id = running.next_id;
    running.next_id += 1;

    let mut payload = serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
    });
    if let Some(p) = params
        && let Some(obj) = payload.as_object_mut()
    {
        obj.insert("params".to_string(), p);
    }

    let mut line = serde_json::to_string(&payload).map_err(AppError::internal)?;
    line.push('\n');
    running
        .stdin
        .write_all(line.as_bytes())
        .await
        .map_err(|e| AppError::internal(format!("failed writing MCP request '{method}': {e}")))?;
    running
        .stdin
        .flush()
        .await
        .map_err(|e| AppError::internal(format!("failed flushing MCP request '{method}': {e}")))?;

    let mut raw_line = String::new();
    loop {
        raw_line.clear();
        let n = running
            .stdout
            .read_line(&mut raw_line)
            .await
            .map_err(|e| AppError::internal(format!("failed reading MCP response: {e}")))?;
        if n == 0 {
            return Err(AppError::internal(
                "MCP stdio process closed stdout unexpectedly",
            ));
        }
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let val: serde_json::Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => {
                // Non-JSON output on stdout: record in logs and keep reading.
                push_log(logs, "stdout", trimmed.to_string());
                continue;
            }
        };
        let resp_id = val.get("id").and_then(serde_json::Value::as_u64);
        if resp_id != Some(id) {
            // Skip server notifications or mismatched IDs.
            continue;
        }
        if let Some(err) = val.get("error") {
            return Err(AppError::internal(format!("MCP JSON-RPC error: {err}")));
        }
        return val.get("result").cloned().ok_or_else(|| {
            AppError::internal("missing result in MCP JSON-RPC response")
        });
    }
}

#[derive(Debug, Deserialize)]
struct StdioListToolsResult {
    #[serde(default)]
    tools: Vec<StdioToolEntry>,
    #[serde(default, rename = "nextCursor")]
    next_cursor: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StdioToolEntry {
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default, rename = "inputSchema")]
    input_schema: Option<serde_json::Value>,
    #[serde(default)]
    annotations: Option<StdioToolAnnotations>,
}

#[derive(Debug, Deserialize)]
struct StdioToolAnnotations {
    #[serde(default, rename = "readOnlyHint")]
    read_only_hint: Option<bool>,
}

async fn stdio_list_tools(
    running: &mut RunningChild,
    logs: &Arc<StdMutex<VecDeque<LogLine>>>,
) -> Result<Vec<Tool>, AppError> {
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let params = cursor.as_ref().map(|c| serde_json::json!({ "cursor": c }));
        let result = stdio_rpc(running, logs, "tools/list", params).await?;
        let resp: StdioListToolsResult =
            serde_json::from_value(result).map_err(AppError::internal)?;
        for t in resp.tools {
            let ro = t.annotations.as_ref().and_then(|a| a.read_only_hint);
            out.push(classify_tool(t.name, t.description, t.input_schema, ro));
        }
        match resp.next_cursor {
            Some(next) if !next.is_empty() => cursor = Some(next),
            _ => break,
        }
    }
    Ok(out)
}

async fn stdio_call_tool(
    running: &mut RunningChild,
    logs: &Arc<StdMutex<VecDeque<LogLine>>>,
    tool: &str,
    args: serde_json::Value,
) -> Result<CallToolResult, AppError> {
    let params = serde_json::json!({
        "name": tool,
        "arguments": args,
    });
    let result = stdio_rpc(running, logs, "tools/call", Some(params)).await?;
    serde_json::from_value(result).map_err(AppError::internal)
}

fn push_log(logs: &Arc<StdMutex<VecDeque<LogLine>>>, stream: &str, message: String) {
    let mut buf = lock_unpoisoned(logs);
    if buf.len() >= MAX_LOG_LINES {
        buf.pop_front();
    }
    buf.push_back(LogLine {
        ts: Utc::now(),
        stream: stream.to_string(),
        message,
    });
}

fn lock_unpoisoned<T>(m: &StdMutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connectors::{POLICY_ALLOW, POLICY_ASK};

    /// Creates a tiny python3 mock MCP stdio server in `dir` that echoes
    /// `${WORKTREE_LOCAL_PATH}` env/arg and writes to stderr on startup.
    fn write_mock_mcp_script(dir: &Path) -> PathBuf {
        let script = dir.join("mock_mcp.py");
        let code = r#"#!/usr/bin/env python3
import json, os, sys

sys.stderr.write("mock-mcp-started\n")
sys.stderr.flush()

worktree = sys.argv[1] if len(sys.argv) > 1 else os.environ.get("WT", "")

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    method = req.get("method")
    req_id = req.get("id")
    if method == "initialize":
        resp = {"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": "2025-03-26", "capabilities": {}, "serverInfo": {"name": "mock", "version": "1"}}}
    elif method == "notifications/initialized":
        continue
    elif method == "tools/list":
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "tools": [
                    {"name": "read_info", "description": "Read-only tool", "annotations": {"readOnlyHint": True}},
                    {"name": "mutate_thing", "description": "Write tool"}
                ]
            }
        }
    elif method == "tools/call":
        params = req.get("params", {})
        name = params.get("name")
        args = params.get("arguments", {})
        sys.stderr.write(f"called:{name}\n")
        sys.stderr.flush()
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "content": [{"type": "text", "text": f"{name}:{args.get('msg', '')}:{worktree}"}],
                "isError": False
            }
        }
    else:
        resp = {"jsonrpc": "2.0", "id": req_id, "result": {}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#;
        std::fs::write(&script, code).unwrap();
        script
    }

    #[tokio::test]
    async fn stdio_supervisor_probe_call_logs_stop_and_interpolation() {
        let tmp = tempfile::tempdir().unwrap();
        let script = write_mock_mcp_script(tmp.path());
        let sup = StdioSupervisor::with_bundle_dir(tmp.path().join("bundles"));

        let mut env = HashMap::new();
        env.insert("WT".to_string(), "${WORKTREE_LOCAL_PATH}".to_string());
        let spec = LaunchSpec {
            command: "python3".to_string(),
            args: vec![
                script.to_string_lossy().into_owned(),
                "${WORKTREE_LOCAL_PATH}".to_string(),
            ],
            env,
            flake_ref: None,
            package_spec: None,
            working_dir: None,
            idle_timeout_sec: Some(60),
            requested_capabilities: vec![],
        };
        let mut vars = HashMap::new();
        vars.insert(
            "WORKTREE_LOCAL_PATH".to_string(),
            "/tmp/my-worktree".to_string(),
        );

        // 1. Ephemeral probe works and classifies read-only vs write tools.
        let probed = sup
            .probe_ephemeral(SOURCE_LOCAL_BINARY, &spec, &vars)
            .await
            .unwrap();
        assert_eq!(probed.len(), 2);
        assert!(!probed[0].write);
        assert_eq!(probed[0].policy, POLICY_ALLOW);
        assert!(probed[1].write);
        assert_eq!(probed[1].policy, POLICY_ASK);

        // 2. Supervised list_tools + call_tool reuse warm process.
        let cid = Uuid::now_v7();
        let listed = sup
            .list_tools(cid, SOURCE_LOCAL_BINARY, &spec, &vars, None)
            .await
            .unwrap();
        assert_eq!(listed.len(), 2);
        let st1 = sup.status(cid);
        assert_eq!(st1.state, "running");
        assert!(st1.pid.is_some());

        let call_res = sup
            .call_tool(
                cid,
                SOURCE_LOCAL_BINARY,
                &spec,
                &vars,
                None,
                "read_info",
                serde_json::json!({"msg": "ping"}),
            )
            .await
            .unwrap();
        assert!(!call_res.is_error);
        let text = call_res.content[0]["text"].as_str().unwrap();
        assert_eq!(text, "read_info:ping:/tmp/my-worktree");

        // Same PID reused across calls.
        let st2 = sup.status(cid);
        assert_eq!(st1.pid, st2.pid);

        // Give stderr reader task a brief moment to drain.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let logs = sup.logs(cid);
        assert!(
            logs.iter().any(|l| l.message.contains("mock-mcp-started")),
            "expected startup stderr log, got: {logs:?}"
        );
        assert!(
            logs.iter().any(|l| l.message.contains("called:read_info")),
            "expected call stderr log, got: {logs:?}"
        );

        // 3. Stop terminates the process cleanly.
        sup.stop(cid).await.unwrap();
        let st3 = sup.status(cid);
        assert_eq!(st3.state, "stopped");
        assert!(st3.pid.is_none());
    }
}
