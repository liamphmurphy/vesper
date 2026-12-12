//! Driving a turn over a bidirectional harness session, and deciding what
//! follows it. Port of `server/internal/runner/runner_session.go`.
//!
//! Differences forced by the Rust session contract: streamed events reach
//! the batch writer over an unbounded channel (session callbacks are
//! synchronous, so they can't wait on Go's bounded one), context-size writes
//! go through a writer task joined before the final write, and once an
//! adapter returns, its stdout is dropped rather than drained (`SessionIo`
//! owns the reader), so a harness still writing gets EPIPE instead of being
//! read to exit.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use regex::Regex;
use serde_json::{Map, Value};
use tokio::io::AsyncBufReadExt;
use tokio::sync::mpsc;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{Resolved, caps_of};
use vesper_harness::core::{Event, Turn, TurnResult, Workspace, track_plans};
use vesper_harness::session::{
    PolicyDecision, PolicyFn, SessionCallbacks, SessionControl, SessionHarness, SessionIo,
    StrCallback,
};

use super::backend::Process;
use super::execution::{Ctx, db, one};
use super::opening::OpeningLine;
use super::process::{ControlFn, DRAIN_TIMEOUT, stream_error};
use super::runner_lifecycle::{
    PURPOSE_LEARNING, PURPOSE_RESEARCH, PURPOSE_WORKFLOW, PendingRunEvent, RunCtx, Runner, redact,
};
use crate::runs::{self, VERB_RUN_CANCELLED, VERB_RUN_COMPLETED, VERB_RUN_FAILED, is_chat_purpose};
use crate::store::{runner as qr, runs as qs};

/// Matches the CLIs' errors for a session id they can't resume.
#[allow(clippy::expect_used)] // a constant pattern
static SESSION_GONE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)no conversation found|no rollout found|(session|conversation)[^\n]{0,60}(not found|expired|invalid|unknown)|(cannot|could not|couldn't|unable to) (resume|find)[^\n]{0,40}(session|thread|conversation)|thread[^\n]{0,20}not found")
        .expect("valid session-gone pattern")
});

/// Whether a CLI error says the session can't be resumed (Go `sessionGone`).
pub fn session_gone(s: &str) -> bool {
    SESSION_GONE.is_match(s)
}

/// Continues a run that ended its turn for a plan-step rollover.
pub const PLAN_ROLLOVER_INPUT: &str = "Continue with the plan.";

/// Resumes a turn that ended without the agent saying what's next.
pub const IDLE_NUDGE: &str = "You ended your turn without calling complete_run, await_human or request_approval. If the work is done, call complete_run. If you need a person, call await_human or request_approval. Otherwise, continue.";

/// Bounds how often a streaming turn writes `runs.context_tokens`.
pub const CONTEXT_WRITE_EVERY: Duration = Duration::from_secs(15);

/// Raw log kept per turn.
const RAW_LOG_LIMIT: usize = 64 << 20;
/// The longest stderr line read (Go's scanner buffer).
const STDERR_MAX_LINE: usize = 4 << 20;

/// Throttles context-size writes (Go `contextWriter`).
pub struct ContextWriter {
    write: Box<dyn Fn(i64) + Send + Sync>,
    state: Mutex<(i64, Option<Instant>)>,
}

impl ContextWriter {
    pub fn new(write: impl Fn(i64) + Send + Sync + 'static) -> ContextWriter {
        ContextWriter {
            write: Box::new(write),
            state: Mutex::new((0, None)),
        }
    }

    /// Writes `n` when it changed and the last write is old enough.
    pub fn observe(&self, n: i64) {
        if n <= 0 {
            return;
        }
        let due = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let due = n != st.0 && st.1.is_none_or(|w| w.elapsed() >= CONTEXT_WRITE_EVERY);
            if due {
                *st = (n, Some(Instant::now()));
            }
            due
        };
        if due {
            (self.write)(n);
        }
    }
}

/// Reports whether `redact` would change `b`.
pub fn contains_secret(b: &[u8], env: &HashMap<String, String>) -> bool {
    env.values()
        .any(|v| v.len() >= 6 && b.windows(v.len()).any(|w| w == v.as_bytes()))
}

/// An event payload with secrets scrubbed, and its JSON. Payloads rarely
/// hold a secret, so the encoding is checked first and reused: each streamed
/// event is encoded once, not twice.
pub fn redact_payload(
    p: Map<String, Value>,
    env: &HashMap<String, String>,
) -> (Map<String, Value>, Vec<u8>) {
    let b = serde_json::to_vec(&p).unwrap_or_default();
    if !contains_secret(&b, env) {
        return (p, b);
    }
    let text = redact(&String::from_utf8_lossy(&b), env);
    let out: Map<String, Value> = serde_json::from_str(&text).unwrap_or_default();
    let b = serde_json::to_vec(&out).unwrap_or_default();
    (out, b)
}

/// What `run_session` produced (Go's `harness.Result, []byte, int, error`).
#[derive(Debug, Default)]
pub struct SessionOutcome {
    pub res: TurnResult,
    pub raw: Vec<u8>,
    pub code: i32,
    pub err: Option<String>,
}

fn append_raw(raw: &Mutex<Vec<u8>>, prefix: &[u8], b: &[u8]) {
    let mut raw = raw.lock().unwrap_or_else(|e| e.into_inner());
    if raw.len() < RAW_LOG_LIMIT {
        raw.extend_from_slice(prefix);
        raw.extend_from_slice(b);
        raw.push(b'\n');
    }
}

/// Reads stderr into the raw log, line by line.
async fn read_stderr(
    rd: Option<super::backend::ProcessReader>,
    raw: Arc<Mutex<Vec<u8>>>,
    report: impl Fn(String),
) {
    let Some(rd) = rd else { return };
    let mut rd = tokio::io::BufReader::new(rd);
    let mut line = Vec::new();
    loop {
        line.clear();
        match rd.read_until(b'\n', &mut line).await {
            Ok(0) => return,
            Ok(_) => {
                if line.last() == Some(&b'\n') {
                    line.pop();
                }
                if line.len() > STDERR_MAX_LINE {
                    report(stream_error("stderr", "bufio.Scanner: token too long"));
                    let _ = tokio::io::copy(&mut rd, &mut tokio::io::sink()).await;
                    return;
                }
                append_raw(&raw, b"[stderr] ", &line);
            }
            Err(e) => {
                report(stream_error("stderr", &e.to_string()));
                let _ = tokio::io::copy(&mut rd, &mut tokio::io::sink()).await;
                return;
            }
        }
    }
}

impl Runner {
    /// Drives one turn over the harness's bidirectional stdio protocol:
    /// enforces tool policy in-process, streams redacted events and context
    /// sizes, supervises pause/cancel/runtime limits, and drains the streams
    /// on exit.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_session(
        self: &Arc<Self>,
        ctx: &Ctx,
        c: &RunCtx,
        sh: &dyn SessionHarness,
        proc: Arc<dyn Process>,
        ws: &Workspace,
        turn: &Turn,
        env: &HashMap<String, String>,
        remaining: Duration,
        check: Option<PolicyFn>,
        on_session: Option<StrCallback>,
        on_text_delta: Option<StrCallback>,
        record_context: bool,
    ) -> SessionOutcome {
        let read_ctx = ctx.child();
        let tools = read_ctx.cancel.child_token();
        let raw = Arc::new(Mutex::new(Vec::<u8>::new()));
        let errors = Arc::new(Mutex::new(Vec::<String>::new()));
        let (err_tx, err_rx) = mpsc::channel::<String>(3);
        let report = {
            let errors = Arc::clone(&errors);
            move |e: String| {
                errors
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(e.clone());
                let _ = err_tx.try_send(e);
            }
        };
        let control: Arc<Mutex<Option<Arc<dyn SessionControl>>>> = Arc::new(Mutex::new(None));
        let opening = Arc::new(Mutex::new(OpeningLine::default()));

        // Mid-turn context sizes are written in order by one task, joined
        // before the turn's final value is written.
        let (ctx_tx, mut ctx_rx) = mpsc::unbounded_channel::<i64>();
        let context_task = {
            let r = Arc::clone(self);
            let run_id = c.run.id;
            let wctx = read_ctx.clone();
            tokio::spawn(async move {
                while let Some(n) = ctx_rx.recv().await {
                    r.write_context_tokens(&wctx, run_id, n).await;
                }
            })
        };
        let cw = Arc::new(ContextWriter::new(move |n| {
            let _ = ctx_tx.send(n);
        }));

        let stderr_task = tokio::spawn(read_stderr(
            proc.take_stderr(),
            Arc::clone(&raw),
            report.clone(),
        ));

        // Streamed events go to Postgres in batches.
        let (ev_tx, ev_rx) = mpsc::unbounded_channel::<PendingRunEvent>();
        let flusher = {
            let r = Arc::clone(self);
            let fctx = read_ctx.clone();
            let run_id = c.run.id;
            tokio::spawn(async move { r.flush_run_events(&fctx, run_id, ev_rx).await })
        };

        let on_event = {
            let r = Arc::clone(self);
            let c = c.clone();
            let env = env.clone();
            let opening = Arc::clone(&opening);
            track_plans(Arc::new(move |e: Event| {
                let typ = e.kind.as_str();
                let (payload, b) = redact_payload(e.payload, &env);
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
        let callbacks = SessionCallbacks {
            on_event: Some(on_event),
            on_text_delta,
            on_session,
            on_context_tokens: Some({
                let cw = Arc::clone(&cw);
                Arc::new(move |n| {
                    if record_context {
                        cw.observe(n);
                    }
                })
            }),
            on_raw: Some({
                let raw = Arc::clone(&raw);
                Arc::new(move |line: &[u8]| append_raw(&raw, b"", line))
            }),
            on_control: Some({
                let control = Arc::clone(&control);
                Arc::new(move |sc| {
                    *control.lock().unwrap_or_else(|p| p.into_inner()) = Some(sc);
                })
            }),
            check_tool: Some({
                let tools = tools.clone();
                Arc::new(move |tool, input| {
                    let tools = tools.clone();
                    let check = check.clone();
                    Box::pin(async move {
                        let Some(check) = check else {
                            return PolicyDecision::Deny("Vesper tool policy unavailable".into());
                        };
                        tokio::select! {
                            d = check(tool, input) => d,
                            () = tools.cancelled() => PolicyDecision::Deny("Vesper tool policy check failed".into()),
                        }
                    })
                })
            }),
        };
        drop(cw);

        let control_fn: ControlFn = {
            let control = Arc::clone(&control);
            Arc::new(move || control.lock().unwrap_or_else(|p| p.into_inner()).clone())
        };
        let sup = self.supervise(
            ctx,
            c,
            Arc::clone(&proc),
            remaining,
            Some(err_rx),
            Some(control_fn),
        );

        let io = SessionIo {
            stdin: match proc.take_stdin() {
                Some(w) => w,
                None => Box::new(tokio::io::sink()),
            },
            stdout: match proc.take_stdout() {
                Some(r) => r,
                None => Box::new(tokio::io::empty()),
            },
        };
        // Boxed so it can be dropped once done: its callbacks hold the event
        // and context channels the writer tasks wait on.
        let mut session =
            Box::pin(sh.run_session(read_ctx.cancel.clone(), io, ws, turn, callbacks));
        let wait = proc.wait();
        tokio::pin!(wait);
        let mut session_res = None;
        let waited = tokio::select! {
            w = &mut wait => w,
            r = &mut session => {
                session_res = Some(r);
                wait.await
            }
        };
        tools.cancel();
        // Drain: the session and stderr get DRAIN_TIMEOUT after exit, then
        // the reads are cut off.
        let stderr_abort = stderr_task.abort_handle();
        let drained = tokio::time::timeout(DRAIN_TIMEOUT, async {
            if session_res.is_none() {
                session_res = Some((&mut session).await);
            }
            let _ = stderr_task.await;
        })
        .await;
        let mut drain_err = None;
        if drained.is_err() {
            drain_err = Some("process output did not close after exit".to_string());
            read_ctx.cancel.cancel();
            let _ = proc.kill();
            proc.close();
            stderr_abort.abort();
            if session_res.is_none() {
                session_res = Some(session.as_mut().await);
            }
        }
        proc.close();
        let mut res = TurnResult::default();
        match session_res {
            Some(Ok(r)) => res = r,
            Some(Err(e)) => report(stream_error("stdout", &e.to_string())),
            None => {}
        }
        // Every event was sent before the session returned; dropping it
        // closes the channels so the writers finish.
        drop(session);
        let _ = flusher.await;
        let _ = context_task.await;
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
        let (code, wait_err) = match waited {
            Ok(code) => (code, None),
            Err(e) => (-1, Some(e.to_string())),
        };
        let mut errs: Vec<String> = wait_err.into_iter().chain(drain_err).collect();
        errs.extend(errors.lock().unwrap_or_else(|p| p.into_inner()).drain(..));
        res.opening = opening
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .line
            .clone();
        if record_context {
            // At turn end, the final value. A turn that never reached a
            // request (a rejected resume, an early crash) keeps the last
            // known size.
            let n = res.usage.context_tokens;
            if n > 0 || !caps_of(&c.spec.harness).reports_context_tokens {
                self.write_context_tokens(&ctx.without_cancel(), c.run.id, n)
                    .await;
            }
        }
        let raw = std::mem::take(&mut *raw.lock().unwrap_or_else(|p| p.into_inner()));
        SessionOutcome {
            res,
            raw,
            code,
            err: if errs.is_empty() {
                None
            } else {
                Some(errs.join("\n"))
            },
        }
    }

    async fn write_context_tokens(&self, ctx: &Ctx, run_id: Uuid, n: i64) {
        let r =
            super::execution::control(ctx, qr::set_run_context_tokens(&self.pool, run_id, n)).await;
        if let Err(err) = r {
            tracing::warn!(run = %run_id, %err, "record context tokens");
        }
    }

    /// Keeps a turn's raw output in the log bucket, when there is one.
    pub async fn save_log(&self, run_id: Uuid, seq: i32, raw: Vec<u8>) -> Option<String> {
        let blobs = self.blobs.as_ref()?;
        if raw.is_empty() {
            return None;
        }
        let key = format!("runs/{run_id}/turn-{seq:03}.jsonl");
        match blobs
            .put(&self.cfg.log_bucket, &key, raw, "application/x-ndjson")
            .await
        {
            Ok(()) => Some(key),
            Err(err) => {
                tracing::warn!(run = %run_id, %err, "save raw log");
                None
            }
        }
    }

    /// Decides what follows a turn (§6.4):
    /// - completed, failed or cancelled: the workspace goes;
    /// - waiting or paused: nothing until a person acts (that queues a turn);
    /// - still running: the harness failed, or the agent stopped without
    ///   saying what's next. That gets one nudge, then a person.
    pub async fn after_turn(
        &self,
        ctx: &Ctx,
        run_id: Uuid,
        res: &TurnResult,
        limit_msg: &str,
        code: i32,
        wait_err: Option<&str>,
    ) {
        let mut c = match self.load(run_id).await {
            Ok(c) => c,
            Err(err) => {
                tracing::error!(run = %run_id, %err, "load run");
                return;
            }
        };
        if !res.usage_limited && c.run.hold_started_at.is_some() {
            if let Err(err) = qr::clear_run_hold(&self.pool, run_id).await {
                tracing::warn!(run = %run_id, %err, "clear run hold");
            }
            c.run.hold_started_at = None;
            c.run.hold_attempts = 0;
        }
        match c.run.state.as_str() {
            "completed" | "failed" | "cancelled" => {
                if c.run.state == "completed" {
                    self.cleanup(ctx, run_id).await; // failed and cancelled runs keep their checkout
                }
                return;
            }
            "waiting" | "paused" => {
                let _ = qr::set_idle_turns(&self.pool, run_id, 0).await;
                return;
            }
            "running" => {}
            _ => return,
        }
        match qr::has_pending_turn(&self.pool, run_id).await {
            Ok(false) => {}
            _ => return, // a person already resumed it (a reply arrived mid-turn)
        }
        if res.usage_limited && !c.spec.fallbacks.is_empty() {
            match self.fallback(ctx, &c, res).await {
                Err(err) => {
                    let msg = format!("Could not switch to fallback: {err}");
                    self.end(ctx, &c, "failed", &msg, VERB_RUN_FAILED).await;
                    return;
                }
                Ok(true) => return,
                Ok(false) => {}
            }
        }
        if res.usage_limited {
            self.hold(ctx, &c, limit_msg).await;
            return;
        }
        if wait_err.is_some() || code != 0 || res.is_error {
            let mut msg = res.error.clone();
            if msg.is_empty()
                && let Some(e) = wait_err
            {
                msg = e.to_string();
            }
            if msg.is_empty() {
                msg = format!("the harness exited with code {code}");
            }
            self.end(
                ctx,
                &c,
                "failed",
                &format!("Harness error: {msg}"),
                VERB_RUN_FAILED,
            )
            .await;
            return;
        }
        // A researcher reports through its tool, so a clean exit is the end
        // of it. So do a course's run (the course checks what arrived) and a
        // workflow step (the engine checks that it did).
        let finished = match c.run.purpose.as_str() {
            PURPOSE_RESEARCH => Some("Research finished."),
            PURPOSE_LEARNING => Some("Course step finished."),
            PURPOSE_WORKFLOW => Some("Workflow step finished."),
            _ => None,
        };
        if let Some(outcome) = finished {
            self.end(ctx, &c, "completed", outcome, VERB_RUN_COMPLETED)
                .await;
            return;
        }
        // It ended its turn because update_step asked it to: continue in a
        // fresh session (take_plan_step_rollover). That isn't an idle stop.
        if c.run.rollover_requested {
            if let Err(err) =
                one(qs::start_turn(&self.pool, run_id, "resume", PLAN_ROLLOVER_INPUT, None).await)
            {
                tracing::error!(run = %run_id, %err, "rollover turn");
            }
            return;
        }
        if c.run.idle_turns < 1 {
            let nudged = async {
                let mut tx = self.pool.begin().await.map_err(db)?;
                qr::set_idle_turns(&mut *tx, run_id, c.run.idle_turns + 1)
                    .await
                    .map_err(db)?;
                one(qs::start_turn(&mut *tx, run_id, "resume", IDLE_NUDGE, None).await)?;
                tx.commit().await.map_err(db)
            };
            if let Err(err) = nudged.await {
                tracing::error!(run = %run_id, %err, "nudge");
            }
            return;
        }
        // Second idle turn: hand it to a person.
        let handed = async {
            let mut tx = self.pool.begin().await.map_err(db)?;
            one(qs::set_run_state(&mut *tx, run_id, "waiting", Some("human_reply"), None).await)?;
            qr::set_idle_turns(&mut *tx, run_id, 0).await.map_err(db)?;
            runs::recompute_agent_status(&mut tx, c.agent.id)
                .await
                .map_err(db)?;
            tx.commit().await.map_err(db)
        };
        if let Err(err) = handed.await {
            tracing::error!(run = %run_id, %err, "hand to person");
        }
    }

    /// Refuses specs the runner can't execute, before any credential or
    /// workspace is touched.
    pub fn check_spec(&self, spec: &Resolved) -> Result<(), AppError> {
        spec.validate()
            .map_err(|e| AppError::internal(format!("Invalid run definition: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_gone_matches_the_clis_errors() {
        for s in [
            "No conversation found with session ID: abc",
            "Error: no rollout found for thread",
            "session abc not found",
            "conversation \"a0b1b104-c2d3-4eb3-99e0-12c1bf624872\" not found",
            "could not resume the session",
            "unable to find conversation",
            "thread abc not found",
        ] {
            assert!(session_gone(s), "{s}");
        }
        assert!(!session_gone("rate limited"));
    }

    #[test]
    fn redact_payload_scrubs_only_when_needed() {
        let env = HashMap::from([("K".to_string(), "secret-value".to_string())]);
        let mut p = Map::new();
        p.insert("text".into(), serde_json::json!("hello"));
        let (out, b) = redact_payload(p.clone(), &env);
        assert_eq!(out, p);
        assert_eq!(b, br#"{"text":"hello"}"#);
        p.insert("text".into(), serde_json::json!("token secret-value here"));
        let (out, _) = redact_payload(p, &env);
        assert_eq!(out["text"], "token [redacted] here");
    }

    // Port of context_tokens_test.go.
    #[test]
    fn context_writer_throttles_writes() {
        let writes = Arc::new(Mutex::new(Vec::new()));
        let w = {
            let writes = Arc::clone(&writes);
            ContextWriter::new(move |n| writes.lock().unwrap().push(n))
        };
        w.observe(0);
        w.observe(100);
        w.observe(100);
        w.observe(200); // within CONTEXT_WRITE_EVERY of the last write
        assert_eq!(*writes.lock().unwrap(), vec![100]);
        w.state.lock().unwrap().1 = Some(Instant::now() - CONTEXT_WRITE_EVERY);
        w.observe(200);
        assert_eq!(*writes.lock().unwrap(), vec![100, 200]);
    }
}
