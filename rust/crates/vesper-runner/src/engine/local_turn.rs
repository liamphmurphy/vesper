//! Turns of the local-model harness, run in-process on the runner host.
//! Port of `server/internal/runner/local_turn.go`.
//!
//! Differences from Go:
//! - The secrets box that opens a provider's stored API key is
//!   [`Runner::secret_box`] (Go reads it off `Secrets.(*secrets.Service)`);
//!   without one, a provider with a stored key can't be resolved and the
//!   turn reports that.
//! - The persona of a compact chat prompt is loaded here (Go's
//!   `chatPersona`), with its memory from [`Runner::chat_sources`]; that
//!   failing falls back to the generic prompt, as in Go.

use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_harness::agentdef::{HARNESS_LOCAL, OPTION_NO_MCP, OPTION_NO_TOOLS};
use vesper_harness::core::{Event, Harness, HarnessError, TurnResult, Usage, track_plans};
use vesper_harness::local::{LocalHarness, McpSession};
use vesper_harness::session::{PolicyDecision, PolicyFn};

use super::backend::{Process, ProcessReader, ProcessWriter};
use super::chat::ChatTurnCode;
use super::chat_images::ChatImages;
use super::execution::Ctx;
use super::opening::OpeningLine;
use super::prepare::sensitive_values;
use super::runner::{millis, usd_micros};
use super::runner_lifecycle::{PendingRunEvent, RunCtx, Runner, TOKEN_ENV};
use super::runner_session::redact_payload;
use super::stream::ChatDeltaStreamer;
use crate::localmodel::{
    AgentLoopRequest, ChatMessage, Client, KIND_APPLE_FOUNDATION, Provider, Service as LocalModels,
    StreamEvent, ToolDefinition, ToolExecutor, ToolFunctionSchema, error_message,
};
use crate::personas::store::get_persona;
use crate::runs::chat_personas::chat_speaker_id;
use crate::runs::{VERB_RUN_CANCELLED, is_chat_purpose};
use crate::store::models::RunTurn;
use crate::store::{chat as qc, runner as qr, runs as qs};

pub const LOCAL_COMPACT_CONTEXT_THRESHOLD: i64 = 8192;
pub const LOCAL_COMPACT_SYSTEM_CHARS: usize = 1400;
pub const LOCAL_COMPACT_HISTORY_CHARS: usize = 3200;
pub const LOCAL_COMPACT_PROMPT_CHARS: usize = 6000;
pub const LOCAL_STANDARD_SYSTEM_CHARS: usize = 24000;
pub const LOCAL_STANDARD_HISTORY_CHARS: usize = 24000;
pub const LOCAL_HISTORY_MAX_ROWS: i64 = 30;

/// Raw log kept per turn.
const RAW_LOG_LIMIT: usize = 64 << 20;
/// Bounds connecting to Vesper's MCP endpoint and listing its tools.
const LOCAL_MCP_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Bounds each MCP request, tool calls included (Go's http.Client timeout).
const LOCAL_MCP_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// The first `n` characters of `s` (Go `clipRunes`, from
/// `chat_suggestions.go`).
pub fn clip_runes(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((i, _)) => s[..i].to_string(),
        None => s.to_string(),
    }
}

/// What the supervisor stops in a local turn: cancelling the agent loop
/// (Go `localCancelProcess`).
struct LocalCancelProcess {
    cancel: CancellationToken,
}

impl Process for LocalCancelProcess {
    fn take_stdin(&self) -> Option<ProcessWriter> {
        None
    }
    fn take_stdout(&self) -> Option<ProcessReader> {
        None
    }
    fn take_stderr(&self) -> Option<ProcessReader> {
        None
    }
    fn interrupt(&self) -> io::Result<()> {
        self.cancel.cancel();
        Ok(())
    }
    fn kill(&self) -> io::Result<()> {
        self.cancel.cancel();
        Ok(())
    }
    fn wait(&self) -> BoxFuture<'_, io::Result<i32>> {
        Box::pin(async { Ok(0) })
    }
}

/// Runs the model's tool calls through Vesper's MCP endpoint, after the
/// turn's policy allows them (Go's `execFn` in `connectLocalMCP`).
struct LocalMcpExecutor {
    session: Arc<McpSession>,
    check: Option<PolicyFn>,
    cancel: CancellationToken,
}

impl ToolExecutor for LocalMcpExecutor {
    fn execute<'a>(
        &'a self,
        name: &'a str,
        args_json: &'a str,
    ) -> BoxFuture<'a, Result<String, HarnessError>> {
        Box::pin(async move {
            let mut args = Map::new();
            if !args_json.trim().is_empty()
                && let Ok(Value::Object(m)) = serde_json::from_str::<Value>(args_json)
            {
                args = m;
            }
            if let Some(check) = &self.check
                && let PolicyDecision::Deny(reason) = check(name.to_string(), args.clone()).await
            {
                let reason = if reason.is_empty() {
                    "Vesper denied this tool call.".to_string()
                } else {
                    reason
                };
                return Err(HarnessError::Protocol(reason));
            }
            self.session
                .call_tool(name, Value::Object(args), &self.cancel)
                .await
        })
    }
}

/// A provider model's context window: the discovered one, else 4096 for
/// Apple Foundation Models, else unknown (0) (Go `localModelContextWindow`).
pub fn local_model_context_window(p: &Provider, model_id: &str) -> i64 {
    if let Some(dm) = p
        .discovered_models
        .iter()
        .find(|dm| dm.id == model_id && dm.context_window > 0)
    {
        return dm.context_window;
    }
    if p.kind == KIND_APPLE_FOUNDATION {
        return 4096;
    }
    0
}

fn append_raw(raw: &Mutex<Vec<u8>>, line: &[u8]) {
    let mut raw = raw.lock().unwrap_or_else(|e| e.into_inner());
    if raw.len() < RAW_LOG_LIMIT {
        raw.extend_from_slice(line);
        raw.push(b'\n');
    }
}

/// What `run_local_turn` produced (Go's `harness.Result, []byte, int, error`).
struct LocalOutcome {
    res: TurnResult,
    raw: Vec<u8>,
    code: i32,
    err: Option<String>,
}

impl Runner {
    /// Vesper's /mcp as this host reaches it (Go `hostMCPURL`): internal
    /// microVM hostnames only resolve inside the guest, so they give "".
    pub fn host_mcp_url(&self) -> String {
        let u = self.cfg.host_mcp_url.trim();
        if !u.is_empty() {
            return u.to_string();
        }
        let u = self.cfg.mcp_url.trim();
        if u.contains(".vesper.internal") {
            return String::new();
        }
        u.to_string()
    }

    /// Runs a local-model turn in-process on the runner host, so it can reach
    /// loopback/LAN providers (Apple Foundation Models on 127.0.0.1:11439,
    /// Ollama, MLX, OpenAI-compatible servers) without booting a microVM
    /// whose egress blocks loopback and private IPs (Go `finishLocalTurn`).
    #[allow(clippy::too_many_arguments)]
    pub async fn finish_local_turn(
        self: &Arc<Self>,
        ctx: &Ctx,
        c: &RunCtx,
        turn: &RunTurn,
        section: &[u8],
        prompt: &str,
        token: &str,
        env: &HashMap<String, String>,
        remaining: Duration,
        claimed: Instant,
        queue_wait_ms: i64,
    ) {
        let mut c = c.clone();
        let chat = is_chat_purpose(&c.run.purpose);
        let mut sensitive = sensitive_values(env);
        if !token.is_empty() {
            sensitive.insert(TOKEN_ENV.to_string(), token.to_string());
        }

        let first_text_ms = Arc::new(AtomicI64::new(-1));
        if chat && let Ok(Some(sess)) = qc::chat_session_for_run(&self.pool, Some(c.run.id)).await {
            c.chat_id = sess.id;
            c.streamer = ChatDeltaStreamer::new(
                self.events.clone(),
                sess.id,
                c.run.id,
                turn.id,
                sensitive.clone(),
            );
        }

        self.event(
            ctx,
            c.run.id,
            "lifecycle",
            json!({"state": "turn_started", "turn": turn.seq, "trigger": turn.trigger,
                "harness": c.spec.harness, "resume": false, "warm_session": false,
                "instruction_bytes": section.len(), "skills": 0}),
        )
        .await;

        let harness_start = Instant::now();
        let setup_ms = millis(harness_start.duration_since(claimed));
        let on_text = {
            let first = Arc::clone(&first_text_ms);
            let streamer = c.streamer.clone();
            move |delta: &str| {
                if delta.is_empty() {
                    return;
                }
                let since = millis(harness_start.elapsed());
                let _ = first.compare_exchange(-1, since, Ordering::SeqCst, Ordering::SeqCst);
                if let Some(s) = &streamer {
                    s.push(delta);
                }
            }
        };

        let out = self
            .run_local_turn(
                ctx,
                &c,
                turn,
                section,
                prompt,
                token,
                &mut sensitive,
                remaining,
                self.policy_check(&c),
                on_text,
            )
            .await;
        if let Some(s) = &c.streamer {
            s.close();
        }
        let LocalOutcome {
            res,
            raw,
            code,
            err: wait_err,
        } = out;

        let harness_dur = harness_start.elapsed();
        self.add_timing(c.run.id, Duration::ZERO, harness_dur).await;
        if chat {
            let total_ms = (Utc::now() - turn.started_at).num_milliseconds().max(0);
            let ft_ms = first_text_ms.load(Ordering::SeqCst);
            let harness_ms = millis(harness_dur);
            tracing::info!(run = %c.run.id, turn = turn.seq, harness = %c.spec.harness,
                model = %c.spec.model, effort = "", resume = false, warm_session = false,
                queue_wait_ms, setup_ms, first_text_ms = ft_ms, harness_ms, total_ms,
                "chat_turn_timing");
            self.event(
                ctx,
                c.run.id,
                "lifecycle",
                json!({
                    "state": "turn_timing",
                    "turn": turn.seq,
                    "harness": c.spec.harness,
                    "model": c.spec.model,
                    "effort": "",
                    "resume": false,
                    "warm_session": false,
                    "queue_wait_ms": queue_wait_ms,
                    "setup_ms": setup_ms,
                    "first_text_ms": ft_ms,
                    "harness_ms": harness_ms,
                    "total_ms": total_ms,
                }),
            )
            .await;
        }

        let log_key = self.save_log(c.run.id, turn.seq, raw).await;
        if chat {
            if !ctx.is_cancelled() {
                self.finish_chat_turn(
                    ctx,
                    &c,
                    turn,
                    &res,
                    code,
                    wait_err.as_deref(),
                    log_key.as_deref(),
                    ChatTurnCode::default(),
                    ChatImages::default(),
                )
                .await;
            }
            return;
        }
        if ctx.is_cancelled() {
            return;
        }
        let usage = serde_json::to_value(&res.usage).unwrap_or_else(|_| json!({}));
        if let Err(err) =
            qr::finish_turn(&self.pool, turn.id, Some(code), log_key.as_deref(), &usage).await
        {
            tracing::error!(run = %c.run.id, turn = turn.seq, harness = HARNESS_LOCAL, %err, "finish turn");
        }
        if res.usage != Usage::default() {
            let params = qs::AddRunUsageParams {
                id: c.run.id,
                tool_calls: res.usage.tool_calls as i32,
                input_tokens: res.usage.input_tokens,
                output_tokens: res.usage.output_tokens,
                cost_usd_micros: usd_micros(res.usage.cost_usd),
                cost_source: (!res.usage.cost_source.is_empty())
                    .then(|| res.usage.cost_source.clone()),
            };
            if let Err(err) = qs::add_run_usage(&self.pool, &params).await {
                tracing::error!(run = %c.run.id, turn = turn.seq, harness = HARNESS_LOCAL, %err, "record usage");
            }
        }
        self.event(
            ctx,
            c.run.id,
            "lifecycle",
            json!({"state": "turn_ended", "turn": turn.seq, "exit_code": code}),
        )
        .await;
        if ctx.is_cancelled() {
            return;
        }
        self.after_turn(ctx, c.run.id, &res, &res.error, code, wait_err.as_deref())
            .await;
    }

    /// Resolves the turn's provider and runs the agent loop against it
    /// (Go `runLocalTurn`).
    #[allow(clippy::too_many_arguments)]
    async fn run_local_turn(
        self: &Arc<Self>,
        ctx: &Ctx,
        c: &RunCtx,
        turn: &RunTurn,
        section: &[u8],
        prompt: &str,
        token: &str,
        sensitive: &mut HashMap<String, String>,
        remaining: Duration,
        check: PolicyFn,
        on_text_delta: impl Fn(&str) + Send + Sync,
    ) -> LocalOutcome {
        let lm = LocalModels {
            secret_box: self.secret_box.clone(),
            ..LocalModels::new(self.pool.clone())
        };
        let (prov, resolved_model, api_key) = match lm
            .resolve_local_model(c.run.workspace_id, &c.spec.model)
            .await
        {
            Ok(r) => r,
            Err(err) => {
                let msg = format!(
                    "No enabled local model provider could serve {}: {err}",
                    vesper_harness::gocompat::go_quote(&c.spec.model)
                );
                return LocalOutcome {
                    res: TurnResult {
                        is_error: true,
                        error: msg.clone(),
                        ..TurnResult::default()
                    },
                    raw: format!("{msg}\n").into_bytes(),
                    code: 1,
                    err: None,
                };
            }
        };

        let chat_sess_res = if !c.chat_id.is_nil() {
            qc::get_chat_session(&self.pool, c.chat_id, c.run.workspace_id).await
        } else {
            qc::chat_session_for_run(&self.pool, Some(c.run.id)).await
        };
        let chat_sess = match chat_sess_res {
            Ok(sess) => sess,
            Err(err) => {
                let msg = format!("Failed to verify local-only privacy lock: {err}");
                return LocalOutcome {
                    res: TurnResult {
                        is_error: true,
                        error: msg.clone(),
                        ..TurnResult::default()
                    },
                    raw: format!("{msg}\n").into_bytes(),
                    code: 1,
                    err: None,
                };
            }
        };
        let space_id = chat_sess.as_ref().and_then(|s| s.space_id);
        let session_id = chat_sess
            .as_ref()
            .map(|s| s.id)
            .or_else(|| (!c.chat_id.is_nil()).then_some(c.chat_id));
        let speaker_persona_id = chat_sess
            .as_ref()
            .and_then(chat_speaker_id)
            .filter(|id| !id.is_nil());
        let agent_persona_id = (!c.run.agent_id.is_nil()).then_some(c.run.agent_id);
        let allow_mesh = (c.spec.option("allow_mesh_on_private_tailnet") == "true"
            || std::env::var("VESPER_ALLOW_LOCAL_ONLY_MESH")
                .ok()
                .as_deref()
                == Some("1"))
            && crate::localmodel::locality::is_private_tailnet_url(&prov.base_url);
        let primary_persona = speaker_persona_id.or(agent_persona_id);
        let mut scope_validation = lm
            .validate_provider_for_scope(
                c.run.workspace_id,
                &prov,
                allow_mesh,
                space_id,
                primary_persona,
                session_id,
            )
            .await;
        if scope_validation.is_ok()
            && let Some(agent_pid) = agent_persona_id
            && primary_persona != Some(agent_pid)
        {
            scope_validation = lm
                .validate_provider_for_scope(
                    c.run.workspace_id,
                    &prov,
                    allow_mesh,
                    None,
                    Some(agent_pid),
                    None,
                )
                .await;
        }
        if let Err(err) = scope_validation {
            let msg = err.to_string();
            return LocalOutcome {
                res: TurnResult {
                    is_error: true,
                    error: msg.clone(),
                    ..TurnResult::default()
                },
                raw: format!("{msg}\n").into_bytes(),
                code: 1,
                err: None,
            };
        }
        if !api_key.is_empty() {
            sensitive.insert("VESPER_LOCAL_API_KEY".into(), api_key.clone());
            // Go's streamer shares this map; ours holds a copy.
            if let Some(s) = &c.streamer {
                s.add_sensitive("VESPER_LOCAL_API_KEY", &api_key);
            }
        }

        let context_window = local_model_context_window(&prov, &resolved_model);
        let compact = prov.kind == KIND_APPLE_FOUNDATION
            || (context_window > 0 && context_window <= LOCAL_COMPACT_CONTEXT_THRESHOLD);

        let system_prompt = self.local_system_prompt(c, section, compact).await;
        let mut history = Vec::new();
        if is_chat_purpose(&c.run.purpose) && !c.chat_id.is_nil() {
            let budget = if compact {
                LOCAL_COMPACT_HISTORY_CHARS
            } else {
                LOCAL_STANDARD_HISTORY_CHARS
            };
            history = self.local_chat_history(c.chat_id, turn.id, budget).await;
        }
        let mut user_prompt = prompt.to_string();
        if compact {
            user_prompt = clip_runes(&user_prompt, LOCAL_COMPACT_PROMPT_CHARS);
        }

        let turn_cancel = ctx.cancel.child_token();
        let sup = self.supervise(
            ctx,
            c,
            Arc::new(LocalCancelProcess {
                cancel: turn_cancel.clone(),
            }),
            remaining,
            None,
            None,
        );

        let no_tools = c.spec.option(OPTION_NO_TOOLS) == "true";
        let no_mcp = no_tools || c.spec.option(OPTION_NO_MCP) == "true";
        let mut tools = Vec::new();
        let mut executor: Option<Arc<dyn ToolExecutor>> = None;
        let mut mcp_session = None;
        // Apple Foundation Models runs on a 4096-token on-device window and
        // its loopback bridge handles text chat completions without OpenAI
        // tools.
        if !no_mcp && prov.kind != KIND_APPLE_FOUNDATION {
            let mcp_url = self.host_mcp_url();
            if !mcp_url.is_empty()
                && let Some((session, defs)) =
                    self.connect_local_mcp(&turn_cancel, &mcp_url, token).await
            {
                tools = defs;
                executor = Some(Arc::new(LocalMcpExecutor {
                    session: Arc::clone(&session),
                    check: Some(check),
                    cancel: turn_cancel.clone(),
                }));
                mcp_session = Some(session);
            }
        }

        let raw = Mutex::new(Vec::<u8>::new());
        let (ev_tx, ev_rx) = mpsc::unbounded_channel::<PendingRunEvent>();
        let flusher = {
            let r = Arc::clone(self);
            let fctx = ctx.clone();
            let run_id = c.run.id;
            tokio::spawn(async move { r.flush_run_events(&fctx, run_id, ev_rx).await })
        };

        let mut parser = LocalHarness::default().new_parser(&resolved_model);
        let opening = Arc::new(Mutex::new(OpeningLine::default()));
        let emit = {
            let r = Arc::clone(self);
            let c = c.clone();
            let sensitive = sensitive.clone();
            let opening = Arc::clone(&opening);
            track_plans(Arc::new(move |e: Event| {
                let typ = e.kind.as_str();
                let (payload, b) = redact_payload(e.payload, &sensitive);
                opening
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .see(typ, &payload);
                if let Some(t) = &c.skill_reads {
                    t.observe(typ, &payload);
                }
                if (typ == "tool_call" || typ == "tool_use")
                    && let Some(s) = &c.streamer
                {
                    s.reset();
                }
                r.publish_run_event(&c, typ, &b);
                let _ = ev_tx.send(PendingRunEvent {
                    typ: typ.to_string(),
                    payload: b,
                });
            }))
        };
        let mut feed = |ev: StreamEvent| {
            let Ok(b) = serde_json::to_vec(&ev) else {
                return;
            };
            append_raw(&raw, &b);
            if ev.kind == "text_delta" && !ev.text.is_empty() {
                on_text_delta(&ev.text);
            }
            for he in parser.line(&b) {
                emit(he);
            }
        };
        feed(StreamEvent {
            kind: "init".into(),
            model: resolved_model.clone(),
            ..StreamEvent::default()
        });

        let req = AgentLoopRequest {
            base_url: prov.base_url.clone(),
            api_key: api_key.clone(),
            model: resolved_model.clone(),
            system_prompt,
            history,
            user_prompt,
            tools,
            tool_executor: executor,
            ..AgentLoopRequest::default()
        };
        let loop_res = Client::new(None)
            .run_agent_loop(&req, &mut feed, &turn_cancel)
            .await;
        drop(feed);
        drop(emit);
        if let Some(session) = mcp_session {
            session.close().await;
        }

        let _ = flusher.await;
        self.flush_skill_usage(ctx, c).await;

        let sup = sup.stop().await;
        if sup.expired && !is_chat_purpose(&c.run.purpose) {
            let msg = format!(
                "Stopped: reached the {} runtime limit.",
                c.spec.budget.max_runtime
            );
            self.end(
                &ctx.without_cancel(),
                c,
                "cancelled",
                &msg,
                VERB_RUN_CANCELLED,
            )
            .await;
        }

        let mut res = parser.result();
        res.opening = opening
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .line
            .clone();
        let mut code = 0;
        let mut wait_err = None;
        if let Err(loop_err) = loop_res {
            code = 1;
            if matches!(loop_err, HarnessError::Cancelled) && !ctx.is_cancelled() {
                // Cancelled via chat Stop / pause rather than a provider
                // failure.
                wait_err = Some(error_message(&loop_err));
            } else if !res.is_error {
                res.is_error = true;
                res.error = error_message(&loop_err);
            }
        }
        if code == 0 && res.usage.cost_source.is_empty() {
            res.usage.cost_source = "computed".into();
            res.usage.cost_usd = 0.0;
        }
        let raw = std::mem::take(&mut *raw.lock().unwrap_or_else(|p| p.into_inner()));
        LocalOutcome {
            res,
            raw,
            code,
            err: wait_err,
        }
    }

    /// Connects to Vesper's MCP endpoint with the turn's token and lists its
    /// tools as OpenAI function definitions (Go `connectLocalMCP`). Any
    /// failure is logged and leaves the turn without tools.
    async fn connect_local_mcp(
        &self,
        cancel: &CancellationToken,
        mcp_url: &str,
        token: &str,
    ) -> Option<(Arc<McpSession>, Vec<ToolDefinition>)> {
        let conn_cancel = cancel.child_token();
        // One budget for connecting and listing tools, as Go's connCtx.
        let deadline = tokio::time::Instant::now() + LOCAL_MCP_CONNECT_TIMEOUT;
        let connected = tokio::time::timeout_at(
            deadline,
            McpSession::connect(mcp_url, token, LOCAL_MCP_REQUEST_TIMEOUT, &conn_cancel),
        )
        .await;
        let session = match connected {
            Ok(Ok(s)) => s,
            Ok(Err(err)) => {
                tracing::warn!(url = %mcp_url, %err, "local harness MCP connect failed; continuing without MCP tools");
                return None;
            }
            Err(_) => {
                conn_cancel.cancel();
                tracing::warn!(url = %mcp_url, err = "context deadline exceeded", "local harness MCP connect failed; continuing without MCP tools");
                return None;
            }
        };
        let listed = tokio::time::timeout_at(deadline, session.list_tools(&conn_cancel)).await;
        let list = match listed {
            Ok(Ok(l)) => l,
            failed => {
                conn_cancel.cancel();
                session.close().await;
                let err = match failed {
                    Ok(Err(e)) => e.to_string(),
                    _ => "context deadline exceeded".to_string(),
                };
                tracing::warn!(%err, "local harness MCP list tools failed; continuing without MCP tools");
                return None;
            }
        };
        let tools = list
            .into_iter()
            .map(|t| {
                let params = match t.input_schema {
                    Some(v) if !v.is_null() => v,
                    _ => json!({"type": "object", "properties": {}}),
                };
                ToolDefinition {
                    kind: "function".into(),
                    function: ToolFunctionSchema {
                        name: t.name,
                        description: t.description,
                        parameters: Some(params),
                    },
                }
            })
            .collect();
        Some((Arc::new(session), tools))
    }

    /// The system prompt: the turn's instructions, or for a compact model a
    /// short persona line (Go `localSystemPrompt`).
    async fn local_system_prompt(&self, c: &RunCtx, section: &[u8], compact: bool) -> String {
        let text = String::from_utf8_lossy(section);
        if !compact {
            return clip_runes(text.trim(), LOCAL_STANDARD_SYSTEM_CHARS);
        }
        if is_chat_purpose(&c.run.purpose) {
            if let Ok(Some((name, tone, instructions))) = self.local_chat_persona(c).await {
                let mut b = String::from("You are ");
                if !name.trim().is_empty() {
                    b.push_str(name.trim());
                } else {
                    b.push_str("a helpful assistant");
                }
                b.push_str(" in Vesper.");
                let tone = tone.trim();
                if !tone.is_empty() {
                    b.push_str(" Tone: ");
                    b.push_str(tone);
                    b.push('.');
                }
                let inst = instructions.trim();
                if !inst.is_empty() {
                    b.push_str("\n\n");
                    b.push_str(inst);
                }
                return clip_runes(&b, LOCAL_COMPACT_SYSTEM_CHARS);
            }
            return "You are a helpful, concise personal assistant in Vesper.".into();
        }
        clip_runes(text.trim(), LOCAL_COMPACT_SYSTEM_CHARS)
    }

    /// The chat's speaking persona's name, tone and instructions (Go
    /// `chatPersona`, which also loads its memory: a memory failure fails
    /// it the same way). `None` is the built-in Assistant.
    async fn local_chat_persona(
        &self,
        c: &RunCtx,
    ) -> Result<Option<(String, String, String)>, String> {
        let chat = qc::chat_session_for_run(&self.pool, Some(c.run.id))
            .await
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "no rows in result set".to_string())?;
        let Some(id) = chat_speaker_id(&chat) else {
            return Ok(None);
        };
        let Some(p) = get_persona(&self.pool, id, chat.workspace_id, chat.created_by)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(None);
        };
        if let Some(sources) = &self.chat_sources {
            sources
                .persona_memory(chat.workspace_id, chat.created_by, p.id)
                .await
                .map_err(|e| format!("persona memory: {e}"))?;
        }
        Ok(Some((p.name, p.tone, p.custom_instructions)))
    }

    /// The chat's earlier user and assistant messages, oldest first, within
    /// `max_total_chars` (Go `localChatHistory`).
    async fn local_chat_history(
        &self,
        chat_id: Uuid,
        current_turn_id: Uuid,
        max_total_chars: usize,
    ) -> Vec<ChatMessage> {
        if max_total_chars == 0 {
            return Vec::new();
        }
        let rows: Result<Vec<(String, String)>, _> = sqlx::query_as(
            "
		SELECT role, left(body_md, $1::int)::text
		FROM chat_messages
		WHERE session_id = $2
		  AND role IN ('user', 'assistant')
		  AND (run_turn_id IS NULL OR run_turn_id <> $3)
		ORDER BY seq DESC
		LIMIT $4",
        )
        .bind(i32::try_from(max_total_chars).unwrap_or(i32::MAX))
        .bind(chat_id)
        .bind(current_turn_id)
        .bind(LOCAL_HISTORY_MAX_ROWS)
        .fetch_all(&self.pool)
        .await;
        let rows = match rows {
            Ok(rows) => rows,
            Err(err) => {
                tracing::warn!(chat = %chat_id, %err, "local chat history query failed");
                return Vec::new();
            }
        };
        let mut newest_first = Vec::new();
        let mut used = 0usize;
        for (role, body) in rows {
            let mut body = body.trim().to_string();
            if body.is_empty() {
                continue;
            }
            let remaining = max_total_chars.saturating_sub(used);
            if remaining == 0 {
                break;
            }
            if body.chars().count() > remaining {
                if newest_first.is_empty() {
                    body = clip_runes(&body, remaining);
                } else {
                    break;
                }
            }
            used += body.chars().count();
            newest_first.push(ChatMessage {
                role,
                content: body,
                ..ChatMessage::default()
            });
        }
        newest_first.reverse();
        newest_first
    }
}

#[cfg(test)]
#[path = "local_turn_tests.rs"]
mod tests;
