//! Turn execution trait (`TurnExecutor`) and built-in `ProcessTurnExecutor` for
//! Zero-DB Plane 2 compute nodes.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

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
use vesper_proto::local_runner::{LocalTurnEvent, LocalTurnUsage};
use vesper_proto::runner_node::{PreparedTurnSpec, RulesFileSpec};

use crate::blobs::NodeCasBlobClient;
use crate::credentials::{ZeroizingCredentialGuard, validate_safe_relative_path};
use crate::error::NodeError;

/// Boxed async turn execution future (`#[async_trait]`-free).
pub type BoxTurnFuture<'a> =
    Pin<Box<dyn Future<Output = Result<TurnSettlement, NodeError>> + Send + 'a>>;

/// Per-turn runtime handles passed into [`TurnExecutor::execute_turn`].
pub struct TurnExecutionContext {
    pub lease_id: String,
    pub spec: PreparedTurnSpec,
    pub cancel: CancellationToken,
    pub steer_rx: mpsc::UnboundedReceiver<String>,
    pub event_tx: mpsc::UnboundedSender<LocalTurnEvent>,
}

/// Terminal settlement summary returned by a [`TurnExecutor`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnSettlement {
    pub session_id: Option<String>,
    pub exit_code: Option<i32>,
    pub usage: LocalTurnUsage,
    pub final_text: String,
    pub checkpoint_branch: Option<String>,
    pub commit_sha: Option<String>,
    pub checkpoint_error: Option<String>,
    pub error: Option<String>,
}

/// Pluggable turn execution engine driven by [`crate::link::NodeLinkClient`].
pub trait TurnExecutor: Send + Sync + 'static {
    fn execute_turn<'a>(&'a self, ctx: TurnExecutionContext) -> BoxTurnFuture<'a>;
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
}

impl ProcessTurnExecutorConfig {
    /// Builds a config rooted at `data_dir`, reading `RUNNER_CLAUDE_BIN`,
    /// `RUNNER_CODEX_BIN`, and `RUNNER_ANTIGRAVITY_BIN` from the environment.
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
        }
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
}

/// Built-in [`TurnExecutor`] that materializes `RulesFileSpec`s,
/// `ZeroizingCredentialGuard`, and `NodeCasBlobClient` attachments under
/// `<data_dir>/workspaces/<run_id>` and runs the configured harness CLI (or
/// `fake-harness` / local command) while streaming [`LocalTurnEvent`]s.
#[derive(Debug, Clone)]
pub struct ProcessTurnExecutor {
    cfg: ProcessTurnExecutorConfig,
    blobs: Option<Arc<NodeCasBlobClient>>,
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
}

fn map_harness_event(ev: &Event) -> Option<LocalTurnEvent> {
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
                Some(LocalTurnEvent::TextDelta { delta: chunk })
            }
        }
        EventBody::Thinking { text } => {
            if text.is_empty() {
                None
            } else {
                Some(LocalTurnEvent::ThinkingDelta { delta: text })
            }
        }
        EventBody::ToolCall(tc) => Some(LocalTurnEvent::ToolCall {
            call_id: tc.id,
            tool: tc.tool,
            input: tc.input,
        }),
        EventBody::ToolResult(tr) => Some(LocalTurnEvent::ToolResult {
            call_id: tr.id,
            tool: tr.tool,
            output: serde_json::Value::String(tr.output),
            is_error: tr.is_error,
        }),
        EventBody::Usage(u) => Some(LocalTurnEvent::Usage {
            usage: LocalTurnUsage {
                input_tokens: u.input_tokens,
                output_tokens: u.output_tokens,
                cache_read_tokens: u.cached_tokens.unwrap_or(0),
                cache_write_tokens: 0,
                cost_usd: u.cost_usd.unwrap_or(0.0),
            },
        }),
        EventBody::Error { message } => Some(LocalTurnEvent::Error { message }),
        EventBody::HarnessStarted {
            harness,
            model,
            session_id,
        } => Some(LocalTurnEvent::Lifecycle {
            state: "harness_started".to_string(),
            detail: Some(format!(
                "harness={harness} model={model} session_id={session_id}"
            )),
        }),
        EventBody::HarnessNotice { code, message } => Some(LocalTurnEvent::Lifecycle {
            state: format!("notice:{code}"),
            detail: Some(message),
        }),
        EventBody::Activity { phase, detail } => Some(LocalTurnEvent::Lifecycle {
            state: format!("activity:{}", phase.as_str()),
            detail,
        }),
        EventBody::ReplyBlock { kind } => Some(LocalTurnEvent::Lifecycle {
            state: format!("reply_block:{kind}"),
            detail: None,
        }),
        EventBody::Plan { steps, .. } => {
            let vals = steps
                .into_iter()
                .filter_map(|s| serde_json::to_value(s).ok())
                .collect();
            Some(LocalTurnEvent::PlanUpdate { steps: vals })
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

            let workspace_dir = self.workspace_dir_for_run(&ctx.spec.run_id)?;
            fs::create_dir_all(&workspace_dir).await?;

            let scratch_root = self.cfg.data_dir.join("scratch");
            let cred_bundle = std::mem::take(&mut ctx.spec.credentials);
            let cred_guard = ZeroizingCredentialGuard::materialize_for_workspace(
                &scratch_root,
                Some(&workspace_dir),
                &ctx.spec.env,
                cred_bundle,
            )?;

            materialize_rules_files(&workspace_dir, &ctx.spec.rules_files).await?;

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

            let _ = ctx.event_tx.send(LocalTurnEvent::Lifecycle {
                state: "workspace_ready".to_string(),
                detail: Some(workspace_dir.to_string_lossy().into_owned()),
            });

            let mut launch_env = cred_guard.env().clone();
            launch_env.insert("VESPER_TURN_ID".to_string(), ctx.spec.turn_id.clone());
            launch_env.insert("VESPER_RUN_ID".to_string(), ctx.spec.run_id.clone());
            launch_env.insert("VESPER_TURN_PROMPT".to_string(), ctx.spec.prompt.clone());
            if let Some(mcp_url) = &ctx.spec.mcp_url {
                launch_env.insert("VESPER_MCP_URL".to_string(), mcp_url.clone());
            }
            if let Some(mcp_token) = &ctx.spec.mcp_token {
                launch_env.insert("VESPER_TOKEN".to_string(), mcp_token.clone());
            }

            let (argv, mut parser_opt) = if let Some(custom) = &self.cfg.custom_command {
                if custom.is_empty() {
                    return Err(NodeError::InvalidInput(
                        "ProcessTurnExecutor custom_command must not be empty".into(),
                    ));
                }
                (custom.clone(), None)
            } else {
                let kind = resolve_harness_kind(&ctx.spec.backend).ok_or_else(|| {
                    NodeError::InvalidInput(format!(
                        "unsupported turn backend {:?}",
                        ctx.spec.backend
                    ))
                })?;
                let adapter = registry::for_name(kind.as_str())
                    .map_err(|e| NodeError::InvalidInput(e.to_string()))?;

                let cache_dir = self.cfg.data_dir.join("cache");
                fs::create_dir_all(&cache_dir).await?;
                let ws = HarnessWorkspace {
                    dependency_cache_dir: cache_dir.to_string_lossy().into_owned(),
                    dir: workspace_dir.to_string_lossy().into_owned(),
                    mcp_url: ctx
                        .spec
                        .mcp_url
                        .clone()
                        .unwrap_or_else(|| "http://127.0.0.1:8000/mcp".to_string()),
                    token: ctx.spec.mcp_token.clone().unwrap_or_default(),
                    token_env: "VESPER_TOKEN".to_string(),
                    policy_token: String::new(),
                    container_sandbox: true,
                    policy_hook_command: Vec::new(),
                };

                let resolved_scopes = ctx
                    .spec
                    .scopes
                    .iter()
                    .map(|s| ResolvedScope {
                        scope: s.clone(),
                        mode: Mode::Allowed,
                        source: Source::Agent,
                    })
                    .collect();
                let model_str = ctx.spec.model.clone().unwrap_or_default();
                let resolved = Resolved {
                    harness: kind.as_str().to_string(),
                    model: model_str.clone(),
                    scopes: resolved_scopes,
                    ..Resolved::default()
                };
                let turn = HarnessTurn {
                    spec: resolved,
                    prompt: ctx.spec.prompt.clone(),
                    session_id: ctx.spec.resume_session_id.clone().unwrap_or_default(),
                    images: image_attachments,
                    system_append: ctx.spec.system_append.clone().unwrap_or_default(),
                    config_tag: ctx.spec.turn_id.clone(),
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

            let mut cmd = Command::new(&argv[0]);
            if argv.len() > 1 {
                cmd.args(&argv[1..]);
            }
            cmd.current_dir(&workspace_dir)
                .envs(&launch_env)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);

            let mut child = cmd.spawn()?;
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
            let mut timed_out = false;
            let mut cancelled = false;

            let timeout_dur = ctx
                .spec
                .timeout_secs
                .filter(|&s| s > 0)
                .map(Duration::from_secs);
            let mut timeout_fut: Pin<Box<tokio::time::Sleep>> = Box::pin(tokio::time::sleep(
                timeout_dur.unwrap_or(Duration::from_secs(86_400 * 365)),
            ));
            let has_timeout = timeout_dur.is_some();

            loop {
                tokio::select! {
                    () = ctx.cancel.cancelled() => {
                        cancelled = true;
                        let _ = child.kill().await;
                        break;
                    }
                    () = &mut timeout_fut, if has_timeout => {
                        timed_out = true;
                        let _ = child.kill().await;
                        break;
                    }
                    maybe_steer = ctx.steer_rx.recv() => {
                        if let Some(msg) = maybe_steer {
                            let _ = ctx.event_tx.send(LocalTurnEvent::Lifecycle {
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
                                if let Some(parser) = &mut parser_opt {
                                    for ev in parser.line(line.as_bytes()) {
                                        if let Some(mapped) = map_harness_event(&ev) {
                                            let _ = ctx.event_tx.send(mapped);
                                        }
                                    }
                                } else if let Ok(ev) = serde_json::from_str::<LocalTurnEvent>(&line) {
                                    if let LocalTurnEvent::TextDelta { delta } = &ev {
                                        raw_final_text.push_str(delta);
                                    }
                                    let _ = ctx.event_tx.send(ev);
                                } else {
                                    if !raw_final_text.is_empty() {
                                        raw_final_text.push('\n');
                                    }
                                    raw_final_text.push_str(&line);
                                    let _ = ctx.event_tx.send(LocalTurnEvent::TextDelta {
                                        delta: line,
                                    });
                                }
                            }
                            Ok(None) => break,
                            Err(err) => {
                                let _ = child.kill().await;
                                drop(cred_guard);
                                return Err(NodeError::Io(err));
                            }
                        }
                    }
                }
            }

            drop(child_stdin);
            let exit_status = child.wait().await?;
            let stderr_summary = stderr_task.await.unwrap_or_default();
            drop(cred_guard);

            if cancelled {
                return Err(NodeError::Cancelled);
            }
            if timed_out {
                return Ok(TurnSettlement {
                    session_id: ctx.spec.resume_session_id,
                    exit_code: exit_status.code().or(Some(124)),
                    usage: LocalTurnUsage::default(),
                    final_text: raw_final_text,
                    checkpoint_branch: ctx.spec.checkpoint_branch,
                    commit_sha: None,
                    checkpoint_error: None,
                    error: Some("turn execution timed out".to_string()),
                });
            }

            let exit_code = exit_status.code();
            if let Some(parser) = parser_opt {
                let res = parser.result();
                let usage = LocalTurnUsage {
                    input_tokens: res.usage.input_tokens,
                    output_tokens: res.usage.output_tokens,
                    cache_read_tokens: res.usage.cached_tokens,
                    cache_write_tokens: 0,
                    cost_usd: res.usage.cost_usd,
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
                    ctx.spec.resume_session_id
                } else {
                    Some(res.session_id)
                };
                Ok(TurnSettlement {
                    session_id,
                    exit_code,
                    usage,
                    final_text: res.final_text,
                    checkpoint_branch: ctx.spec.checkpoint_branch,
                    commit_sha: None,
                    checkpoint_error: None,
                    error,
                })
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
                Ok(TurnSettlement {
                    session_id: ctx.spec.resume_session_id,
                    exit_code,
                    usage: LocalTurnUsage::default(),
                    final_text: raw_final_text,
                    checkpoint_branch: ctx.spec.checkpoint_branch,
                    commit_sha: None,
                    checkpoint_error: None,
                    error,
                })
            }
        })
    }
}
