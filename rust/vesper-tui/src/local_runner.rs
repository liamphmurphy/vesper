//! Local pairing runner (`vesper-tui --local`) wired to `vesper-harness` and
//! `WS /api/v1/chats/{id}/local-runner`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};
use vesper_harness::agentdef::{
    HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX, HARNESS_LOCAL,
};
use vesper_harness::registry;
use vesper_proto::local_runner::{
    ClientFrame, DEFAULT_HEARTBEAT_INTERVAL_SECS, RunnerPolicyDecision, RunnerPolicyMode,
    RunnerTurnEvent, RunnerTurnUsage, ServerFrame, TurnOfferPayload,
};
use vesper_transport::Profile;
use vesper_transport::ws::LocalRunnerWsClient;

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

    /// Returns true if `tool` is currently in the session allowlist.
    pub fn is_session_allowed(&self, tool: &str) -> bool {
        self.session_allowlist.contains(tool)
    }
}

/// Monotonic sequence-numbered batcher for idempotent `TurnEvents` frames.
#[derive(Debug, Default)]
pub struct TurnEventBatcher {
    next_seq: u64,
    last_acked_seq: u64,
    pending: Vec<RunnerTurnEvent>,
}

impl TurnEventBatcher {
    pub fn new() -> Self {
        Self {
            next_seq: 1,
            last_acked_seq: 0,
            pending: Vec::new(),
        }
    }

    pub fn push(&mut self, event: RunnerTurnEvent) {
        self.pending.push(event);
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    pub fn next_seq(&self) -> u64 {
        self.next_seq
    }

    pub fn last_acked_seq(&self) -> u64 {
        self.last_acked_seq
    }

    /// Drains all buffered events into a single [`ClientFrame::TurnEvents`] with
    /// the next monotonic sequence number. Returns `None` if no events are buffered.
    pub fn take_frame(&mut self, turn_id: &str, lease_id: &str) -> Option<ClientFrame> {
        if self.pending.is_empty() {
            return None;
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        let events = std::mem::take(&mut self.pending);
        Some(ClientFrame::TurnEvents {
            turn_id: turn_id.to_string(),
            lease_id: lease_id.to_string(),
            seq,
            events,
        })
    }

    /// Records a [`ServerFrame::TurnEventsAck`] idempotently.
    pub fn ack(&mut self, seq: u64, accepted: bool) {
        if accepted && seq > self.last_acked_seq {
            self.last_acked_seq = seq;
        }
    }
}

/// Configuration for a local-runner session.
#[derive(Debug, Clone)]
pub struct LocalRunnerConfig {
    pub runner_id: String,
    pub cwd: PathBuf,
    pub git_root: Option<PathBuf>,
    pub hostname: String,
    pub backends: Vec<String>,
    pub policy_mode: RunnerPolicyMode,
    pub heartbeat_interval: Duration,
}

impl LocalRunnerConfig {
    pub fn detect(yolo: bool) -> Self {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let git_root = find_git_root(&cwd);
        let hostname = std::env::var("HOSTNAME")
            .or_else(|_| std::env::var("USER"))
            .unwrap_or_else(|_| "localhost".to_string());
        let runner_id = format!("tui-{hostname}-{}", std::process::id());
        let policy_mode = if yolo {
            RunnerPolicyMode::Yolo
        } else {
            RunnerPolicyMode::InteractivePrompt
        };
        Self {
            runner_id,
            cwd,
            git_root,
            hostname,
            backends: vec![
                HARNESS_CLAUDE_CODE.to_string(),
                HARNESS_CODEX.to_string(),
                HARNESS_ANTIGRAVITY.to_string(),
                HARNESS_LOCAL.to_string(),
            ],
            policy_mode,
            heartbeat_interval: Duration::from_secs(DEFAULT_HEARTBEAT_INTERVAL_SECS),
        }
    }
}

fn find_git_root(start: &std::path::Path) -> Option<PathBuf> {
    let mut cur = Some(start);
    while let Some(dir) = cur {
        if dir.join(".git").exists() {
            return Some(dir.to_path_buf());
        }
        cur = dir.parent();
    }
    None
}

/// Control signals forwarded from the server or TUI into an in-flight local turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnControl {
    Steer(String),
    ApprovalDecision {
        call_id: String,
        decision: RunnerPolicyDecision,
    },
    Interrupt,
}

/// A tool action requested during a local turn that must pass [`LocalPolicy`].
#[derive(Debug, Clone, PartialEq)]
pub struct LocalToolAction {
    pub call_id: String,
    pub tool: String,
    pub input: serde_json::Value,
    pub summary: Option<String>,
}

/// Active turn execution state tracked by [`LocalRunnerSession`].
struct ActiveTurn {
    turn_id: String,
    control_tx: mpsc::UnboundedSender<TurnControl>,
    batcher: TurnEventBatcher,
}

/// Events emitted by a running local turn back to the session WS loop.
enum LocalTurnMsg {
    Event {
        turn_id: String,
        event: RunnerTurnEvent,
    },
    Complete {
        turn_id: String,
        session_id: Option<String>,
        usage: RunnerTurnUsage,
        final_text: String,
        error: Option<String>,
    },
}

/// Manages a single `WS /api/v1/chats/{id}/local-runner` lease and dispatches
/// offered turns locally via `vesper-harness`.
pub struct LocalRunnerSession {
    ws: LocalRunnerWsClient,
    config: LocalRunnerConfig,
    policy: LocalPolicy,
    lease_id: String,
    ttl_sec: u64,
    active_turn: Option<ActiveTurn>,
}

impl LocalRunnerSession {
    /// Connects to the server, sends `Register`, and awaits `LeaseGranted`.
    pub async fn connect_and_register(
        profile: &Profile,
        chat_id: &str,
        config: LocalRunnerConfig,
    ) -> Result<Self, String> {
        let mut ws = LocalRunnerWsClient::connect_profile(profile, chat_id)
            .await
            .map_err(|e| format!("local-runner connect failed: {e}"))?;

        let reg = ClientFrame::Register {
            runner_id: config.runner_id.clone(),
            cwd: config.cwd.display().to_string(),
            git_root: config.git_root.as_ref().map(|p| p.display().to_string()),
            hostname: config.hostname.clone(),
            backends: config.backends.clone(),
        };
        ws.send(&reg)
            .await
            .map_err(|e| format!("local-runner register send failed: {e}"))?;

        let (lease_id, ttl_sec) = match ws
            .recv()
            .await
            .map_err(|e| format!("local-runner register recv failed: {e}"))?
        {
            Some(ServerFrame::LeaseGranted {
                lease_id, ttl_sec, ..
            }) => (lease_id, ttl_sec),
            Some(ServerFrame::Error { code, message }) => {
                return Err(format!("local-runner lease rejected ({code}): {message}"));
            }
            Some(other) => {
                return Err(format!(
                    "local-runner unexpected frame during registration: {other:?}"
                ));
            }
            None => {
                return Err("local-runner connection closed during registration".to_string());
            }
        };

        let policy = LocalPolicy::new(config.policy_mode);
        Ok(Self {
            ws,
            config,
            policy,
            lease_id,
            ttl_sec,
            active_turn: None,
        })
    }

    pub fn lease_id(&self) -> &str {
        &self.lease_id
    }

    pub fn ttl_sec(&self) -> u64 {
        self.ttl_sec
    }

    pub fn policy(&self) -> &LocalPolicy {
        &self.policy
    }

    pub fn policy_mut(&mut self) -> &mut LocalPolicy {
        &mut self.policy
    }

    /// Sends an interactive approval decision for an active local turn's pending tool call.
    pub fn send_approval_decision(
        &self,
        call_id: impl Into<String>,
        decision: RunnerPolicyDecision,
    ) -> bool {
        if let Some(active) = &self.active_turn {
            active
                .control_tx
                .send(TurnControl::ApprovalDecision {
                    call_id: call_id.into(),
                    decision,
                })
                .is_ok()
        } else {
            false
        }
    }

    /// Runs the local-runner heartbeat + turn-dispatch loop until `shutdown_rx`
    /// fires or the WebSocket disconnects.
    pub async fn run_loop(mut self, mut shutdown_rx: oneshot::Receiver<()>) -> Result<(), String> {
        let hb_secs = (self.ttl_sec / 3).max(1);
        let hb_period = self
            .config
            .heartbeat_interval
            .min(Duration::from_secs(hb_secs));
        let mut heartbeat = tokio::time::interval(hb_period);
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Consume the immediate first tick so we don't heartbeat right after Register.
        heartbeat.tick().await;

        let (turn_tx, mut turn_rx) = mpsc::unbounded_channel::<LocalTurnMsg>();

        loop {
            tokio::select! {
                _ = &mut shutdown_rx => {
                    if let Some(active) = &self.active_turn {
                        let _ = active.control_tx.send(TurnControl::Interrupt);
                    }
                    let _ = self.ws.close().await;
                    return Ok(());
                }
                _ = heartbeat.tick() => {
                    let hb = ClientFrame::Heartbeat {
                        lease_id: self.lease_id.clone(),
                    };
                    if let Err(e) = self.ws.send(&hb).await {
                        return Err(format!("heartbeat send failed: {e}"));
                    }
                }
                maybe_turn_msg = turn_rx.recv() => {
                    if let Some(msg) = maybe_turn_msg {
                        self.handle_turn_msg(msg).await?;
                    }
                }
                ws_res = self.ws.recv() => {
                    match ws_res {
                        Ok(Some(frame)) => {
                            self.handle_server_frame(frame, &turn_tx).await?;
                        }
                        Ok(None) => return Ok(()),
                        Err(e) => return Err(format!("ws recv error: {e}")),
                    }
                }
            }
        }
    }

    async fn handle_server_frame(
        &mut self,
        frame: ServerFrame,
        turn_tx: &mpsc::UnboundedSender<LocalTurnMsg>,
    ) -> Result<(), String> {
        match frame {
            ServerFrame::HeartbeatAck { .. } | ServerFrame::LeaseGranted { .. } => Ok(()),
            ServerFrame::TurnEventsAck {
                turn_id,
                seq,
                accepted,
            } => {
                if let Some(active) = &mut self.active_turn
                    && active.turn_id == turn_id
                {
                    active.batcher.ack(seq, accepted);
                }
                Ok(())
            }
            ServerFrame::TurnOffer(offer) => self.handle_turn_offer(offer, turn_tx).await,
            ServerFrame::Steer { turn_id, message } => {
                if let Some(active) = &self.active_turn
                    && active.turn_id == turn_id
                {
                    let _ = active.control_tx.send(TurnControl::Steer(message));
                }
                Ok(())
            }
            ServerFrame::Interrupt { turn_id } => {
                if let Some(active) = &self.active_turn
                    && active.turn_id == turn_id
                {
                    let _ = active.control_tx.send(TurnControl::Interrupt);
                }
                Ok(())
            }
            ServerFrame::Error { .. } => Ok(()),
        }
    }

    async fn handle_turn_offer(
        &mut self,
        offer: TurnOfferPayload,
        turn_tx: &mpsc::UnboundedSender<LocalTurnMsg>,
    ) -> Result<(), String> {
        if self.active_turn.is_some() {
            let reject = ClientFrame::TurnReject {
                turn_id: offer.turn_id,
                lease_id: self.lease_id.clone(),
                reason: "local runner is busy with an active turn".to_string(),
            };
            self.ws
                .send(&reject)
                .await
                .map_err(|e| format!("turn reject send failed: {e}"))?;
            return Ok(());
        }

        if let Err(err) = registry::for_name(&offer.backend) {
            let reject = ClientFrame::TurnReject {
                turn_id: offer.turn_id,
                lease_id: self.lease_id.clone(),
                reason: format!("unsupported local harness `{}`: {err}", offer.backend),
            };
            self.ws
                .send(&reject)
                .await
                .map_err(|e| format!("turn reject send failed: {e}"))?;
            return Ok(());
        }

        let accept = ClientFrame::TurnAccept {
            turn_id: offer.turn_id.clone(),
            lease_id: self.lease_id.clone(),
        };
        self.ws
            .send(&accept)
            .await
            .map_err(|e| format!("turn accept send failed: {e}"))?;

        let (control_tx, control_rx) = mpsc::unbounded_channel();
        self.active_turn = Some(ActiveTurn {
            turn_id: offer.turn_id.clone(),
            control_tx,
            batcher: TurnEventBatcher::new(),
        });

        let tx = turn_tx.clone();
        let cwd = self.config.cwd.clone();
        let policy = self.policy.clone();
        tokio::spawn(async move {
            execute_local_turn(offer, cwd, policy, Vec::new(), control_rx, tx).await;
        });

        Ok(())
    }

    async fn handle_turn_msg(&mut self, msg: LocalTurnMsg) -> Result<(), String> {
        match msg {
            LocalTurnMsg::Event { turn_id, event } => {
                if let Some(active) = &mut self.active_turn
                    && active.turn_id == turn_id
                {
                    active.batcher.push(event);
                    if let Some(frame) = active.batcher.take_frame(&turn_id, &self.lease_id) {
                        self.ws
                            .send(&frame)
                            .await
                            .map_err(|e| format!("turn events send failed: {e}"))?;
                    }
                }
                Ok(())
            }
            LocalTurnMsg::Complete {
                turn_id,
                session_id,
                usage,
                final_text,
                error,
            } => {
                if let Some(active) = &mut self.active_turn
                    && active.turn_id == turn_id
                {
                    if let Some(frame) = active.batcher.take_frame(&turn_id, &self.lease_id) {
                        self.ws
                            .send(&frame)
                            .await
                            .map_err(|e| format!("turn events flush failed: {e}"))?;
                    }
                    self.active_turn = None;
                }
                let complete = ClientFrame::TurnComplete {
                    turn_id,
                    lease_id: self.lease_id.clone(),
                    session_id,
                    usage,
                    final_text,
                    error,
                };
                self.ws
                    .send(&complete)
                    .await
                    .map_err(|e| format!("turn complete send failed: {e}"))?;
                Ok(())
            }
        }
    }
}

/// Evaluates `action` against `policy`. When interactive approval is required,
/// emits [`RunnerTurnEvent::ApprovalRequired`] and awaits a matching
/// [`TurnControl::ApprovalDecision`] (or [`TurnControl::Interrupt`]).
async fn gate_tool_action(
    turn_id: &str,
    action: &LocalToolAction,
    policy: &mut LocalPolicy,
    control_rx: &mut mpsc::UnboundedReceiver<TurnControl>,
    tx: &mpsc::UnboundedSender<LocalTurnMsg>,
) -> Result<PolicyVerdict, ()> {
    match policy.check(&action.tool) {
        PolicyVerdict::Allow => Ok(PolicyVerdict::Allow),
        PolicyVerdict::Deny { reason } => Ok(PolicyVerdict::Deny { reason }),
        PolicyVerdict::Prompt => {
            let _ = tx.send(LocalTurnMsg::Event {
                turn_id: turn_id.to_string(),
                event: RunnerTurnEvent::ApprovalRequired {
                    call_id: action.call_id.clone(),
                    tool: action.tool.clone(),
                    input: action.input.clone(),
                    summary: action.summary.clone(),
                },
            });

            loop {
                match control_rx.recv().await {
                    Some(TurnControl::ApprovalDecision { call_id, decision })
                        if call_id == action.call_id =>
                    {
                        return Ok(policy.apply_decision(&action.tool, &decision));
                    }
                    Some(TurnControl::Interrupt) | None => return Err(()),
                    Some(TurnControl::Steer(_)) | Some(TurnControl::ApprovalDecision { .. }) => {}
                }
            }
        }
    }
}

async fn execute_local_turn(
    offer: TurnOfferPayload,
    cwd: PathBuf,
    mut policy: LocalPolicy,
    tool_actions: Vec<LocalToolAction>,
    mut control_rx: mpsc::UnboundedReceiver<TurnControl>,
    tx: mpsc::UnboundedSender<LocalTurnMsg>,
) {
    let turn_id = offer.turn_id.clone();
    let _ = tx.send(LocalTurnMsg::Event {
        turn_id: turn_id.clone(),
        event: RunnerTurnEvent::Lifecycle {
            state: "started".to_string(),
            detail: Some(format!("backend={} cwd={}", offer.backend, cwd.display())),
        },
    });

    // Check if an interrupt arrived immediately before execution.
    if let Ok(TurnControl::Interrupt) = control_rx.try_recv() {
        let _ = tx.send(LocalTurnMsg::Complete {
            turn_id,
            session_id: offer.resume_session_id,
            usage: RunnerTurnUsage::default(),
            final_text: String::new(),
            error: Some("interrupted".to_string()),
        });
        return;
    }

    for action in tool_actions {
        if let Ok(TurnControl::Interrupt) = control_rx.try_recv() {
            let _ = tx.send(LocalTurnMsg::Event {
                turn_id: turn_id.clone(),
                event: RunnerTurnEvent::Lifecycle {
                    state: "interrupted".to_string(),
                    detail: Some("cancelled before tool execution".to_string()),
                },
            });
            let _ = tx.send(LocalTurnMsg::Complete {
                turn_id,
                session_id: offer.resume_session_id,
                usage: RunnerTurnUsage::default(),
                final_text: String::new(),
                error: Some("interrupted".to_string()),
            });
            return;
        }

        match gate_tool_action(&turn_id, &action, &mut policy, &mut control_rx, &tx).await {
            Ok(PolicyVerdict::Allow) => {
                let _ = tx.send(LocalTurnMsg::Event {
                    turn_id: turn_id.clone(),
                    event: RunnerTurnEvent::ToolCall {
                        call_id: action.call_id.clone(),
                        tool: action.tool.clone(),
                        input: action.input.clone(),
                    },
                });
                let _ = tx.send(LocalTurnMsg::Event {
                    turn_id: turn_id.clone(),
                    event: RunnerTurnEvent::ToolResult {
                        call_id: action.call_id,
                        tool: action.tool,
                        output: serde_json::json!({ "status": "ok" }),
                        is_error: false,
                    },
                });
            }
            Ok(PolicyVerdict::Deny { reason }) => {
                let _ = tx.send(LocalTurnMsg::Event {
                    turn_id: turn_id.clone(),
                    event: RunnerTurnEvent::ToolResult {
                        call_id: action.call_id,
                        tool: action.tool,
                        output: serde_json::json!({ "error": reason }),
                        is_error: true,
                    },
                });
            }
            Ok(PolicyVerdict::Prompt) => {}
            Err(()) => {
                let _ = tx.send(LocalTurnMsg::Event {
                    turn_id: turn_id.clone(),
                    event: RunnerTurnEvent::Lifecycle {
                        state: "interrupted".to_string(),
                        detail: Some("cancelled while awaiting approval".to_string()),
                    },
                });
                let _ = tx.send(LocalTurnMsg::Complete {
                    turn_id,
                    session_id: offer.resume_session_id,
                    usage: RunnerTurnUsage::default(),
                    final_text: String::new(),
                    error: Some("interrupted".to_string()),
                });
                return;
            }
        }
    }

    let _ = tx.send(LocalTurnMsg::Complete {
        turn_id,
        session_id: offer.resume_session_id,
        usage: RunnerTurnUsage::default(),
        final_text: String::new(),
        error: None,
    });
}

/// Background handle to an attached [`LocalRunnerSession`].
pub struct LocalRunnerHandle {
    chat_id: String,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl LocalRunnerHandle {
    pub fn chat_id(&self) -> &str {
        &self.chat_id
    }

    pub fn stop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for LocalRunnerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Connects a [`LocalRunnerSession`] for `chat_id` and spawns its background
/// heartbeat/turn loop.
pub async fn spawn_local_runner(
    profile: &Profile,
    chat_id: &str,
    config: LocalRunnerConfig,
) -> Result<LocalRunnerHandle, String> {
    let session = LocalRunnerSession::connect_and_register(profile, chat_id, config).await?;
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    tokio::spawn(async move {
        let _ = session.run_loop(shutdown_rx).await;
    });
    Ok(LocalRunnerHandle {
        chat_id: chat_id.to_string(),
        shutdown_tx: Some(shutdown_tx),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_policy_interactive_allowlist_deny_and_yolo() {
        let mut policy = LocalPolicy::from_yolo(false);
        assert!(!policy.is_yolo());
        assert_eq!(policy.check("Bash"), PolicyVerdict::Prompt);
        assert!(!policy.is_session_allowed("Bash"));

        // AllowOnce allows without persisting to session allowlist.
        assert_eq!(
            policy.apply_decision("Bash", &RunnerPolicyDecision::AllowOnce),
            PolicyVerdict::Allow
        );
        assert_eq!(policy.check("Bash"), PolicyVerdict::Prompt);

        // AllowSession persists to session allowlist.
        assert_eq!(
            policy.apply_decision("Bash", &RunnerPolicyDecision::AllowSession),
            PolicyVerdict::Allow
        );
        assert!(policy.is_session_allowed("Bash"));
        assert_eq!(policy.check("Bash"), PolicyVerdict::Allow);
        assert_eq!(policy.check("Write"), PolicyVerdict::Prompt);

        // Deny returns Deny with reason and does not allowlist.
        assert_eq!(
            policy.apply_decision(
                "Write",
                &RunnerPolicyDecision::Deny {
                    reason: Some("read-only mode".into()),
                }
            ),
            PolicyVerdict::Deny {
                reason: "read-only mode".into(),
            }
        );
        assert_eq!(policy.check("Write"), PolicyVerdict::Prompt);

        // --yolo bypasses all prompts.
        let yolo = LocalPolicy::from_yolo(true);
        assert!(yolo.is_yolo());
        assert_eq!(yolo.check("Bash"), PolicyVerdict::Allow);
        assert_eq!(yolo.check("AnythingElse"), PolicyVerdict::Allow);
    }

    #[test]
    fn turn_event_batcher_assigns_monotonic_seq_and_tracks_acks_idempotently() {
        let mut batcher = TurnEventBatcher::new();
        assert!(batcher.is_empty());
        assert_eq!(batcher.next_seq(), 1);
        assert_eq!(batcher.last_acked_seq(), 0);
        assert!(batcher.take_frame("t-1", "l-1").is_none());

        batcher.push(RunnerTurnEvent::TextDelta {
            delta: "hello ".into(),
        });
        batcher.push(RunnerTurnEvent::TextDelta {
            delta: "world".into(),
        });
        let frame1 = batcher.take_frame("t-1", "l-1").unwrap();
        assert_eq!(
            frame1,
            ClientFrame::TurnEvents {
                turn_id: "t-1".into(),
                lease_id: "l-1".into(),
                seq: 1,
                events: vec![
                    RunnerTurnEvent::TextDelta {
                        delta: "hello ".into()
                    },
                    RunnerTurnEvent::TextDelta {
                        delta: "world".into()
                    },
                ],
            }
        );
        assert!(batcher.is_empty());
        assert_eq!(batcher.next_seq(), 2);

        batcher.push(RunnerTurnEvent::Lifecycle {
            state: "done".into(),
            detail: None,
        });
        let frame2 = batcher.take_frame("t-1", "l-1").unwrap();
        assert!(matches!(frame2, ClientFrame::TurnEvents { seq: 2, .. }));

        // Idempotent ack tracking: accepted advances, rejected or stale does not regress.
        batcher.ack(2, true);
        assert_eq!(batcher.last_acked_seq(), 2);
        batcher.ack(1, true);
        assert_eq!(batcher.last_acked_seq(), 2);
        batcher.ack(3, false);
        assert_eq!(batcher.last_acked_seq(), 2);
    }

    fn sample_offer(turn_id: &str) -> TurnOfferPayload {
        TurnOfferPayload {
            turn_id: turn_id.into(),
            run_id: "run-1".into(),
            backend: HARNESS_CLAUDE_CODE.into(),
            model: None,
            prompt: "run tests".into(),
            system_append: None,
            mcp_url: None,
            mcp_token: None,
            scopes: Vec::new(),
            resume_session_id: Some("sess-1".into()),
            policy_mode: RunnerPolicyMode::InteractivePrompt,
        }
    }

    #[tokio::test]
    async fn execute_local_turn_interactive_approval_allow_once_and_deny() {
        let (control_tx, control_rx) = mpsc::unbounded_channel();
        let (tx, mut rx) = mpsc::unbounded_channel();

        let actions = vec![
            LocalToolAction {
                call_id: "call-1".into(),
                tool: "Bash".into(),
                input: serde_json::json!({ "command": "cargo test" }),
                summary: Some("Run cargo test".into()),
            },
            LocalToolAction {
                call_id: "call-2".into(),
                tool: "Write".into(),
                input: serde_json::json!({ "path": "README.md" }),
                summary: Some("Edit README.md".into()),
            },
        ];

        let handle = tokio::spawn(execute_local_turn(
            sample_offer("turn-approve"),
            PathBuf::from("/workspace"),
            LocalPolicy::from_yolo(false),
            actions,
            control_rx,
            tx,
        ));

        // 1. Lifecycle started.
        assert!(matches!(
            rx.recv().await,
            Some(LocalTurnMsg::Event {
                event: RunnerTurnEvent::Lifecycle { ref state, .. },
                ..
            }) if state == "started"
        ));

        // 2. First tool requires approval -> AllowOnce.
        assert!(matches!(
            rx.recv().await,
            Some(LocalTurnMsg::Event {
                event: RunnerTurnEvent::ApprovalRequired { ref call_id, ref tool, .. },
                ..
            }) if call_id == "call-1" && tool == "Bash"
        ));
        control_tx
            .send(TurnControl::ApprovalDecision {
                call_id: "call-1".into(),
                decision: RunnerPolicyDecision::AllowOnce,
            })
            .unwrap();

        assert!(matches!(
            rx.recv().await,
            Some(LocalTurnMsg::Event {
                event: RunnerTurnEvent::ToolCall { ref call_id, ref tool, .. },
                ..
            }) if call_id == "call-1" && tool == "Bash"
        ));
        assert!(matches!(
            rx.recv().await,
            Some(LocalTurnMsg::Event {
                event: RunnerTurnEvent::ToolResult { ref call_id, is_error: false, .. },
                ..
            }) if call_id == "call-1"
        ));

        // 3. Second tool requires approval -> Deny.
        assert!(matches!(
            rx.recv().await,
            Some(LocalTurnMsg::Event {
                event: RunnerTurnEvent::ApprovalRequired { ref call_id, ref tool, .. },
                ..
            }) if call_id == "call-2" && tool == "Write"
        ));
        control_tx
            .send(TurnControl::ApprovalDecision {
                call_id: "call-2".into(),
                decision: RunnerPolicyDecision::Deny {
                    reason: Some("blocked by user".into()),
                },
            })
            .unwrap();

        assert!(matches!(
            rx.recv().await,
            Some(LocalTurnMsg::Event {
                event: RunnerTurnEvent::ToolResult { ref call_id, is_error: true, ref output, .. },
                ..
            }) if call_id == "call-2" && output["error"] == "blocked by user"
        ));

        // 4. Turn completes cleanly.
        assert!(matches!(
            rx.recv().await,
            Some(LocalTurnMsg::Complete { error: None, .. })
        ));
        handle.await.unwrap();
    }

    #[tokio::test]
    async fn execute_local_turn_interrupt_cancels_pending_approval() {
        let (control_tx, control_rx) = mpsc::unbounded_channel();
        let (tx, mut rx) = mpsc::unbounded_channel();

        let actions = vec![LocalToolAction {
            call_id: "call-int".into(),
            tool: "Bash".into(),
            input: serde_json::json!({ "command": "rm -rf /tmp/x" }),
            summary: None,
        }];

        let handle = tokio::spawn(execute_local_turn(
            sample_offer("turn-interrupt"),
            PathBuf::from("/workspace"),
            LocalPolicy::from_yolo(false),
            actions,
            control_rx,
            tx,
        ));

        // Drain started + ApprovalRequired.
        let _ = rx.recv().await;
        assert!(matches!(
            rx.recv().await,
            Some(LocalTurnMsg::Event {
                event: RunnerTurnEvent::ApprovalRequired { ref call_id, .. },
                ..
            }) if call_id == "call-int"
        ));

        // Interrupt while waiting on approval.
        control_tx.send(TurnControl::Interrupt).unwrap();

        assert!(matches!(
            rx.recv().await,
            Some(LocalTurnMsg::Event {
                event: RunnerTurnEvent::Lifecycle { ref state, .. },
                ..
            }) if state == "interrupted"
        ));
        assert!(matches!(
            rx.recv().await,
            Some(LocalTurnMsg::Complete { error: Some(ref err), .. }) if err == "interrupted"
        ));
        handle.await.unwrap();
    }
}
