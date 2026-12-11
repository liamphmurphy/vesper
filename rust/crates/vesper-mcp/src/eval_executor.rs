//! Real chat-turn [`CaseExecutor`] for Agent Eval Lab.
//!
//! Runs each non-dry-run case as an isolated, hidden `purpose = 'chat'` turn
//! through Vesper's runner across Claude Code, Codex, Antigravity, and Local
//! harnesses, honors per-run `persona_id` and `code_mode` overrides as well as
//! `case.system_prompt`, waits for the turn to settle, extracts reply text,
//! token usage, and latency, and always cleans up the hidden chat session
//! (including on timeout or cancellation).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_dev::evals::{
    CaseExecutor, ExecRequest, ExecResponse, dry_run_execute, is_dry_run_harness, normalize_harness,
};
use vesper_harness::agentdef::HarnessKind;
use vesper_harness::core::Usage;
use vesper_realtime::hub::{Hub, SseStream};
use vesper_runner::runs::chat::{EvalTurnHandle, EvalTurnInput};
use vesper_runner::runs::{Service as RunsService, TERMINAL};
use vesper_runner::store::{chat as qc, runner as qr, runs as qs};

const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(200);

#[derive(sqlx::FromRow)]
struct EvalChatMessageRow {
    role: String,
    body_md: String,
    run_id: Option<Uuid>,
    run_turn_id: Option<Uuid>,
    usage: Option<Value>,
}

/// Executes Eval Lab cases against real Vesper chat turns (`purpose = 'chat'`).
#[derive(Clone)]
pub struct ChatTurnCaseExecutor {
    pool: PgPool,
    runs: Arc<RunsService>,
    hub: Option<Hub>,
    poll_interval: Duration,
}

impl ChatTurnCaseExecutor {
    pub fn new(pool: PgPool, runs: Arc<RunsService>, hub: Option<Hub>) -> Self {
        Self {
            pool,
            runs,
            hub,
            poll_interval: DEFAULT_POLL_INTERVAL,
        }
    }

    #[must_use]
    pub fn with_poll_interval(mut self, interval: Duration) -> Self {
        if !interval.is_zero() {
            self.poll_interval = interval;
        }
        self
    }

    async fn execute_case(&self, req: ExecRequest) -> Result<ExecResponse, String> {
        let harness = normalize_harness(&req.harness);
        if is_dry_run_harness(&harness) {
            return Ok(dry_run_execute(&req));
        }
        if HarnessKind::from_name(&harness).is_none() {
            return Err(format!("unsupported eval harness {:?}", req.harness));
        }

        let start = Instant::now();
        // Subscribe before queuing so fast turns cannot race past the wakeup.
        let mut stream: Option<SseStream> = self.hub.as_ref().and_then(|h| h.subscribe().ok());

        let title = if req.case.name.trim().is_empty() {
            format!("Eval: {}", req.case.id)
        } else {
            format!("Eval: {}", req.case.name.trim())
        };
        let handle = self
            .runs
            .start_eval_turn(
                req.workspace_id,
                req.user_id,
                EvalTurnInput {
                    title,
                    harness,
                    model: req.model.clone(),
                    effort: req.effort.clone(),
                    persona_id: req.persona_id,
                    code_mode: req.code_mode,
                    system_prompt: req.case.system_prompt.clone(),
                    prompt: req.case.prompt.clone(),
                },
            )
            .await
            .map_err(|e| e.to_string())?;

        // Guarantees the hidden chat is deleted (and any still-running turn
        // cancelled) even if the caller times out and drops this future.
        let mut cleanup = EvalChatCleanupGuard {
            runs: Arc::clone(&self.runs),
            workspace_id: req.workspace_id,
            user_id: req.user_id,
            chat_id: handle.chat_id,
            armed: true,
        };

        let result = self
            .wait_for_turn(&handle, req.workspace_id, start, &mut stream)
            .await;

        cleanup.armed = false;
        if let Err(err) = self
            .runs
            .delete_chat(req.workspace_id, req.user_id, handle.chat_id)
            .await
        {
            tracing::warn!(
                chat_id = %handle.chat_id,
                run_id = %handle.run_id,
                %err,
                "failed to clean up eval chat session"
            );
        }

        result
    }

    async fn wait_for_turn(
        &self,
        handle: &EvalTurnHandle,
        workspace_id: Uuid,
        start: Instant,
        stream: &mut Option<SseStream>,
    ) -> Result<ExecResponse, String> {
        let run_needle = handle.run_id.to_string();
        let chat_needle = handle.chat_id.to_string();

        loop {
            if let Some(outcome) = self.poll_turn_outcome(handle, workspace_id, start).await? {
                return outcome;
            }

            match stream.as_mut() {
                Some(s) => {
                    let sleep = tokio::time::sleep(self.poll_interval);
                    tokio::pin!(sleep);
                    loop {
                        tokio::select! {
                            () = &mut sleep => break,
                            frame = s.next() => match frame {
                                Some(f) => {
                                    if f.contains(&run_needle) || f.contains(&chat_needle) {
                                        break;
                                    }
                                }
                                None => {
                                    *stream = None;
                                    break;
                                }
                            }
                        }
                    }
                }
                None => tokio::time::sleep(self.poll_interval).await,
            }
        }
    }

    async fn poll_turn_outcome(
        &self,
        handle: &EvalTurnHandle,
        workspace_id: Uuid,
        start: Instant,
    ) -> Result<Option<Result<ExecResponse, String>>, String> {
        let turn = qr::get_turn(&self.pool, handle.turn_id)
            .await
            .map_err(|e| format!("read eval turn: {e}"))?;
        let run = qs::get_run(&self.pool, handle.run_id, workspace_id)
            .await
            .map_err(|e| format!("read eval run: {e}"))?;
        let chat = qc::get_chat_session(&self.pool, handle.chat_id, workspace_id)
            .await
            .map_err(|e| format!("read eval chat: {e}"))?;

        let turn_done = turn.as_ref().is_some_and(|t| t.status == "done");
        let run_terminal = run
            .as_ref()
            .is_some_and(|r| TERMINAL.contains(&r.state.as_str()));
        let chat_not_running = chat.as_ref().is_none_or(|c| c.state != "running");

        if !turn_done && !(run_terminal && chat_not_running) {
            return Ok(None);
        }

        let messages: Vec<EvalChatMessageRow> = sqlx::query_as(
            "SELECT role, body_md, run_id, run_turn_id, usage \
             FROM chat_messages \
             WHERE session_id = $1 \
             ORDER BY seq ASC",
        )
        .bind(handle.chat_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("read eval chat messages: {e}"))?;

        let assistant_msg = messages
            .iter()
            .rev()
            .find(|m| m.role == "assistant" && m.run_turn_id == Some(handle.turn_id))
            .or_else(|| {
                messages
                    .iter()
                    .rev()
                    .find(|m| m.role == "assistant" && m.run_id == Some(handle.run_id))
            });

        let system_msg = messages
            .iter()
            .rev()
            .find(|m| m.role == "system" && m.run_turn_id == Some(handle.turn_id))
            .or_else(|| {
                messages
                    .iter()
                    .rev()
                    .find(|m| m.role == "system" && m.run_id == Some(handle.run_id))
            });

        let chat_failed = chat.as_ref().is_some_and(|c| c.state == "failed");
        let run_failed = run
            .as_ref()
            .is_some_and(|r| matches!(r.state.as_str(), "failed" | "cancelled"));
        let non_zero_exit = turn
            .as_ref()
            .and_then(|t| t.exit_code)
            .is_some_and(|code| code != 0);

        if chat_failed || run_failed || non_zero_exit || assistant_msg.is_none() {
            let reason = system_msg
                .map(|m| m.body_md.trim().to_string())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    run.as_ref()
                        .and_then(|r| r.outcome.as_deref())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                })
                .unwrap_or_else(|| {
                    let run_state = run.as_ref().map_or("unknown", |r| r.state.as_str());
                    let exit = turn.as_ref().and_then(|t| t.exit_code);
                    format!("eval chat turn failed (run_state={run_state}, exit_code={exit:?})")
                });
            return Ok(Some(Err(reason)));
        }

        let Some(assistant) = assistant_msg else {
            return Ok(Some(Err("eval turn produced no assistant reply".into())));
        };

        let (input_tokens, output_tokens, cache_read_tokens) = extract_token_metrics(
            turn.as_ref().map(|t| &t.usage),
            assistant.usage.as_ref(),
            run.as_ref(),
        );
        let latency_ms = start.elapsed().as_millis() as i64;

        Ok(Some(Ok(ExecResponse {
            output: assistant.body_md.clone(),
            input_tokens,
            output_tokens,
            cache_read_tokens,
            latency_ms,
            model: handle.model.clone(),
        })))
    }
}

impl CaseExecutor for ChatTurnCaseExecutor {
    fn execute<'a>(
        &'a self,
        req: ExecRequest,
    ) -> Pin<Box<dyn Future<Output = Result<ExecResponse, String>> + Send + 'a>> {
        Box::pin(async move { self.execute_case(req).await })
    }
}

/// Converts harness [`Usage`] (where `input_tokens` includes `cached_tokens`)
/// into Eval Lab's `(uncached_input_tokens, output_tokens, cache_read_tokens)`
/// representation so cost estimation and `cache_hit_rate` never double-count
/// cached prompt tokens.
pub(crate) fn extract_token_metrics(
    turn_usage: Option<&Value>,
    msg_usage: Option<&Value>,
    run: Option<&vesper_runner::store::models::Run>,
) -> (i64, i64, i64) {
    let parsed = turn_usage
        .and_then(|v| serde_json::from_value::<Usage>(v.clone()).ok())
        .filter(|u| u.input_tokens > 0 || u.output_tokens > 0 || u.cached_tokens > 0)
        .or_else(|| {
            msg_usage
                .and_then(|v| serde_json::from_value::<Usage>(v.clone()).ok())
                .filter(|u| u.input_tokens > 0 || u.output_tokens > 0 || u.cached_tokens > 0)
        });

    if let Some(u) = parsed {
        let total_in = u.input_tokens.max(0);
        let cache_read = u.cached_tokens.clamp(0, total_in);
        let uncached_in = (total_in - cache_read).max(0);
        let out_tok = u.output_tokens.max(0);
        return (uncached_in, out_tok, cache_read);
    }

    if let Some(r) = run {
        return (r.input_tokens.max(0), r.output_tokens.max(0), 0);
    }
    (0, 0, 0)
}

struct EvalChatCleanupGuard {
    runs: Arc<RunsService>,
    workspace_id: Uuid,
    user_id: Uuid,
    chat_id: Uuid,
    armed: bool,
}

impl Drop for EvalChatCleanupGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let runs = Arc::clone(&self.runs);
        let ws = self.workspace_id;
        let user = self.user_id;
        let chat_id = self.chat_id;
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                if let Err(err) = runs.delete_chat(ws, user, chat_id).await {
                    tracing::warn!(
                        %chat_id,
                        %err,
                        "best-effort cleanup of cancelled eval chat failed"
                    );
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extract_token_metrics_separates_cached_from_total_input() {
        // Harness Usage reports input_tokens inclusive of cached_tokens.
        let usage = json!({
            "input_tokens": 1000,
            "cached_tokens": 750,
            "output_tokens": 200
        });
        let (in_tok, out_tok, cache_tok) = extract_token_metrics(Some(&usage), None, None);
        assert_eq!(in_tok, 250);
        assert_eq!(out_tok, 200);
        assert_eq!(cache_tok, 750);
    }

    #[test]
    fn extract_token_metrics_clamps_malformed_cache_values() {
        let usage = json!({
            "input_tokens": 300,
            "cached_tokens": 500,
            "output_tokens": 40
        });
        let (in_tok, out_tok, cache_tok) = extract_token_metrics(Some(&usage), None, None);
        assert_eq!(in_tok, 0);
        assert_eq!(out_tok, 40);
        assert_eq!(cache_tok, 300);
    }

    #[test]
    fn extract_token_metrics_falls_back_to_message_usage() {
        let empty = json!({});
        let msg = json!({
            "input_tokens": 420,
            "cached_tokens": 120,
            "output_tokens": 80
        });
        let (in_tok, out_tok, cache_tok) = extract_token_metrics(Some(&empty), Some(&msg), None);
        assert_eq!(in_tok, 300);
        assert_eq!(out_tok, 80);
        assert_eq!(cache_tok, 120);
    }
}
