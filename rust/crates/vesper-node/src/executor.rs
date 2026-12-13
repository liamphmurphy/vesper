//! Turn execution trait (`TurnExecutor`), Linux `bwrap` sandbox profile
//! (`NodeSandboxMode`), mid-turn `TurnJobRequest` handlers, and built-in
//! `ProcessTurnExecutor` for Zero-DB Plane 2 compute nodes.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Deserialize;
use tokio::fs;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use vesper_harness::agentdef::{HarnessKind, Mode, Resolved, ResolvedScope, Source};
use vesper_harness::core::{
    Event, EventBody, ImageAttachment, Turn as HarnessTurn, Workspace as HarnessWorkspace,
};
use vesper_harness::registry;
use vesper_proto::runner_node::{
    PreparedCredentialBundle, PreparedTurnSpec, RulesFileSpec, TurnJobKind, TurnJobRequest,
    TurnJobResult,
};
use vesper_proto::runner_node::{RunnerTurnEvent, RunnerTurnUsage};

use crate::blobs::NodeCasBlobClient;
use crate::credentials::{ZeroizingCredentialGuard, validate_safe_relative_path, zeroize_bundle};
use crate::error::NodeError;
use crate::git::{
    DEFAULT_GIT_AUTHOR_EMAIL, DEFAULT_GIT_AUTHOR_NAME, capture_and_push_shadow_checkpoint,
    check_git_clean_worktree, cleanup_isolated_subagent_worktree, ensure_local_exclude_patterns,
    prepare_isolated_subagent_worktree, prepare_repo_checkouts, resolve_and_push_branch,
    resolve_repo_target_dir, synthesize_and_cleanup_subagent_worktree,
};
use crate::timing::TurnTimer;

/// Default bucket used for best-effort turn transcript CAS uploads.
const DEFAULT_TRANSCRIPT_BUCKET: &str = "run-logs";

/// Maximum combined stdout/stderr bytes retained per PR gate check receipt.
const MAX_GATE_CHECK_OUTPUT_BYTES: usize = 64 * 1024;

/// Boxed async turn execution future (`#[async_trait]`-free).
pub type BoxTurnFuture<'a> =
    Pin<Box<dyn Future<Output = Result<TurnSettlement, NodeError>> + Send + 'a>>;

/// Sandbox isolation profile used by [`ProcessTurnExecutor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NodeSandboxMode {
    #[default]
    Process,
    Bwrap,
}

impl NodeSandboxMode {
    #[must_use]
    pub fn from_env() -> Self {
        for var in ["RUNNER_BACKEND", "VESPER_RUNNER_PROFILE"] {
            if let Ok(raw) = std::env::var(var)
                && raw.trim().eq_ignore_ascii_case("bwrap")
            {
                return Self::Bwrap;
            }
        }
        Self::Process
    }
}

/// Per-turn runtime handles passed into [`TurnExecutor::execute_turn`].
pub struct TurnExecutionContext {
    pub lease_id: String,
    pub spec: PreparedTurnSpec,
    pub cancel: CancellationToken,
    pub steer_rx: mpsc::UnboundedReceiver<String>,
    pub event_tx: mpsc::UnboundedSender<RunnerTurnEvent>,
}

/// Terminal settlement summary returned by a [`TurnExecutor`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnSettlement {
    pub session_id: Option<String>,
    pub exit_code: Option<i32>,
    pub usage: RunnerTurnUsage,
    pub final_text: String,
    pub checkpoint_branch: Option<String>,
    pub commit_sha: Option<String>,
    pub checkpoint_error: Option<String>,
    pub error: Option<String>,
}

/// Pluggable turn execution engine driven by [`crate::link::NodeLinkClient`].
pub trait TurnExecutor: Send + Sync + 'static {
    fn execute_turn<'a>(&'a self, ctx: TurnExecutionContext) -> BoxTurnFuture<'a>;

    fn execute_turn_job<'a>(
        &'a self,
        req: TurnJobRequest,
        cancel: CancellationToken,
        event_tx: mpsc::UnboundedSender<RunnerTurnEvent>,
    ) -> Pin<Box<dyn Future<Output = TurnJobResult> + Send + 'a>> {
        let _ = (cancel, event_tx);
        Box::pin(async move {
            TurnJobResult {
                job_id: req.job_id,
                run_id: req.run_id,
                kind: req.kind,
                ok: false,
                result: serde_json::Value::Null,
                error: Some("turn job handler not configured".to_string()),
            }
        })
    }
}

/// Configuration for [`ProcessTurnExecutor`].
#[derive(Debug, Clone)]
pub struct ProcessTurnExecutorConfig {
    pub data_dir: PathBuf,
    /// Optional binary overrides keyed by CLI binary name (`"claude"`, `"codex"`, `"agy"`).
    pub binary_overrides: BTreeMap<String, PathBuf>,
    /// Optional explicit command argv used when `spec.backend` is `"command"` / `"fake"`
    /// or when overriding process execution in tests.
    pub custom_command: Option<Vec<String>>,
    /// Host sandbox mode (`Process` or Linux `Bwrap`).
    pub sandbox_mode: NodeSandboxMode,
    /// Extra environment for every harness/command child, applied after the
    /// inherited env and before spec/adapter env (e.g. a login-shell `PATH`).
    pub extra_env: BTreeMap<String, String>,
}

impl ProcessTurnExecutorConfig {
    /// Builds a config rooted at `data_dir`, reading `RUNNER_CLAUDE_BIN`,
    /// `RUNNER_CODEX_BIN`, `RUNNER_ANTIGRAVITY_BIN`, `RUNNER_BACKEND`, and
    /// `VESPER_RUNNER_PROFILE` from the environment.
    #[must_use]
    pub fn from_env(data_dir: impl Into<PathBuf>) -> Self {
        let mut binary_overrides = BTreeMap::new();
        for (cli_name, env_var) in [
            ("claude", "RUNNER_CLAUDE_BIN"),
            ("codex", "RUNNER_CODEX_BIN"),
            ("agy", "RUNNER_ANTIGRAVITY_BIN"),
        ] {
            if let Ok(val) = std::env::var(env_var) {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    binary_overrides.insert(cli_name.to_string(), PathBuf::from(trimmed));
                }
            }
        }
        Self {
            data_dir: data_dir.into(),
            binary_overrides,
            custom_command: None,
            sandbox_mode: NodeSandboxMode::from_env(),
            extra_env: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn with_extra_env(mut self, env: BTreeMap<String, String>) -> Self {
        self.extra_env = env;
        self
    }

    #[must_use]
    pub fn with_binary_override(
        mut self,
        cli_name: impl Into<String>,
        path: impl Into<PathBuf>,
    ) -> Self {
        self.binary_overrides.insert(cli_name.into(), path.into());
        self
    }

    #[must_use]
    pub fn with_custom_command(mut self, argv: Vec<String>) -> Self {
        self.custom_command = Some(argv);
        self
    }

    #[must_use]
    pub fn with_sandbox_mode(mut self, mode: NodeSandboxMode) -> Self {
        self.sandbox_mode = mode;
        self
    }
}

/// Built-in [`TurnExecutor`] that materializes git checkouts, checkpoint hydration,
/// `RulesFileSpec`s, `ZeroizingCredentialGuard`, and `NodeCasBlobClient` attachments
/// under `<data_dir>/workspaces/<run_id>` and runs the configured harness CLI (optionally
/// wrapped in Linux `bwrap`) while streaming [`RunnerTurnEvent`]s.
#[derive(Debug, Clone)]
pub struct ProcessTurnExecutor {
    cfg: ProcessTurnExecutorConfig,
    blobs: Option<Arc<NodeCasBlobClient>>,
}

struct HarnessProcessInput<'a> {
    workspace_dir: &'a Path,
    spec: &'a PreparedTurnSpec,
    launch_env_base: &'a BTreeMap<String, String>,
    image_attachments: Vec<ImageAttachment>,
    custom_command_override: Option<&'a [String]>,
    cancel: &'a CancellationToken,
    /// Set for a subagent job: its own spec, its policy-only token and id.
    subagent: Option<SubagentHarness<'a>>,
    /// Stage timing, for a main turn's `turn_timing` event.
    timer: Option<&'a mut TurnTimer>,
}

/// How a subagent job's harness differs from a main turn's.
struct SubagentHarness<'a> {
    job_id: &'a str,
    resolved: Option<&'a Resolved>,
    policy_token: Option<&'a str>,
}

impl ProcessTurnExecutor {
    #[must_use]
    pub fn new(cfg: ProcessTurnExecutorConfig, blobs: Option<Arc<NodeCasBlobClient>>) -> Self {
        Self { cfg, blobs }
    }

    /// Resolves the per-run workspace path `<data_dir>/workspaces/<run_id>`.
    pub fn workspace_dir_for_run(&self, run_id: &str) -> Result<PathBuf, NodeError> {
        let rel = validate_safe_relative_path(run_id)?;
        if rel.components().count() != 1 {
            return Err(NodeError::InvalidInput(format!(
                "run_id must be a single safe path segment: {run_id:?}"
            )));
        }
        Ok(self.cfg.data_dir.join("workspaces").join(rel))
    }

    fn cache_dir(&self) -> PathBuf {
        self.cfg.data_dir.join("cache")
    }

    fn scratch_root(&self) -> PathBuf {
        self.cfg.data_dir.join("scratch")
    }

    fn wrap_command_argv(
        &self,
        workspace_dir: &Path,
        cache_dir: &Path,
        scratch_root: &Path,
        argv: Vec<String>,
    ) -> Result<Vec<String>, NodeError> {
        if argv.is_empty() {
            return Err(NodeError::InvalidInput(
                "command argv must not be empty".into(),
            ));
        }
        match self.cfg.sandbox_mode {
            NodeSandboxMode::Process => Ok(argv),
            NodeSandboxMode::Bwrap => {
                let bwrap_bin = match std::env::var("VESPER_BWRAP_BIN") {
                    Ok(raw) => {
                        let trimmed = raw.trim();
                        if trimmed.is_empty() {
                            return Err(NodeError::InvalidInput(
                                "VESPER_BWRAP_BIN must not be empty when set".into(),
                            ));
                        }
                        trimmed.to_string()
                    }
                    Err(_) => "bwrap".to_string(),
                };

                let ws_str = workspace_dir.to_string_lossy().into_owned();
                let cache_str = cache_dir.to_string_lossy().into_owned();
                let scratch_str = scratch_root.to_string_lossy().into_owned();

                let mut wrapped = Vec::with_capacity(23 + argv.len());
                wrapped.extend([
                    bwrap_bin,
                    "--ro-bind".to_string(),
                    "/".to_string(),
                    "/".to_string(),
                    "--dev".to_string(),
                    "/dev".to_string(),
                    "--proc".to_string(),
                    "/proc".to_string(),
                    "--tmpfs".to_string(),
                    "/tmp".to_string(),
                    "--bind".to_string(),
                    ws_str.clone(),
                    ws_str.clone(),
                    "--bind".to_string(),
                    cache_str.clone(),
                    cache_str,
                    "--bind".to_string(),
                    scratch_str.clone(),
                    scratch_str,
                    "--die-with-parent".to_string(),
                    "--chdir".to_string(),
                    ws_str,
                    "--".to_string(),
                ]);
                wrapped.extend(argv);
                Ok(wrapped)
            }
        }
    }

    async fn run_harness_process(
        &self,
        input: HarnessProcessInput<'_>,
        steer_rx: &mut mpsc::UnboundedReceiver<String>,
        event_tx: &mpsc::UnboundedSender<RunnerTurnEvent>,
    ) -> Result<(TurnSettlement, Vec<u8>), NodeError> {
        let HarnessProcessInput {
            workspace_dir,
            spec,
            launch_env_base,
            image_attachments,
            custom_command_override,
            cancel,
            subagent,
            mut timer,
        } = input;
        let cache_dir = self.cache_dir();
        let scratch_root = self.scratch_root();
        fs::create_dir_all(workspace_dir).await?;
        fs::create_dir_all(&cache_dir).await?;
        fs::create_dir_all(&scratch_root).await?;

        // Credential values scrubbed from every stored event.
        let mut sensitive: Vec<String> = launch_env_base
            .values()
            .filter(|v| v.len() >= 6)
            .cloned()
            .collect();
        sensitive.extend(spec.mcp_token.iter().filter(|v| v.len() >= 6).cloned());
        // Node-level extras (e.g. a login-shell PATH) layer over the inherited
        // process env; credentials, spec and adapter env override them.
        let mut launch_env = self.cfg.extra_env.clone();
        launch_env.extend(launch_env_base.clone());
        launch_env.insert("VESPER_TURN_ID".to_string(), spec.turn_id.clone());
        launch_env.insert("VESPER_RUN_ID".to_string(), spec.run_id.clone());
        launch_env.insert("VESPER_TURN_PROMPT".to_string(), spec.prompt.clone());
        if let Some(mcp_url) = &spec.mcp_url {
            launch_env.insert("VESPER_MCP_URL".to_string(), mcp_url.clone());
        }
        if let Some(sub) = &subagent {
            // The policy endpoint judges a subagent's tools against its own
            // spec only when the hook sends this id.
            launch_env.insert("VESPER_SUBAGENT_JOB_ID".to_string(), sub.job_id.to_string());
        } else if let Some(mcp_token) = &spec.mcp_token {
            launch_env.insert("VESPER_TOKEN".to_string(), mcp_token.clone());
        }

        let effective_custom = custom_command_override.or(self.cfg.custom_command.as_deref());
        let (raw_argv, mut parser_opt) = if let Some(custom) = effective_custom {
            if custom.is_empty() {
                return Err(NodeError::InvalidInput(
                    "ProcessTurnExecutor custom_command must not be empty".into(),
                ));
            }
            (custom.to_vec(), None)
        } else {
            let kind = resolve_harness_kind(&spec.backend).ok_or_else(|| {
                NodeError::InvalidInput(format!("unsupported turn backend {:?}", spec.backend))
            })?;
            let adapter = registry::for_name(kind.as_str())
                .map_err(|e| NodeError::InvalidInput(e.to_string()))?;

            let ws = HarnessWorkspace {
                dependency_cache_dir: cache_dir.to_string_lossy().into_owned(),
                dir: workspace_dir.to_string_lossy().into_owned(),
                mcp_url: spec
                    .mcp_url
                    .clone()
                    .unwrap_or_else(|| "http://127.0.0.1:8000/mcp".to_string()),
                // Subagents get no Vesper MCP tools, only a policy token.
                token: if subagent.is_some() {
                    String::new()
                } else {
                    spec.mcp_token.clone().unwrap_or_default()
                },
                token_env: "VESPER_TOKEN".to_string(),
                policy_token: subagent
                    .as_ref()
                    .and_then(|s| s.policy_token)
                    .unwrap_or_default()
                    .to_string(),
                container_sandbox: true,
                policy_hook_command: Vec::new(),
                policy_wait_secs: spec.approval_wait_secs,
            };

            let resolved_scopes = spec
                .scopes
                .iter()
                .map(|s| ResolvedScope {
                    scope: s.clone(),
                    mode: Mode::Allowed,
                    source: Source::Agent,
                })
                .collect();
            let model_str = spec.model.clone().unwrap_or_default();
            let mut harness_options = BTreeMap::new();
            if let Some(effort) = spec
                .effort
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                harness_options.insert("effort".to_string(), effort.to_string());
            }
            let resolved = match subagent.as_ref().and_then(|s| s.resolved) {
                Some(sub_spec) => Resolved {
                    harness: kind.as_str().to_string(),
                    ..sub_spec.clone()
                },
                None => Resolved {
                    harness: kind.as_str().to_string(),
                    model: model_str.clone(),
                    scopes: resolved_scopes,
                    harness_options,
                    ..Resolved::default()
                },
            };
            let model_str = resolved.model.clone();
            // Keep `config_tag` empty on main turns (seq > 0) so harnesses like
            // Antigravity write into the persistent `$HOME` and can resume
            // conversations on follow-up turns; isolate subagents (seq == 0)
            // sharing the workspace concurrently.
            let config_tag = if spec.seq == 0 && !spec.turn_id.trim().is_empty() {
                format!("subagent-{}", spec.turn_id.trim())
            } else {
                String::new()
            };
            let turn = HarnessTurn {
                spec: resolved,
                prompt: spec.prompt.clone(),
                session_id: spec.resume_session_id.clone().unwrap_or_default(),
                images: image_attachments,
                system_append: spec.system_append.clone().unwrap_or_default(),
                config_tag,
            };

            let inv = adapter
                .invocation(&ws, &turn)
                .map_err(|e| NodeError::Protocol(e.to_string()))?;
            if inv.argv.is_empty() {
                return Err(NodeError::Protocol(
                    "harness invocation returned empty argv".into(),
                ));
            }
            for (rel_raw, content) in inv.files {
                let rel = validate_safe_relative_path(&rel_raw)?;
                let target = workspace_dir.join(rel);
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).await?;
                }
                fs::write(&target, &content).await?;
            }
            for (k, v) in inv.env {
                launch_env.insert(k, v);
            }

            let mut argv = inv.argv;
            if let Some(bin_name) = Path::new(&argv[0]).file_name().and_then(|s| s.to_str())
                && let Some(override_bin) = self.cfg.binary_overrides.get(bin_name)
            {
                argv[0] = override_bin.to_string_lossy().into_owned();
            }
            let parser = adapter.new_parser(&model_str);
            (argv, Some(parser))
        };

        let argv = self.wrap_command_argv(workspace_dir, &cache_dir, &scratch_root, raw_argv)?;

        let mut cmd = Command::new(&argv[0]);
        if argv.len() > 1 {
            cmd.args(&argv[1..]);
        }
        cmd.current_dir(workspace_dir)
            .envs(&launch_env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        if let Some(t) = timer.as_deref_mut() {
            t.spawn_started();
        }
        let mut child = cmd.spawn()?;
        if let Some(t) = timer.as_deref_mut() {
            t.harness_started();
        }
        let mut child_stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| NodeError::Protocol("child stdout pipe unavailable".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| NodeError::Protocol("child stderr pipe unavailable".into()))?;

        let stderr_task = tokio::spawn(async move {
            let mut reader = BufReader::new(stderr).lines();
            let mut collected = Vec::new();
            while let Ok(Some(line)) = reader.next_line().await {
                if collected.len() < 32 {
                    collected.push(line);
                }
            }
            collected.join("\n")
        });

        let mut stdout_lines = BufReader::new(stdout).lines();
        let mut raw_final_text = String::new();
        let mut custom_usage = RunnerTurnUsage::default();
        // Only a main turn's context is the chat's; a subagent's is its own.
        let record_context = subagent.is_none();
        let mut context = ContextTracker::default();
        let mut transcript_bytes: Vec<u8> = Vec::new();
        let mut timed_out = false;
        let mut cancelled = false;

        let timeout_dur = spec
            .timeout_secs
            .filter(|&s| s > 0)
            .map(Duration::from_secs);
        let mut timeout_fut: Pin<Box<tokio::time::Sleep>> = Box::pin(tokio::time::sleep(
            timeout_dur.unwrap_or(Duration::from_secs(86_400 * 365)),
        ));
        let has_timeout = timeout_dur.is_some();

        loop {
            tokio::select! {
                () = cancel.cancelled() => {
                    cancelled = true;
                    let _ = child.kill().await;
                    break;
                }
                () = &mut timeout_fut, if has_timeout => {
                    timed_out = true;
                    let _ = child.kill().await;
                    break;
                }
                maybe_steer = steer_rx.recv() => {
                    if let Some(msg) = maybe_steer {
                        let _ = event_tx.send(RunnerTurnEvent::Lifecycle {
                            state: "steered".to_string(),
                            detail: Some(msg.clone()),
                        });
                        if let Some(stdin) = &mut child_stdin {
                            let mut line = msg.into_bytes();
                            line.push(b'\n');
                            let _ = stdin.write_all(&line).await;
                            let _ = stdin.flush().await;
                        }
                    }
                }
                line_res = stdout_lines.next_line() => {
                    match line_res {
                        Ok(Some(line)) => {
                            transcript_bytes.extend_from_slice(line.as_bytes());
                            transcript_bytes.push(b'\n');
                            if let Some(parser) = &mut parser_opt {
                                for ev in parser.line(line.as_bytes()) {
                                    if let Some(stored) = stored_run_event(&ev, &sensitive) {
                                        let _ = event_tx.send(stored);
                                    }
                                    if let Some(mapped) = map_harness_event(&ev) {
                                        if matches!(mapped, RunnerTurnEvent::TextDelta { .. })
                                            && let Some(t) = timer.as_deref_mut()
                                        {
                                            t.first_text();
                                        }
                                        let _ = event_tx.send(mapped);
                                    }
                                }
                                if record_context
                                    && let Some(ev) = context.observe(parser.context_tokens())
                                {
                                    let _ = event_tx.send(ev);
                                }
                            } else if let Ok(ev) = serde_json::from_str::<RunnerTurnEvent>(&line) {
                                match &ev {
                                    RunnerTurnEvent::TextDelta { delta } => {
                                        if let Some(t) = timer.as_deref_mut() {
                                            t.first_text();
                                        }
                                        raw_final_text.push_str(delta);
                                    }
                                    RunnerTurnEvent::Usage { usage } => {
                                        custom_usage = usage.clone();
                                    }
                                    _ => {}
                                }
                                let _ = event_tx.send(ev);
                            } else {
                                if !raw_final_text.is_empty() {
                                    raw_final_text.push('\n');
                                }
                                raw_final_text.push_str(&line);
                                if let Some(t) = timer.as_deref_mut() {
                                    t.first_text();
                                }
                                let _ = event_tx.send(RunnerTurnEvent::TextDelta {
                                    delta: line,
                                });
                            }
                        }
                        Ok(None) => break,
                        Err(err) => {
                            let _ = child.kill().await;
                            return Err(NodeError::Io(err));
                        }
                    }
                }
            }
        }

        drop(child_stdin);
        let exit_status = child.wait().await?;
        let stderr_summary = stderr_task.await.unwrap_or_default();

        if cancelled {
            return Err(NodeError::Cancelled);
        }

        if timed_out {
            let final_text = if let Some(parser) = parser_opt {
                let res = parser.result();
                if res.final_text.is_empty() {
                    raw_final_text
                } else {
                    res.final_text
                }
            } else {
                raw_final_text
            };
            return Ok((
                TurnSettlement {
                    session_id: spec.resume_session_id.clone(),
                    exit_code: exit_status.code().or(Some(124)),
                    usage: RunnerTurnUsage {
                        context_tokens: context.last(),
                        ..custom_usage
                    },
                    final_text,
                    checkpoint_branch: spec.checkpoint_branch.clone(),
                    commit_sha: None,
                    checkpoint_error: None,
                    error: Some("turn execution timed out".to_string()),
                },
                transcript_bytes,
            ));
        }

        let exit_code = exit_status.code();
        let settlement = if let Some(parser) = parser_opt {
            let res = parser.result();
            let usage = RunnerTurnUsage {
                input_tokens: res.usage.input_tokens,
                output_tokens: res.usage.output_tokens,
                cache_read_tokens: res.usage.cached_tokens,
                cache_write_tokens: 0,
                cost_usd: res.usage.cost_usd,
                context_tokens: if record_context {
                    res.usage.context_tokens
                } else {
                    0
                },
            };
            let error = if res.is_error && !res.error.is_empty() {
                Some(res.error)
            } else if !exit_status.success() {
                let detail = if stderr_summary.trim().is_empty() {
                    format!("harness exited with status {exit_status}")
                } else {
                    format!("harness exited with status {exit_status}: {stderr_summary}")
                };
                Some(detail)
            } else {
                None
            };
            let session_id = if res.session_id.is_empty() {
                spec.resume_session_id.clone()
            } else {
                Some(res.session_id)
            };
            TurnSettlement {
                session_id,
                exit_code,
                usage,
                final_text: res.final_text,
                checkpoint_branch: spec.checkpoint_branch.clone(),
                commit_sha: None,
                checkpoint_error: None,
                error,
            }
        } else {
            let error = if exit_status.success() {
                None
            } else if stderr_summary.trim().is_empty() {
                Some(format!("command exited with status {exit_status}"))
            } else {
                Some(format!(
                    "command exited with status {exit_status}: {stderr_summary}"
                ))
            };
            TurnSettlement {
                session_id: spec.resume_session_id.clone(),
                exit_code,
                usage: custom_usage,
                final_text: raw_final_text,
                checkpoint_branch: spec.checkpoint_branch.clone(),
                commit_sha: None,
                checkpoint_error: None,
                error,
            }
        };

        Ok((settlement, transcript_bytes))
    }

    async fn execute_subagent_job(
        &self,
        req: TurnJobRequest,
        cancel: CancellationToken,
        event_tx: mpsc::UnboundedSender<RunnerTurnEvent>,
    ) -> TurnJobResult {
        let mut payload: SubagentJobPayload = match serde_json::from_value(req.payload) {
            Ok(p) => p,
            Err(err) => {
                return TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: TurnJobKind::Subagent,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some(format!("invalid subagent job payload: {err}")),
                };
            }
        };

        let workspace_dir = match self.workspace_dir_for_run(&req.run_id) {
            Ok(dir) => dir,
            Err(err) => {
                zeroize_bundle(&mut payload.credentials);
                return TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: TurnJobKind::Subagent,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some(err.to_string()),
                };
            }
        };

        if let Err(err) = fs::create_dir_all(&workspace_dir).await {
            zeroize_bundle(&mut payload.credentials);
            return TurnJobResult {
                job_id: req.job_id,
                run_id: req.run_id,
                kind: TurnJobKind::Subagent,
                ok: false,
                result: serde_json::Value::Null,
                error: Some(err.to_string()),
            };
        }

        let scratch_root = self.scratch_root();
        let cred_bundle = std::mem::take(&mut payload.credentials);
        let isolated_wt = if payload.isolated {
            match prepare_isolated_subagent_worktree(
                &workspace_dir,
                &scratch_root,
                &req.job_id,
                &payload.env,
                &cancel,
            )
            .await
            {
                Ok(wt) => wt,
                Err(err) => {
                    let mut scrub = cred_bundle;
                    zeroize_bundle(&mut scrub);
                    return TurnJobResult {
                        job_id: req.job_id,
                        run_id: req.run_id,
                        kind: TurnJobKind::Subagent,
                        ok: false,
                        result: serde_json::Value::Null,
                        error: Some(err.to_string()),
                    };
                }
            }
        } else {
            None
        };

        let exec_dir = isolated_wt
            .as_ref()
            .map_or_else(|| workspace_dir.clone(), |wt| wt.worktree_dir.clone());

        let cred_guard = match ZeroizingCredentialGuard::materialize_for_workspace(
            &scratch_root,
            Some(&exec_dir),
            &payload.env,
            cred_bundle,
        ) {
            Ok(g) => g,
            Err(err) => {
                if let Some(ref wt) = isolated_wt {
                    cleanup_isolated_subagent_worktree(
                        &wt.parent_dir,
                        &wt.worktree_dir,
                        &payload.env,
                    )
                    .await;
                }
                return TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: TurnJobKind::Subagent,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some(err.to_string()),
                };
            }
        };

        let backend = if payload.backend.trim().is_empty() {
            if payload.custom_command.is_some() || self.cfg.custom_command.is_some() {
                "command".to_string()
            } else {
                "claude-code".to_string()
            }
        } else {
            payload.backend.clone()
        };

        let policy_token = payload.hook_token().map(str::to_string);
        let resolved_spec = payload.resolved_spec.take();
        let sub_spec = PreparedTurnSpec {
            turn_id: format!("subagent-{}", req.job_id),
            run_id: req.run_id.clone(),
            backend,
            model: payload.model,
            effort: payload.effort,
            prompt: payload.prompt,
            system_append: payload.system_append,
            mcp_url: payload.mcp_url,
            mcp_token: None,
            scopes: payload.scopes,
            timeout_secs: payload.timeout_secs,
            ..PreparedTurnSpec::default()
        };

        let (_steer_tx, mut steer_rx) = mpsc::unbounded_channel();
        let (raw_event_tx, mut raw_event_rx) = mpsc::unbounded_channel::<RunnerTurnEvent>();
        let forwarder = tokio::spawn(async move {
            let mut tool_calls: i64 = 0;
            while let Some(ev) = raw_event_rx.recv().await {
                match ev {
                    RunnerTurnEvent::ToolCall { .. } => {
                        tool_calls += 1;
                        let _ = event_tx.send(ev);
                    }
                    RunnerTurnEvent::ToolResult { .. } => {
                        let _ = event_tx.send(ev);
                    }
                    _ => {}
                }
            }
            tool_calls
        });

        let run_res = self
            .run_harness_process(
                HarnessProcessInput {
                    workspace_dir: &exec_dir,
                    spec: &sub_spec,
                    launch_env_base: cred_guard.env(),
                    image_attachments: Vec::new(),
                    custom_command_override: payload.custom_command.as_deref(),
                    cancel: &cancel,
                    subagent: Some(SubagentHarness {
                        job_id: &req.job_id,
                        resolved: resolved_spec.as_ref(),
                        policy_token: policy_token.as_deref(),
                    }),
                    timer: None,
                },
                &mut steer_rx,
                &raw_event_tx,
            )
            .await;
        drop(raw_event_tx);
        let observed_tool_calls = forwarder.await.unwrap_or(0);

        let merge_outcome = if let Some(ref wt) = isolated_wt {
            match run_res {
                Ok(_) => {
                    synthesize_and_cleanup_subagent_worktree(
                        wt,
                        &scratch_root,
                        cred_guard.env(),
                        cred_guard.materialized_files(),
                    )
                    .await
                }
                Err(_) => {
                    cleanup_isolated_subagent_worktree(
                        &wt.parent_dir,
                        &wt.worktree_dir,
                        cred_guard.env(),
                    )
                    .await;
                    Ok(Default::default())
                }
            }
        } else {
            Ok(Default::default())
        };

        drop(cred_guard);

        let (settlement, _) = match run_res {
            Ok(pair) => pair,
            Err(err) => {
                return TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: TurnJobKind::Subagent,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some(err.to_string()),
                };
            }
        };

        let merge = match merge_outcome {
            Ok(m) => m,
            Err(err) => {
                return TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: TurnJobKind::Subagent,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some(err.to_string()),
                };
            }
        };

        let mut result_obj = serde_json::json!({
            "result_text": settlement.final_text,
            "input_tokens": settlement.usage.input_tokens,
            "output_tokens": settlement.usage.output_tokens,
            "cached_tokens": settlement.usage.cache_read_tokens,
            "cost_usd": settlement.usage.cost_usd,
            "tool_calls": observed_tool_calls,
        });
        if isolated_wt.is_some()
            && let Some(map) = result_obj.as_object_mut()
        {
            map.insert(
                "merge_status".to_string(),
                serde_json::Value::String(merge.merge_status),
            );
            map.insert(
                "conflict_files".to_string(),
                serde_json::json!(merge.conflict_files),
            );
        }

        let ok = settlement.error.is_none();
        TurnJobResult {
            job_id: req.job_id,
            run_id: req.run_id,
            kind: TurnJobKind::Subagent,
            ok,
            result: result_obj,
            error: settlement.error,
        }
    }

    async fn execute_pr_gate_job(
        &self,
        req: TurnJobRequest,
        cancel: CancellationToken,
    ) -> TurnJobResult {
        let payload: PrGateJobPayload = match serde_json::from_value(req.payload) {
            Ok(p) => p,
            Err(err) => {
                return TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: TurnJobKind::PrGate,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some(format!("invalid pr_gate job payload: {err}")),
                };
            }
        };

        let workspace_dir = match self.workspace_dir_for_run(&req.run_id) {
            Ok(dir) => dir,
            Err(err) => {
                return TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: TurnJobKind::PrGate,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some(err.to_string()),
                };
            }
        };

        if !fs::metadata(&workspace_dir).await.is_ok_and(|m| m.is_dir()) {
            return TurnJobResult {
                job_id: req.job_id,
                run_id: req.run_id,
                kind: TurnJobKind::PrGate,
                ok: false,
                result: serde_json::Value::Null,
                error: Some(format!(
                    "workspace directory does not exist: {}",
                    workspace_dir.display()
                )),
            };
        }

        let repo_dir = match payload
            .directory
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty() && *d != ".")
        {
            Some(dir) => match resolve_repo_target_dir(&workspace_dir, dir) {
                Ok(d) => d,
                Err(err) => {
                    return TurnJobResult {
                        job_id: req.job_id,
                        run_id: req.run_id,
                        kind: TurnJobKind::PrGate,
                        ok: false,
                        result: serde_json::Value::Null,
                        error: Some(err.to_string()),
                    };
                }
            },
            None => workspace_dir.clone(),
        };

        let checks = if payload.checks.is_empty() && payload.op.as_deref() != Some("infer") {
            load_checks_from_gates_yaml(&repo_dir).await
        } else {
            payload.checks
        };

        let cache_dir = self.cache_dir();
        let scratch_root = self.scratch_root();
        let _ = fs::create_dir_all(&cache_dir).await;
        let _ = fs::create_dir_all(&scratch_root).await;

        let mut receipts = Vec::new();
        let mut failed_names = Vec::new();

        if payload.clean_worktree {
            let started = Instant::now();
            match check_git_clean_worktree(&repo_dir, &payload.env, &cancel).await {
                Ok((passed, exit_code, output)) => {
                    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(0);
                    if !passed {
                        failed_names.push("clean_worktree".to_string());
                    }
                    receipts.push(serde_json::json!({
                        "name": "clean_worktree",
                        "passed": passed,
                        "exit_code": exit_code,
                        "duration_ms": duration_ms,
                        "output": output,
                    }));
                }
                Err(err) => {
                    return TurnJobResult {
                        job_id: req.job_id,
                        run_id: req.run_id,
                        kind: TurnJobKind::PrGate,
                        ok: false,
                        result: serde_json::Value::Null,
                        error: Some(err.to_string()),
                    };
                }
            }
        }

        for check in checks {
            if cancel.is_cancelled() {
                return TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: TurnJobKind::PrGate,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some("cancelled".to_string()),
                };
            }

            let raw_argv = vec!["sh".to_string(), "-lc".to_string(), check.command.clone()];
            let argv =
                match self.wrap_command_argv(&workspace_dir, &cache_dir, &scratch_root, raw_argv) {
                    Ok(a) => a,
                    Err(err) => {
                        return TurnJobResult {
                            job_id: req.job_id,
                            run_id: req.run_id,
                            kind: TurnJobKind::PrGate,
                            ok: false,
                            result: serde_json::Value::Null,
                            error: Some(err.to_string()),
                        };
                    }
                };

            let started = Instant::now();
            let mut cmd = Command::new(&argv[0]);
            if argv.len() > 1 {
                cmd.args(&argv[1..]);
            }
            cmd.current_dir(&workspace_dir)
                .envs(&self.cfg.extra_env)
                .envs(&payload.env)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);

            let child = match cmd.spawn() {
                Ok(c) => c,
                Err(err) => {
                    failed_names.push(check.name.clone());
                    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(0);
                    receipts.push(serde_json::json!({
                        "name": check.name,
                        "command": check.command,
                        "passed": false,
                        "exit_code": serde_json::Value::Null,
                        "duration_ms": duration_ms,
                        "output": err.to_string(),
                    }));
                    continue;
                }
            };

            let timeout_secs = check
                .timeout_secs
                .or(payload.timeout_secs)
                .filter(|&s| s > 0);
            let wait_fut = child.wait_with_output();

            enum GateWaitOutcome {
                Completed(std::io::Result<std::process::Output>),
                TimedOut,
                Cancelled,
            }

            let wait_outcome = if let Some(secs) = timeout_secs {
                tokio::select! {
                    () = cancel.cancelled() => GateWaitOutcome::Cancelled,
                    () = tokio::time::sleep(Duration::from_secs(secs)) => GateWaitOutcome::TimedOut,
                    res = wait_fut => GateWaitOutcome::Completed(res),
                }
            } else {
                tokio::select! {
                    () = cancel.cancelled() => GateWaitOutcome::Cancelled,
                    res = wait_fut => GateWaitOutcome::Completed(res),
                }
            };

            let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(0);
            match wait_outcome {
                GateWaitOutcome::Cancelled => {
                    return TurnJobResult {
                        job_id: req.job_id,
                        run_id: req.run_id,
                        kind: TurnJobKind::PrGate,
                        ok: false,
                        result: serde_json::Value::Null,
                        error: Some("cancelled".to_string()),
                    };
                }
                GateWaitOutcome::TimedOut => {
                    failed_names.push(check.name.clone());
                    receipts.push(serde_json::json!({
                        "name": check.name,
                        "command": check.command,
                        "passed": false,
                        "exit_code": 124,
                        "duration_ms": duration_ms,
                        "output": "check timed out",
                    }));
                }
                GateWaitOutcome::Completed(Ok(out)) => {
                    let passed = out.status.success();
                    if !passed {
                        failed_names.push(check.name.clone());
                    }
                    let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
                    let stderr_s = String::from_utf8_lossy(&out.stderr);
                    if !stderr_s.trim().is_empty() {
                        if !combined.is_empty() && !combined.ends_with('\n') {
                            combined.push('\n');
                        }
                        combined.push_str(&stderr_s);
                    }
                    if combined.len() > MAX_GATE_CHECK_OUTPUT_BYTES {
                        combined
                            .truncate(combined.floor_char_boundary(MAX_GATE_CHECK_OUTPUT_BYTES));
                    }
                    receipts.push(serde_json::json!({
                        "name": check.name,
                        "command": check.command,
                        "passed": passed,
                        "exit_code": out.status.code(),
                        "duration_ms": duration_ms,
                        "output": combined.trim(),
                    }));
                }
                GateWaitOutcome::Completed(Err(err)) => {
                    failed_names.push(check.name.clone());
                    receipts.push(serde_json::json!({
                        "name": check.name,
                        "command": check.command,
                        "passed": false,
                        "exit_code": serde_json::Value::Null,
                        "duration_ms": duration_ms,
                        "output": err.to_string(),
                    }));
                }
            }
        }

        let all_passed = failed_names.is_empty();
        let fail_summary = if all_passed {
            None
        } else {
            Some(format!("PR gates failed: {}", failed_names.join(", ")))
        };

        TurnJobResult {
            job_id: req.job_id,
            run_id: req.run_id,
            kind: TurnJobKind::PrGate,
            ok: all_passed,
            result: serde_json::json!({
                "passed": all_passed,
                "checks": receipts,
            }),
            error: fail_summary,
        }
    }

    async fn execute_push_stage_job(
        &self,
        req: TurnJobRequest,
        cancel: CancellationToken,
    ) -> TurnJobResult {
        let mut payload: PushStageJobPayload = match serde_json::from_value(req.payload) {
            Ok(p) => p,
            Err(err) => {
                return TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: TurnJobKind::PushStage,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some(format!("invalid push_stage job payload: {err}")),
                };
            }
        };

        let branch = payload.branch.trim().to_string();
        if branch.is_empty() {
            zeroize_bundle(&mut payload.credentials);
            return TurnJobResult {
                job_id: req.job_id,
                run_id: req.run_id,
                kind: TurnJobKind::PushStage,
                ok: false,
                result: serde_json::Value::Null,
                error: Some("push_stage branch must not be empty".to_string()),
            };
        }

        let remote = payload
            .remote
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("origin")
            .to_string();

        let workspace_dir = match self.workspace_dir_for_run(&req.run_id) {
            Ok(dir) => dir,
            Err(err) => {
                zeroize_bundle(&mut payload.credentials);
                return TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: TurnJobKind::PushStage,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some(err.to_string()),
                };
            }
        };

        let repo_dir = match payload.target_dir.as_deref() {
            Some(td) => match resolve_repo_target_dir(&workspace_dir, td) {
                Ok(d) => d,
                Err(err) => {
                    zeroize_bundle(&mut payload.credentials);
                    return TurnJobResult {
                        job_id: req.job_id,
                        run_id: req.run_id,
                        kind: TurnJobKind::PushStage,
                        ok: false,
                        result: serde_json::Value::Null,
                        error: Some(err.to_string()),
                    };
                }
            },
            None => workspace_dir,
        };

        let scratch_root = self.scratch_root();
        let cred_bundle = std::mem::take(&mut payload.credentials);
        let cred_guard = match ZeroizingCredentialGuard::materialize_for_workspace(
            &scratch_root,
            Some(&repo_dir),
            &payload.env,
            cred_bundle,
        ) {
            Ok(g) => g,
            Err(err) => {
                return TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: TurnJobKind::PushStage,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some(err.to_string()),
                };
            }
        };

        let push_res = resolve_and_push_branch(
            &repo_dir,
            &remote,
            &branch,
            payload.staging_ref.as_deref(),
            payload.force,
            cred_guard.env(),
            &cancel,
        )
        .await;
        drop(cred_guard);

        match push_res {
            Ok(sha) => TurnJobResult {
                job_id: req.job_id,
                run_id: req.run_id,
                kind: TurnJobKind::PushStage,
                ok: true,
                result: serde_json::json!({
                    "branch": branch,
                    "head_sha": sha,
                }),
                error: None,
            },
            Err(err) => TurnJobResult {
                job_id: req.job_id,
                run_id: req.run_id,
                kind: TurnJobKind::PushStage,
                ok: false,
                result: serde_json::Value::Null,
                error: Some(err.to_string()),
            },
        }
    }
}

/// A `TurnJobKind::Subagent` request's payload, as the control plane's
/// dispatcher builds it. Shared by the process and microVM executors.
#[derive(Debug, Default, Deserialize)]
pub struct SubagentJobPayload {
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub backend: String,
    /// `explorer` or `helper`.
    #[serde(default)]
    pub agent_type: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    /// Run in an ephemeral git worktree merged back on success (helpers only).
    #[serde(default)]
    pub isolated: bool,
    #[serde(default)]
    pub mcp_url: Option<String>,
    /// Legacy dispatchers sent the parent run's MCP token. Ignored when a
    /// `policy_token` is present: subagents get no Vesper MCP tools.
    #[serde(default)]
    pub mcp_token: Option<String>,
    /// A policy-only token for the tool hook, sent with the job id header.
    #[serde(default)]
    pub policy_token: Option<String>,
    #[serde(default)]
    pub system_append: Option<String>,
    #[serde(default)]
    pub custom_command: Option<Vec<String>>,
    #[serde(default)]
    pub scopes: Vec<String>,
    /// The subagent's full harness spec (no MCP, no nested subagents,
    /// read-only for explorers, scope modes). Preferred over `scopes`.
    #[serde(default)]
    pub resolved_spec: Option<Resolved>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub credentials: PreparedCredentialBundle,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

impl SubagentJobPayload {
    /// The token the subagent's harness workspace carries: the policy-only
    /// one when sent, else whatever a legacy dispatcher passed.
    pub fn hook_token(&self) -> Option<&str> {
        self.policy_token
            .as_deref()
            .or(self.mcp_token.as_deref())
            .filter(|t| !t.trim().is_empty())
    }
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct PrGateCheckSpec {
    pub(crate) name: String,
    pub(crate) command: String,
    #[serde(default)]
    pub(crate) timeout_secs: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
struct PrGateJobPayload {
    #[serde(default)]
    op: Option<String>,
    #[serde(default)]
    directory: Option<String>,
    #[serde(default)]
    clean_worktree: bool,
    #[serde(default)]
    checks: Vec<PrGateCheckSpec>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    timeout_secs: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
struct PushStageJobPayload {
    #[serde(default)]
    branch: String,
    #[serde(default)]
    remote: Option<String>,
    #[serde(default)]
    staging_ref: Option<String>,
    #[serde(default)]
    force: bool,
    #[serde(default)]
    target_dir: Option<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    credentials: PreparedCredentialBundle,
}

fn parse_simple_timeout_secs(raw: &str) -> Option<u64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<u64>() {
        return (n > 0).then_some(n);
    }
    if let Some(m) = s.strip_suffix('m').and_then(|v| v.parse::<u64>().ok()) {
        return (m > 0).then_some(m.saturating_mul(60));
    }
    if let Some(sec) = s.strip_suffix('s').and_then(|v| v.parse::<u64>().ok()) {
        return (sec > 0).then_some(sec);
    }
    if let Some(h) = s.strip_suffix('h').and_then(|v| v.parse::<u64>().ok()) {
        return (h > 0).then_some(h.saturating_mul(3600));
    }
    None
}

async fn load_checks_from_gates_yaml(repo_dir: &Path) -> Vec<PrGateCheckSpec> {
    let path = repo_dir.join(".vesper/gates.yaml");
    let raw = match fs::read_to_string(&path).await {
        Ok(s) => s,
        Err(_) => match fs::read_to_string(repo_dir.join(".vesper/gates.yml")).await {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        },
    };
    parse_checks_from_gates_yaml(&raw)
}

pub(crate) fn parse_checks_from_gates_yaml(raw: &str) -> Vec<PrGateCheckSpec> {
    let Ok(doc) = serde_yaml::from_str::<serde_yaml::Value>(raw) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    // Schema v2: top-level `checks: [{ id, name, run, dir, timeout }]`
    if let Some(checks) = doc.get("checks").and_then(serde_yaml::Value::as_sequence) {
        for (idx, item) in checks.iter().enumerate() {
            let run_cmd = item
                .get("run")
                .and_then(serde_yaml::Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if run_cmd.is_empty() {
                continue;
            }
            let name = item
                .get("name")
                .or_else(|| item.get("id"))
                .and_then(serde_yaml::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("check-{}", idx + 1));
            let dir = item
                .get("dir")
                .and_then(serde_yaml::Value::as_str)
                .map(str::trim)
                .filter(|d| !d.is_empty() && *d != ".");
            let command = match dir {
                Some(d) => format!("cd {d} && {run_cmd}"),
                None => run_cmd.to_owned(),
            };
            let timeout_secs = item
                .get("timeout_seconds")
                .and_then(serde_yaml::Value::as_u64)
                .filter(|&s| s > 0)
                .or_else(|| {
                    item.get("timeout")
                        .and_then(serde_yaml::Value::as_str)
                        .and_then(parse_simple_timeout_secs)
                });
            out.push(PrGateCheckSpec {
                name,
                command,
                timeout_secs,
            });
        }
        if !out.is_empty() {
            return out;
        }
    }
    // Schema v1: `commands: { build, lint, tests, codegen }`
    if let Some(commands) = doc.get("commands").and_then(serde_yaml::Value::as_mapping) {
        for group in ["build", "lint", "tests", "codegen"] {
            let Some(seq) = commands
                .get(serde_yaml::Value::String(group.to_string()))
                .and_then(serde_yaml::Value::as_sequence)
            else {
                continue;
            };
            for (idx, item) in seq.iter().enumerate() {
                let run_cmd = item
                    .get("run")
                    .and_then(serde_yaml::Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if run_cmd.is_empty() {
                    continue;
                }
                let name = item
                    .get("name")
                    .and_then(serde_yaml::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| format!("{group}-{}", idx + 1));
                let dir = item
                    .get("dir")
                    .and_then(serde_yaml::Value::as_str)
                    .map(str::trim)
                    .filter(|d| !d.is_empty() && *d != ".");
                let command = match dir {
                    Some(d) => format!("cd {d} && {run_cmd}"),
                    None => run_cmd.to_owned(),
                };
                let timeout_secs = item
                    .get("timeout_seconds")
                    .and_then(serde_yaml::Value::as_u64)
                    .filter(|&s| s > 0);
                out.push(PrGateCheckSpec {
                    name,
                    command,
                    timeout_secs,
                });
            }
        }
    }
    out
}

/// Follows a turn's context size as its parser reads lines, for the chat's
/// context meter (the legacy runner's `on_context_tokens` callback).
#[derive(Debug, Default)]
pub struct ContextTracker {
    last: i64,
}

impl ContextTracker {
    /// A context-only [`RunnerTurnEvent::Usage`] when the parser's context
    /// size grew or shrank since the last call, so the control plane can
    /// update the meter mid-turn.
    pub fn observe(&mut self, n: i64) -> Option<RunnerTurnEvent> {
        if n <= 0 || n == self.last {
            return None;
        }
        self.last = n;
        Some(RunnerTurnEvent::Usage {
            usage: RunnerTurnUsage {
                context_tokens: n,
                ..RunnerTurnUsage::default()
            },
        })
    }

    /// The last context size seen, 0 when none was.
    pub fn last(&self) -> i64 {
        self.last
    }
}

/// The [`RunnerTurnEvent::RunEvent`] storing harness event `ev` in the
/// run's `run_events` with `sensitive` values redacted: every canonical
/// event the legacy runner's session stored, so not streaming text deltas.
pub fn stored_run_event(ev: &Event, sensitive: &[String]) -> Option<RunnerTurnEvent> {
    if let Some(EventBody::AssistantMessage {
        streaming: true, ..
    }) = ev.as_body()
    {
        return None;
    }
    let mut payload = serde_json::Value::Object(ev.payload.clone());
    if !sensitive.is_empty() {
        let mut text = payload.to_string();
        if sensitive.iter().any(|v| text.contains(v.as_str())) {
            for v in sensitive {
                text = text.replace(v.as_str(), "[redacted]");
            }
            payload = serde_json::from_str(&text).unwrap_or_else(|_| serde_json::json!({}));
        }
    }
    Some(RunnerTurnEvent::RunEvent {
        event_type: ev.kind.as_str().to_string(),
        payload,
    })
}

fn map_harness_event(ev: &Event) -> Option<RunnerTurnEvent> {
    match ev.as_body()? {
        EventBody::AssistantMessage {
            text,
            delta,
            streaming: _,
        } => {
            let chunk = delta.unwrap_or(text);
            if chunk.is_empty() {
                None
            } else {
                Some(RunnerTurnEvent::TextDelta { delta: chunk })
            }
        }
        EventBody::Thinking { text } => {
            if text.is_empty() {
                None
            } else {
                Some(RunnerTurnEvent::ThinkingDelta { delta: text })
            }
        }
        EventBody::ToolCall(tc) => Some(RunnerTurnEvent::ToolCall {
            call_id: tc.id,
            tool: tc.tool,
            input: tc.input,
        }),
        EventBody::ToolResult(tr) => Some(RunnerTurnEvent::ToolResult {
            call_id: tr.id,
            tool: tr.tool,
            output: serde_json::Value::String(tr.output),
            is_error: tr.is_error,
        }),
        EventBody::Usage(u) => Some(RunnerTurnEvent::Usage {
            usage: RunnerTurnUsage {
                input_tokens: u.input_tokens,
                output_tokens: u.output_tokens,
                cache_read_tokens: u.cached_tokens.unwrap_or(0),
                cache_write_tokens: 0,
                cost_usd: u.cost_usd.unwrap_or(0.0),
                context_tokens: 0,
            },
        }),
        EventBody::Error { message } => Some(RunnerTurnEvent::Error { message }),
        EventBody::HarnessStarted {
            harness,
            model,
            session_id,
        } => Some(RunnerTurnEvent::Lifecycle {
            state: "harness_started".to_string(),
            detail: Some(format!(
                "harness={harness} model={model} session_id={session_id}"
            )),
        }),
        EventBody::HarnessNotice { code, message } => Some(RunnerTurnEvent::Lifecycle {
            state: format!("notice:{code}"),
            detail: Some(message),
        }),
        EventBody::Activity { phase, detail } => Some(RunnerTurnEvent::Lifecycle {
            state: format!("activity:{}", phase.as_str()),
            detail,
        }),
        EventBody::ReplyBlock { kind } => Some(RunnerTurnEvent::Lifecycle {
            state: format!("reply_block:{kind}"),
            detail: None,
        }),
        EventBody::Plan { steps, .. } => {
            let vals = steps
                .into_iter()
                .filter_map(|s| serde_json::to_value(s).ok())
                .collect();
            Some(RunnerTurnEvent::PlanUpdate { steps: vals })
        }
    }
}

async fn materialize_rules_files(
    workspace_dir: &Path,
    rules_files: &[RulesFileSpec],
) -> Result<(), NodeError> {
    for rule in rules_files {
        let rel = validate_safe_relative_path(&rule.path)?;
        let target = workspace_dir.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).await?;
        }
        fs::write(&target, rule.content.as_bytes()).await?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = if rule.executable { 0o755 } else { 0o644 };
            fs::set_permissions(&target, std::fs::Permissions::from_mode(mode)).await?;
        }
    }
    Ok(())
}

fn resolve_harness_kind(backend: &str) -> Option<HarnessKind> {
    if let Some(kind) = HarnessKind::from_alias(backend) {
        return Some(kind);
    }
    // When backend is an execution driver name ("microvm", "bwrap", "fake"),
    // default to Claude Code unless overridden by custom_command.
    match backend.trim().to_ascii_lowercase().as_str() {
        "microvm" | "bwrap" | "fake" => Some(HarnessKind::ClaudeCode),
        _ => None,
    }
}

impl TurnExecutor for ProcessTurnExecutor {
    fn execute_turn<'a>(&'a self, mut ctx: TurnExecutionContext) -> BoxTurnFuture<'a> {
        Box::pin(async move {
            if ctx.cancel.is_cancelled() {
                return Err(NodeError::Cancelled);
            }

            let mut timer = TurnTimer::start();
            let workspace_dir = self.workspace_dir_for_run(&ctx.spec.run_id)?;
            fs::create_dir_all(&workspace_dir).await?;

            let scratch_root = self.scratch_root();
            let cred_bundle = std::mem::take(&mut ctx.spec.credentials);
            let git_author_name = cred_bundle
                .git_author_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_GIT_AUTHOR_NAME)
                .to_string();
            let git_author_email = cred_bundle
                .git_author_email
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_GIT_AUTHOR_EMAIL)
                .to_string();

            let cred_guard = ZeroizingCredentialGuard::materialize_for_workspace(
                &scratch_root,
                Some(&workspace_dir),
                &ctx.spec.env,
                cred_bundle,
            )?;

            if !ctx.spec.repo_checkouts.is_empty() {
                prepare_repo_checkouts(
                    &workspace_dir,
                    &ctx.spec.repo_checkouts,
                    ctx.spec.hydrate_from_checkpoint,
                    ctx.spec.checkpoint_branch.as_deref(),
                    cred_guard.env(),
                    &git_author_name,
                    &git_author_email,
                    &ctx.cancel,
                )
                .await?;
            }

            materialize_rules_files(&workspace_dir, &ctx.spec.rules_files).await?;

            // The checkout the turn works in (and checkpoints). Keep the login files
            // just materialized out of the agent's own `git add -A`.
            let primary_dir = match ctx.spec.repo_checkouts.first() {
                Some(primary_repo) => {
                    resolve_repo_target_dir(&workspace_dir, &primary_repo.target_dir)?
                }
                None => workspace_dir.clone(),
            };
            if fs::metadata(primary_dir.join(".git")).await.is_ok() {
                ensure_local_exclude_patterns(&primary_dir, cred_guard.env()).await;
            }

            let mut image_attachments = Vec::new();
            if !ctx.spec.attachment_digests.is_empty() {
                let Some(blobs) = &self.blobs else {
                    return Err(NodeError::InvalidInput(
                        "turn requires attachment_digests but NodeCasBlobClient is not configured"
                            .into(),
                    ));
                };
                for att in &ctx.spec.attachment_digests {
                    let path = blobs.materialize_attachment(&workspace_dir, att).await?;
                    if att.content_type.starts_with("image/") {
                        image_attachments
                            .push(ImageAttachment::path(path.to_string_lossy().into_owned()));
                    }
                }
            }

            let _ = ctx.event_tx.send(RunnerTurnEvent::Lifecycle {
                state: "workspace_ready".to_string(),
                detail: Some(workspace_dir.to_string_lossy().into_owned()),
            });
            timer.workspace_ready();

            let run_res = self
                .run_harness_process(
                    HarnessProcessInput {
                        workspace_dir: &workspace_dir,
                        spec: &ctx.spec,
                        launch_env_base: cred_guard.env(),
                        image_attachments,
                        custom_command_override: None,
                        cancel: &ctx.cancel,
                        subagent: None,
                        timer: Some(&mut timer),
                    },
                    &mut ctx.steer_rx,
                    &ctx.event_tx,
                )
                .await;
            if run_res.is_ok() {
                let _ = ctx.event_tx.send(timer.run_event(&ctx.spec));
            }

            let (mut settlement, mut transcript_bytes) = match run_res {
                Ok(pair) => pair,
                Err(err) => {
                    drop(cred_guard);
                    return Err(err);
                }
            };

            let effective_checkpoint_branch = ctx
                .spec
                .checkpoint_branch
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    ctx.spec
                        .repo_checkouts
                        .first()
                        .and_then(|r| r.checkpoint_branch.as_deref())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .map(ToOwned::to_owned);

            settlement.checkpoint_branch = effective_checkpoint_branch.clone();

            // Post-turn non-destructive shadow-index checkpoint capture & push
            // (including on timeout), executed BEFORE dropping `cred_guard`!
            if let Some(ref cp_branch) = effective_checkpoint_branch
                && fs::metadata(primary_dir.join(".git")).await.is_ok()
            {
                let cp_outcome = capture_and_push_shadow_checkpoint(
                    &primary_dir,
                    &scratch_root,
                    &ctx.spec.turn_id,
                    cp_branch,
                    cred_guard.env(),
                    cred_guard.materialized_files(),
                )
                .await;
                settlement.commit_sha = cp_outcome.commit_sha;
                settlement.checkpoint_error = cp_outcome.checkpoint_error;
            }

            // Scrub & unlink ephemeral turn credentials immediately after git push.
            drop(cred_guard);

            // Best-effort non-fatal turn transcript upload to CAS blob store.
            if let Some(blobs) = &self.blobs {
                if transcript_bytes.is_empty() && !settlement.final_text.is_empty() {
                    transcript_bytes.extend_from_slice(settlement.final_text.as_bytes());
                }
                if !transcript_bytes.is_empty() {
                    let key = if ctx.spec.seq > 0 {
                        format!("runs/{}/turn-{:03}.jsonl", ctx.spec.run_id, ctx.spec.seq)
                    } else {
                        format!("runs/{}/turns/{}.jsonl", ctx.spec.run_id, ctx.spec.turn_id)
                    };
                    if let Err(err) = blobs
                        .upload_verified(
                            DEFAULT_TRANSCRIPT_BUCKET,
                            &key,
                            transcript_bytes,
                            "application/x-ndjson",
                        )
                        .await
                    {
                        tracing::warn!(
                            run_id = %ctx.spec.run_id,
                            turn_id = %ctx.spec.turn_id,
                            %err,
                            "best-effort turn transcript upload failed"
                        );
                    }
                }
            }

            Ok(settlement)
        })
    }

    fn execute_turn_job<'a>(
        &'a self,
        req: TurnJobRequest,
        cancel: CancellationToken,
        event_tx: mpsc::UnboundedSender<RunnerTurnEvent>,
    ) -> Pin<Box<dyn Future<Output = TurnJobResult> + Send + 'a>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return TurnJobResult {
                    job_id: req.job_id,
                    run_id: req.run_id,
                    kind: req.kind,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some("cancelled".to_string()),
                };
            }
            match req.kind {
                TurnJobKind::Subagent => self.execute_subagent_job(req, cancel, event_tx).await,
                TurnJobKind::PrGate => self.execute_pr_gate_job(req, cancel).await,
                TurnJobKind::PushStage => self.execute_push_stage_job(req, cancel).await,
            }
        })
    }
}
