//! Local pairing runner (`vesper-tui --local`) connected over the unified
//! outbound WebSocket Node Link (`WS /api/v1/runner-nodes/ws`) as a node
//! pinned to a single chat, executing real turns via `vesper-node`'s
//! [`ProcessTurnExecutor`] with interactive tool-approval gating.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use vesper_harness::agentdef::{
    HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX, HARNESS_LOCAL,
};
use vesper_node::{
    BoxTurnFuture, NodeError, NodeLinkClient, NodeLinkConfig, NodeSandboxMode, ProcessTurnExecutor,
    ProcessTurnExecutorConfig, TurnExecutionContext, TurnExecutor,
};
use vesper_node_proto::{
    RunnerPolicyDecision, RunnerPolicyMode, RunnerTurnEvent, TurnJobRequest, TurnJobResult,
};
use vesper_transport::{Profile, enroll_local_tui_node};

/// Result of evaluating a local tool call against [`LocalPolicy`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyVerdict {
    Allow,
    Prompt,
    Deny { reason: String },
}

/// Tool-call approval policy for `vesper-tui --local`.
#[derive(Debug, Clone)]
pub struct LocalPolicy {
    mode: RunnerPolicyMode,
    session_allowlist: HashSet<String>,
}

impl LocalPolicy {
    pub fn new(mode: RunnerPolicyMode) -> Self {
        Self {
            mode,
            session_allowlist: HashSet::new(),
        }
    }

    pub fn from_yolo(yolo: bool) -> Self {
        let mode = if yolo {
            RunnerPolicyMode::Yolo
        } else {
            RunnerPolicyMode::InteractivePrompt
        };
        Self::new(mode)
    }

    pub fn mode(&self) -> RunnerPolicyMode {
        self.mode
    }

    pub fn is_yolo(&self) -> bool {
        self.mode == RunnerPolicyMode::Yolo
    }

    /// Checks whether `tool` is allowed without prompting.
    pub fn check(&self, tool: &str) -> PolicyVerdict {
        if self.is_yolo() || self.session_allowlist.contains(tool) {
            PolicyVerdict::Allow
        } else {
            PolicyVerdict::Prompt
        }
    }

    /// Applies an interactive user decision for `tool`.
    pub fn apply_decision(&mut self, tool: &str, decision: &RunnerPolicyDecision) -> PolicyVerdict {
        match decision {
            RunnerPolicyDecision::AllowOnce => PolicyVerdict::Allow,
            RunnerPolicyDecision::AllowSession => {
                self.session_allowlist.insert(tool.to_string());
                PolicyVerdict::Allow
            }
            RunnerPolicyDecision::Deny { reason } => PolicyVerdict::Deny {
                reason: reason
                    .clone()
                    .unwrap_or_else(|| "denied by local user".to_string()),
            },
        }
    }
}

/// Pending interactive tool approval surfaced to the TUI modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalApprovalRequest {
    pub turn_id: String,
    pub request_id: String,
    pub tool_name: String,
    pub summary: String,
}

/// Configuration for `vesper-tui --local`.
#[derive(Debug, Clone)]
pub struct LocalRunnerConfig {
    pub cwd: PathBuf,
    pub git_root: Option<PathBuf>,
    pub hostname: String,
    pub backends: Vec<String>,
    pub yolo: bool,
}

impl LocalRunnerConfig {
    pub fn detect(yolo: bool) -> Self {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let git_root = detect_git_root(&cwd);
        let hostname = detect_hostname();
        let backends = detect_installed_backends();
        Self {
            cwd,
            git_root,
            hostname,
            backends,
            yolo,
        }
    }
}

fn detect_git_root(start: &std::path::Path) -> Option<PathBuf> {
    let mut cur = Some(start);
    while let Some(dir) = cur {
        if dir.join(".git").exists() {
            return Some(dir.to_path_buf());
        }
        cur = dir.parent();
    }
    None
}

fn detect_hostname() -> String {
    if let Ok(h) = std::env::var("HOSTNAME")
        && !h.trim().is_empty()
    {
        return h.trim().to_string();
    }
    if let Ok(out) = std::process::Command::new("hostname").output()
        && out.status.success()
    {
        let h = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !h.is_empty() {
            return h;
        }
    }
    "localhost".to_string()
}

fn detect_installed_backends() -> Vec<String> {
    let mut out = Vec::new();
    for (harness, bin) in [
        (HARNESS_CLAUDE_CODE, "claude"),
        (HARNESS_CODEX, "codex"),
        (HARNESS_ANTIGRAVITY, "agy"),
        (HARNESS_LOCAL, ""),
    ] {
        if bin.is_empty() || which_in_path(bin) {
            out.push(harness.to_string());
        }
    }
    if out.is_empty() {
        out.push(HARNESS_CLAUDE_CODE.to_string());
    }
    out
}

fn which_in_path(bin: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| dir.join(bin).is_file())
}

struct PendingApproval {
    tool_name: String,
    tx: oneshot::Sender<RunnerPolicyDecision>,
}

/// Real local turn executor backed by `vesper-node`'s [`ProcessTurnExecutor`]
/// and gated by [`LocalPolicy`] + interactive TUI approval requests.
pub struct LocalTuiTurnExecutor {
    inner: ProcessTurnExecutor,
    policy: Arc<Mutex<LocalPolicy>>,
    approval_tx: mpsc::UnboundedSender<LocalApprovalRequest>,
    pending_approvals: Arc<Mutex<HashMap<String, PendingApproval>>>,
}

impl LocalTuiTurnExecutor {
    fn new(
        cwd: PathBuf,
        policy: Arc<Mutex<LocalPolicy>>,
        approval_tx: mpsc::UnboundedSender<LocalApprovalRequest>,
        pending_approvals: Arc<Mutex<HashMap<String, PendingApproval>>>,
    ) -> Self {
        let mut cfg = ProcessTurnExecutorConfig::from_env(cwd);
        cfg.sandbox_mode = NodeSandboxMode::Process;
        Self {
            inner: ProcessTurnExecutor::new(cfg, None),
            policy,
            approval_tx,
            pending_approvals,
        }
    }

    async fn authorize_turn(&self, ctx: &TurnExecutionContext) -> Result<(), String> {
        let tool_name = format!("harness:{}", ctx.spec.backend);
        let verdict = {
            let guard = self
                .policy
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.check(&tool_name)
        };
        match verdict {
            PolicyVerdict::Allow => Ok(()),
            PolicyVerdict::Deny { reason } => Err(reason),
            PolicyVerdict::Prompt => {
                let request_id = format!("req-{}", ctx.spec.turn_id);
                let summary = format!("Run local {} turn in workspace", ctx.spec.backend);
                let _ = ctx.event_tx.send(RunnerTurnEvent::ApprovalRequired {
                    call_id: request_id.clone(),
                    tool: tool_name.clone(),
                    input: serde_json::json!({ "summary": summary }),
                    summary: Some(summary.clone()),
                });
                let (tx, rx) = oneshot::channel();
                {
                    let mut guard = self
                        .pending_approvals
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    guard.insert(
                        request_id.clone(),
                        PendingApproval {
                            tool_name: tool_name.clone(),
                            tx,
                        },
                    );
                }
                let _ = self.approval_tx.send(LocalApprovalRequest {
                    turn_id: ctx.spec.turn_id.clone(),
                    request_id: request_id.clone(),
                    tool_name: tool_name.clone(),
                    summary,
                });

                let decision = tokio::select! {
                    () = ctx.cancel.cancelled() => {
                        let mut guard = self
                            .pending_approvals
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        guard.remove(&request_id);
                        return Err("cancelled".to_owned());
                    }
                    res = rx => match res {
                        Ok(d) => d,
                        Err(_) => RunnerPolicyDecision::Deny {
                            reason: Some("approval channel closed".to_owned()),
                        },
                    }
                };

                let applied = {
                    let mut guard = self
                        .policy
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    guard.apply_decision(&tool_name, &decision)
                };
                match applied {
                    PolicyVerdict::Allow => Ok(()),
                    PolicyVerdict::Deny { reason } => Err(reason),
                    PolicyVerdict::Prompt => Err("approval required".to_owned()),
                }
            }
        }
    }
}

impl TurnExecutor for LocalTuiTurnExecutor {
    fn clear_idle_sessions(&self) {
        self.inner.clear_idle_sessions();
    }

    fn supports_tool_classifier(&self) -> bool {
        self.inner.supports_tool_classifier()
    }

    fn classify_tool<'a>(
        &'a self,
        req: vesper_node_proto::ClassifyToolRequest,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = vesper_node_proto::ClassifyToolResult> + Send + 'a>> {
        self.inner.classify_tool(req, cancel)
    }

    fn execute_turn<'a>(&'a self, ctx: TurnExecutionContext) -> BoxTurnFuture<'a> {
        Box::pin(async move {
            if let Err(reason) = self.authorize_turn(&ctx).await {
                return Err(NodeError::Protocol(format!(
                    "local policy denied: {reason}"
                )));
            }
            self.inner.execute_turn(ctx).await
        })
    }

    fn execute_turn_job<'a>(
        &'a self,
        req: TurnJobRequest,
        cancel: CancellationToken,
        event_tx: mpsc::UnboundedSender<RunnerTurnEvent>,
    ) -> Pin<Box<dyn Future<Output = TurnJobResult> + Send + 'a>> {
        self.inner.execute_turn_job(req, cancel, event_tx)
    }
}

/// Handle returned by [`spawn_local_runner`] to manage a chat-pinned Node Link
/// runner and exchange interactive tool approvals with the TUI event loop.
pub struct LocalRunnerHandle {
    chat_id: String,
    node_id: String,
    cancel: CancellationToken,
    approval_rx: mpsc::UnboundedReceiver<LocalApprovalRequest>,
    pending_approvals: Arc<Mutex<HashMap<String, PendingApproval>>>,
}

impl LocalRunnerHandle {
    pub fn chat_id(&self) -> &str {
        &self.chat_id
    }

    pub fn node_id(&self) -> &str {
        &self.node_id
    }

    /// Non-blocking poll for the next pending interactive approval request.
    pub fn try_recv_approval(&mut self) -> Option<LocalApprovalRequest> {
        self.approval_rx.try_recv().ok()
    }

    /// Delivers the user's decision for a pending [`LocalApprovalRequest`].
    pub fn send_approval_decision(&self, request_id: &str, decision: RunnerPolicyDecision) -> bool {
        let pending = {
            let mut guard = self
                .pending_approvals
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.remove(request_id)
        };
        if let Some(p) = pending {
            let _ = &p.tool_name;
            return p.tx.send(decision).is_ok();
        }
        false
    }

    pub fn stop(&mut self) {
        self.cancel.cancel();
    }
}

impl Drop for LocalRunnerHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Enrolls this TUI session as a Node Link runner pinned to `chat_id` and
/// spawns its background [`NodeLinkClient`] loop.
pub async fn spawn_local_runner(
    profile: &Profile,
    chat_id: &str,
    cfg: LocalRunnerConfig,
) -> Result<LocalRunnerHandle, String> {
    let node_name = format!("tui-local-{}", cfg.hostname);
    let enrolled = enroll_local_tui_node(profile, &node_name, &cfg.hostname, &cfg.backends)
        .await
        .map_err(|e| format!("enroll local TUI node: {e}"))?;

    let mut link_cfg = NodeLinkConfig::new(&profile.url, &enrolled.node_token, &enrolled.node_id)
        .with_slot_limit(1)
        .with_pinned_chat_id(chat_id);
    link_cfg.name = node_name;
    link_cfg.hostname = cfg.hostname;
    link_cfg.backends = cfg.backends;
    link_cfg.capabilities = vec!["local_tui".to_owned()];

    let policy = Arc::new(Mutex::new(LocalPolicy::from_yolo(cfg.yolo)));
    let (approval_tx, approval_rx) = mpsc::unbounded_channel();
    let pending_approvals = Arc::new(Mutex::new(HashMap::new()));
    let executor: Arc<dyn TurnExecutor> = Arc::new(LocalTuiTurnExecutor::new(
        cfg.cwd,
        policy,
        approval_tx,
        Arc::clone(&pending_approvals),
    ));

    let client =
        NodeLinkClient::new(link_cfg, executor).map_err(|e| format!("init NodeLinkClient: {e}"))?;
    let cancel = CancellationToken::new();
    let run_cancel = cancel.clone();
    tokio::spawn(async move {
        let _ = client.run_until_shutdown(run_cancel).await;
    });

    Ok(LocalRunnerHandle {
        chat_id: chat_id.to_owned(),
        node_id: enrolled.node_id,
        cancel,
        approval_rx,
        pending_approvals,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_defaults_to_prompt_and_respects_decisions() {
        let mut p = LocalPolicy::from_yolo(false);
        assert_eq!(p.check("harness:claude-code"), PolicyVerdict::Prompt);
        assert_eq!(
            p.apply_decision("harness:claude-code", &RunnerPolicyDecision::AllowOnce),
            PolicyVerdict::Allow
        );
        assert_eq!(p.check("harness:claude-code"), PolicyVerdict::Prompt);
        assert_eq!(
            p.apply_decision("harness:claude-code", &RunnerPolicyDecision::AllowSession),
            PolicyVerdict::Allow
        );
        assert_eq!(p.check("harness:claude-code"), PolicyVerdict::Allow);
    }

    #[test]
    fn yolo_policy_allows_without_prompt() {
        let p = LocalPolicy::from_yolo(true);
        assert!(p.is_yolo());
        assert_eq!(p.check("harness:codex"), PolicyVerdict::Allow);
    }
}
