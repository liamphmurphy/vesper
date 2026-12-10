//! Parked persistent harness sessions: a chat's initialized stdio harness
//! process kept alive between back-to-back turns (e.g. Live Voice), so a
//! follow-up message skips CLI boot, the MCP handshake and session resume.
//! Port of `server/internal/runner/warm_session.go`.
//!
//! Differences forced by Rust:
//! - Go's fire-and-forget `go ws.close()` calls run on the pool's tracked
//!   background tasks, which [`WarmSessionPool::close_all`] joins on
//!   shutdown, and the idle timer is a task its session aborts on close.
//! - A [`WarmSession`]'s harness session sits behind an async mutex (its
//!   `run_turn` takes `&mut self`); `alive` reads it only when no turn holds
//!   it, and a held session counts as not alive.
//! - The session owns the process's stdout (`SessionIo`), so closing doesn't
//!   drain it as Go does: it waits for the process to exit instead.
//! - Token revocation is an async callback ([`RevokeFn`]).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::Map;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncReadExt};
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinSet};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_harness::agentdef::{HARNESS_ANTIGRAVITY, OPTION_IMAGE_GENERATION, Resolved, caps_of};
use vesper_harness::core::{Event, Harness, Turn, TurnResult, track_plans, usage_limit};
use vesper_harness::session::{
    PersistentSession, PolicyDecision, PolicyFn, SessionCallbacks, SessionControl, StrCallback,
};

use super::backend::{Process, ProcessReader};
use super::execution::Ctx;
use super::opening::OpeningLine;
use super::process::{CONTROL_TIMEOUT, ControlFn};
use super::runner_lifecycle::{PendingRunEvent, RunCtx, Runner, redact};
use super::runner_session::{ContextWriter, SessionOutcome, redact_payload, session_gone};
use crate::agents::tokens::revoke_token;
use crate::runs::{VERB_RUN_CANCELLED, is_chat_purpose};
use crate::store::models::RunTurn;

/// Keeps a chat's initialized stdio harness process alive across
/// back-to-back turns (Go `DefaultWarmSessionTTL`).
pub const DEFAULT_WARM_SESSION_TTL: Duration = Duration::from_secs(3 * 60);

/// Stderr kept per session (1 MiB).
const STDERR_TAIL_LIMIT: usize = 1 << 20;
/// The longest stderr line read (Go's scanner buffer).
const STDERR_MAX_LINE: usize = 4 << 20;
/// Raw log kept per turn.
const RAW_LOG_LIMIT: usize = 64 << 20;

/// Revokes a parked session's turn token once it closes (Go's `onRevoke`).
pub type RevokeFn = Arc<dyn Fn(Uuid, Uuid) -> BoxFuture<'static, ()> + Send + Sync>;

/// Reads a process's stderr from the moment it starts, keeping up to 1 MiB
/// of it as `[stderr] ` lines (Go `stderrTail`). It has to start with the
/// process: in a microVM, stdout and stderr share one unbuffered stream, so a
/// harness that writes to stderr while only stdout is read (say, before it
/// answers `initialize`) blocks both, and the answer never arrives.
pub struct StderrTail {
    buf: Mutex<Vec<u8>>,
    done: CancellationToken,
    task: Mutex<Option<AbortHandle>>,
}

/// Starts reading `proc`'s stderr (Go `drainStderr`). The reader ends when
/// stderr closes; [`StderrTail::wait`] aborts it if that takes too long.
pub fn drain_stderr(proc: &dyn Process) -> Arc<StderrTail> {
    let s = Arc::new(StderrTail {
        buf: Mutex::new(Vec::new()),
        done: CancellationToken::new(),
        task: Mutex::new(None),
    });
    let rd = proc.take_stderr();
    let reader = Arc::clone(&s);
    let handle = tokio::spawn(async move {
        read_tail(rd, &reader).await;
        reader.done.cancel();
    });
    *s.task.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle.abort_handle());
    s
}

async fn read_tail(rd: Option<ProcessReader>, s: &StderrTail) {
    let Some(rd) = rd else { return };
    let mut rd = tokio::io::BufReader::new(rd);
    let mut line = Vec::new();
    loop {
        line.clear();
        // Read at most one byte past the cap (plus the newline), like Go's
        // scanner with a 4 MiB buffer, so a line with no newline can't grow
        // without bound.
        let cap = u64::try_from(STDERR_MAX_LINE + 2).unwrap_or(u64::MAX);
        match (&mut rd).take(cap).read_until(b'\n', &mut line).await {
            Ok(0) => return,
            Ok(_) => {
                if line.last() == Some(&b'\n') {
                    line.pop();
                }
                if line.len() > STDERR_MAX_LINE {
                    break; // Go's scanner stops; the rest is discarded
                }
                let mut buf = s.buf.lock().unwrap_or_else(|e| e.into_inner());
                if buf.len() < STDERR_TAIL_LIMIT {
                    buf.extend_from_slice(b"[stderr] ");
                    buf.extend_from_slice(&line);
                    buf.push(b'\n');
                }
            }
            Err(_) => break,
        }
    }
    let _ = tokio::io::copy(&mut rd, &mut tokio::io::sink()).await;
}

impl StderrTail {
    pub fn reset(&self) {
        self.buf.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// What was read since the last take or reset.
    pub fn take(&self) -> Vec<u8> {
        std::mem::take(&mut *self.buf.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Waits up to `d` for stderr to close, so `take` has everything once
    /// the process has exited. A reader still running after that is stopped.
    pub async fn wait(&self, d: Duration) {
        let _ = tokio::time::timeout(d, self.done.cancelled()).await;
        if let Some(h) = self.task.lock().unwrap_or_else(|e| e.into_inner()).take() {
            h.abort();
        }
    }
}

/// The chat's failure message for a harness that exited before its session
/// opened: the last lines it wrote to stderr (Go `harnessStartFailure`). It
/// is "" when there are none, or when they report a usage limit or a session
/// that can't be resumed, which the turn's normal stderr checks handle.
pub fn harness_start_failure(name: &str, stderr: &[u8], env: &HashMap<String, String>) -> String {
    let text = String::from_utf8_lossy(stderr);
    let mut lines = Vec::new();
    for line in text.split('\n') {
        let mut line = line.strip_prefix("[stderr] ").unwrap_or(line).trim();
        if let Some(i) = line.rfind('\r') {
            line = line[i + 1..].trim();
        }
        if line.is_empty() {
            continue;
        }
        if usage_limit(line) || session_gone(line) {
            return String::new();
        }
        lines.push(line);
    }
    if lines.is_empty() {
        return String::new();
    }
    let start = lines.len().saturating_sub(3);
    let mut msg = redact(&lines[start..].join("; "), env);
    let n = msg.chars().count();
    if n > 600 {
        msg = format!("…{}", msg.chars().skip(n - 600).collect::<String>());
    }
    format!("{name} stopped before it was ready: {msg}")
}

/// The last `n` bytes of `b`, for logging (Go `tailString`).
pub fn tail_string(b: &[u8], n: usize) -> String {
    let start = b.len().saturating_sub(n);
    String::from_utf8_lossy(&b[start..]).into_owned()
}

/// A parked (or running) persistent harness process (Go `warmSession`).
pub struct WarmSession {
    pub run_id: Uuid,
    pub fingerprint: String,
    pub proc: Arc<dyn Process>,
    proc_cancel: Option<CancellationToken>,
    sess: tokio::sync::Mutex<Box<dyn PersistentSession>>,
    agent_id: Uuid,
    token_id: Uuid,
    sensitive: HashMap<String, String>,
    on_revoke: Option<RevokeFn>,
    stderr: Arc<StderrTail>,
    idle_timer: Mutex<Option<AbortHandle>>,
    closed: tokio::sync::OnceCell<()>,
}

impl WarmSession {
    /// Go `newWarmSession`; a `None` stderr starts reading it now.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        run_id: Uuid,
        fingerprint: String,
        proc: Arc<dyn Process>,
        proc_cancel: Option<CancellationToken>,
        sess: Box<dyn PersistentSession>,
        stderr: Option<Arc<StderrTail>>,
        agent_id: Uuid,
        token_id: Uuid,
        sensitive: HashMap<String, String>,
        on_revoke: Option<RevokeFn>,
    ) -> Arc<WarmSession> {
        let stderr = stderr.unwrap_or_else(|| drain_stderr(proc.as_ref()));
        Arc::new(WarmSession {
            run_id,
            fingerprint,
            proc,
            proc_cancel,
            sess: tokio::sync::Mutex::new(sess),
            agent_id,
            token_id,
            sensitive,
            on_revoke,
            stderr,
            idle_timer: Mutex::new(None),
            closed: tokio::sync::OnceCell::new(),
        })
    }

    /// Whether the session's stdio is still usable. A session a turn is
    /// using right now isn't reusable, so it reads as not alive.
    pub fn alive(&self) -> bool {
        self.sess.try_lock().is_ok_and(|s| s.alive())
    }

    fn stop_timer(&self) {
        if let Some(h) = self
            .idle_timer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            h.abort();
        }
    }

    /// Closes the session and its process and revokes its token, once.
    pub async fn close(&self) {
        self.closed
            .get_or_init(|| async {
                self.stop_timer();
                let _ = self.sess.lock().await.close().await;
                let exited = tokio::time::timeout(Duration::from_secs(2), self.proc.wait()).await;
                if exited.is_err() {
                    let _ = self.proc.kill();
                    if let Some(c) = &self.proc_cancel {
                        c.cancel();
                    }
                    let _ = tokio::time::timeout(Duration::from_secs(2), self.proc.wait()).await;
                }
                self.stderr.wait(Duration::from_secs(1)).await;
                self.proc.close();
                if let Some(c) = &self.proc_cancel {
                    c.cancel();
                }
                if let Some(f) = &self.on_revoke
                    && !self.token_id.is_nil()
                {
                    f(self.agent_id, self.token_id).await;
                }
            })
            .await;
    }
}

/// Parked warm sessions by run (Go `warmSessionPool`).
#[derive(Default)]
pub struct WarmSessionPool {
    sessions: Mutex<HashMap<Uuid, Arc<WarmSession>>>,
    /// Closes and idle timers running in the background, joined by
    /// `close_all`.
    background: Mutex<JoinSet<()>>,
}

impl WarmSessionPool {
    fn spawn(&self, f: impl std::future::Future<Output = ()> + Send + 'static) {
        let mut set = self.background.lock().unwrap_or_else(|e| e.into_inner());
        // Reap what already finished so the set doesn't grow.
        while set.try_join_next().is_some() {}
        set.spawn(f);
    }

    fn close_later(&self, ws: Arc<WarmSession>) {
        self.spawn(async move { ws.close().await });
    }

    /// Takes the run's parked session when it matches `fingerprint` and is
    /// still alive; any other parked session for the run is closed.
    pub fn take(&self, run_id: Uuid, fingerprint: &str) -> Option<Arc<WarmSession>> {
        let ws = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&run_id)?;
        ws.stop_timer();
        if ws.fingerprint == fingerprint && ws.alive() {
            return Some(ws);
        }
        self.close_later(ws);
        None
    }

    /// Parks `ws` for `ttl`; it closes once idle that long. A dead session
    /// or a zero TTL closes it instead.
    pub fn put(self: &Arc<Self>, ws: Arc<WarmSession>, ttl: Duration) {
        if ttl.is_zero() || !ws.alive() {
            self.close_later(ws);
            return;
        }
        let prev = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(ws.run_id, Arc::clone(&ws));
        if let Some(prev) = prev
            && !Arc::ptr_eq(&prev, &ws)
        {
            self.close_later(prev);
        }
        let pool: Weak<WarmSessionPool> = Arc::downgrade(self);
        let target = Arc::downgrade(&ws);
        let run_id = ws.run_id;
        let mut set = self.background.lock().unwrap_or_else(|e| e.into_inner());
        while set.try_join_next().is_some() {}
        let timer = set.spawn(async move {
            tokio::time::sleep(ttl).await;
            let (Some(pool), Some(target)) = (pool.upgrade(), target.upgrade()) else {
                return;
            };
            // Fired: closing mustn't abort this task.
            target
                .idle_timer
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            pool.evict_if(run_id, &target).await;
        });
        drop(set);
        *ws.idle_timer.lock().unwrap_or_else(|e| e.into_inner()) = Some(timer);
    }

    async fn evict_if(&self, run_id: Uuid, target: &Arc<WarmSession>) {
        let ws = {
            let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            match sessions.get(&run_id) {
                Some(ws) if Arc::ptr_eq(ws, target) => sessions.remove(&run_id),
                _ => None,
            }
        };
        if let Some(ws) = ws {
            ws.close().await;
        }
    }

    /// Closes the run's parked session, if any.
    pub async fn evict(&self, run_id: Uuid) {
        let ws = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&run_id);
        if let Some(ws) = ws {
            ws.close().await;
        }
    }

    /// Closes every parked session, then waits for background closes.
    pub async fn close_all(&self) {
        let all: Vec<Arc<WarmSession>> = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .map(|(_, ws)| ws)
            .collect();
        futures_util::future::join_all(all.iter().map(|ws| ws.close())).await;
        let mut set =
            std::mem::take(&mut *self.background.lock().unwrap_or_else(|e| e.into_inner()));
        while set.join_next().await.is_some() {}
    }

    /// Parked sessions (tests).
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }
}

/// Whether a turn may run on (and park) a warm session (Go
/// `warmSessionEligible`).
pub fn warm_session_eligible(
    r: &Runner,
    c: &RunCtx,
    h: &dyn Harness,
    spec: &Resolved,
    handoff: &str,
    turn: &RunTurn,
) -> bool {
    if r.cfg.warm_session_ttl.is_zero()
        || !is_chat_purpose(&c.run.purpose)
        || !handoff.is_empty()
        || turn.trigger == "delegation"
    {
        return false;
    }
    if !h.capabilities().persistent_sessions || h.as_persistent().is_none() {
        return false;
    }
    if c.chat_repo_at_start
        .as_deref()
        .is_some_and(|r| !r.is_empty())
    {
        return false;
    }
    if spec.harness == HARNESS_ANTIGRAVITY && spec.option(OPTION_IMAGE_GENERATION) == "true" {
        return false;
    }
    true
}

/// Identifies what a warm process was started with, so a turn reuses it only
/// when nothing it was booted with changed (Go `warmSessionFingerprint`).
pub fn warm_session_fingerprint(
    spec: &Resolved,
    dir: &str,
    section: &[u8],
    files: &HashMap<String, Vec<u8>>,
    env: &HashMap<String, String>,
) -> String {
    let mut h = Sha256::new();
    fn write(h: &mut Sha256, parts: &[&str]) {
        for p in parts {
            h.update(p.as_bytes());
            h.update([0u8]);
        }
    }
    write(&mut h, &[&spec.harness, &spec.model, dir]);
    h.update(section);
    h.update([0u8]);

    let mut opt_keys: Vec<&String> = spec.harness_options.keys().collect();
    opt_keys.sort();
    for k in opt_keys {
        write(&mut h, &["opt", k, spec.option(k)]);
    }

    let mut skills: Vec<_> = spec.skills.iter().collect();
    skills.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.body.cmp(&b.body)));
    for s in skills {
        write(&mut h, &["skill", &s.name, &s.description, &s.body]);
    }

    let mut sorted_files: Vec<(&String, &Vec<u8>)> = files.iter().collect();
    sorted_files.sort_by(|a, b| a.0.cmp(b.0));
    for (k, body) in sorted_files {
        write(&mut h, &["file", k]);
        h.update(body);
        h.update([0u8]);
    }

    let mut sorted_env: Vec<(&String, &String)> = env.iter().collect();
    sorted_env.sort_by(|a, b| a.0.cmp(b.0));
    for (k, v) in sorted_env {
        write(&mut h, &["env", k, v]);
    }
    hex::encode(h.finalize())
}

fn append_raw(raw: &Mutex<Vec<u8>>, b: &[u8]) {
    let mut raw = raw.lock().unwrap_or_else(|e| e.into_inner());
    if raw.len() < RAW_LOG_LIMIT {
        raw.extend_from_slice(b);
        raw.push(b'\n');
    }
}

impl Runner {
    /// Shuts down every parked warm harness process and revokes its token
    /// (Go `CloseWarmSessions`).
    pub async fn close_warm_sessions(&self) {
        self.warm_sessions.close_all().await;
    }

    /// Revokes a parked session's turn token with Go's control timeout (Go
    /// `revokeToken`).
    pub fn revoke_token_fn(&self) -> RevokeFn {
        let pool = self.pool.clone();
        Arc::new(move |agent_id, token_id| {
            let pool = pool.clone();
            Box::pin(async move {
                if token_id.is_nil() {
                    return;
                }
                let _ = tokio::time::timeout(CONTROL_TIMEOUT, async {
                    let mut conn = pool.acquire().await.ok()?;
                    revoke_token(&mut conn, agent_id, token_id).await.ok()
                })
                .await;
            })
        })
    }

    /// Runs one turn on an already-open persistent session (Go
    /// `runWarmTurn`). The `bool` reports whether any output or activity
    /// arrived, so a parked session that died between turns can be retried
    /// cold.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_warm_turn(
        self: &Arc<Self>,
        ctx: &Ctx,
        c: &RunCtx,
        ws: &WarmSession,
        turn: &Turn,
        remaining: Duration,
        check: Option<PolicyFn>,
        on_session: Option<StrCallback>,
        on_text_delta: Option<StrCallback>,
        record_context: bool,
    ) -> (SessionOutcome, bool) {
        ws.stderr.reset();
        let read_ctx = ctx.child();
        let tools = read_ctx.cancel.child_token();
        let raw = Arc::new(Mutex::new(Vec::<u8>::new()));
        let control: Arc<Mutex<Option<Arc<dyn SessionControl>>>> = Arc::new(Mutex::new(None));
        let activity = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let opening = Arc::new(Mutex::new(OpeningLine::default()));
        let saw = |a: &std::sync::atomic::AtomicBool| {
            a.store(true, std::sync::atomic::Ordering::SeqCst);
        };

        // Mid-turn context sizes are written in order by one task, joined
        // before the turn's final value is written.
        let (ctx_tx, mut ctx_rx) = mpsc::unbounded_channel::<i64>();
        let context_task = {
            let r = Arc::clone(self);
            let run_id = c.run.id;
            let wctx = read_ctx.clone();
            tokio::spawn(async move {
                while let Some(n) = ctx_rx.recv().await {
                    r.write_warm_context_tokens(&wctx, run_id, n).await;
                }
            })
        };
        let cw = Arc::new(ContextWriter::new(move |n| {
            let _ = ctx_tx.send(n);
        }));

        let (ev_tx, ev_rx) = mpsc::unbounded_channel::<PendingRunEvent>();
        let flusher = {
            let r = Arc::clone(self);
            let fctx = read_ctx.clone();
            let run_id = c.run.id;
            tokio::spawn(async move { r.flush_run_events(&fctx, run_id, ev_rx).await })
        };

        let control_fn: ControlFn = {
            let control = Arc::clone(&control);
            Arc::new(move || control.lock().unwrap_or_else(|p| p.into_inner()).clone())
        };
        // Go hands the supervisor a stream-error channel nothing writes to.
        let sup = self.supervise(
            ctx,
            c,
            Arc::clone(&ws.proc),
            remaining,
            None,
            Some(control_fn),
        );

        let on_event = {
            let r = Arc::clone(self);
            let c = c.clone();
            let env = ws.sensitive.clone();
            let opening = Arc::clone(&opening);
            let activity = Arc::clone(&activity);
            track_plans(Arc::new(move |e: Event| {
                saw(&activity);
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
            on_text_delta: Some({
                let activity = Arc::clone(&activity);
                Arc::new(move |delta: &str| {
                    saw(&activity);
                    if let Some(f) = &on_text_delta {
                        f(delta);
                    }
                })
            }),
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
                let activity = Arc::clone(&activity);
                Arc::new(move |line: &[u8]| {
                    saw(&activity);
                    append_raw(&raw, line);
                })
            }),
            on_control: Some({
                let control = Arc::clone(&control);
                Arc::new(move |sc| {
                    *control.lock().unwrap_or_else(|p| p.into_inner()) = Some(sc);
                })
            }),
            check_tool: Some({
                let tools = tools.clone();
                Arc::new(move |tool, input: Map<String, serde_json::Value>| {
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

        let turn_res = {
            let mut sess = ws.sess.lock().await;
            sess.run_turn(read_ctx.cancel.clone(), turn, callbacks)
                .await
        };
        tools.cancel();
        // The session returned: its callbacks (and their channel senders)
        // are gone, so the writers finish.
        let _ = flusher.await;
        let _ = context_task.await;

        let sup = sup.stop().await;
        let mut errs = Vec::new();
        let mut res = TurnResult::default();
        match turn_res {
            Ok(r) => res = r,
            Err(e) => errs.push(e.to_string()),
        }
        errs.extend(sup.stream_err);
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

        let stderr = ws.stderr.take();
        if !stderr.is_empty() {
            let mut trimmed = stderr.as_slice();
            while let Some(rest) = trimmed.strip_suffix(b"\n") {
                trimmed = rest;
            }
            append_raw(&raw, trimmed);
        }

        res.opening = opening
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .line
            .clone();
        if record_context {
            let n = res.usage.context_tokens;
            if n > 0 || !caps_of(&c.spec.harness).reports_context_tokens {
                self.write_warm_context_tokens(&ctx.without_cancel(), c.run.id, n)
                    .await;
            }
        }
        let err = (!errs.is_empty()).then(|| errs.join("\n"));
        let code = if err.is_some() { 1 } else { 0 };
        let raw = std::mem::take(&mut *raw.lock().unwrap_or_else(|p| p.into_inner()));
        let saw_activity = activity.load(std::sync::atomic::Ordering::SeqCst);
        (
            SessionOutcome {
                res,
                raw,
                code,
                err,
            },
            saw_activity,
        )
    }

    async fn write_warm_context_tokens(&self, ctx: &Ctx, run_id: Uuid, n: i64) {
        let r = super::execution::control(
            ctx,
            crate::store::runner::set_run_context_tokens(&self.pool, run_id, n),
        )
        .await;
        if let Err(err) = r {
            tracing::warn!(run = %run_id, %err, "record context tokens");
        }
    }
}

#[cfg(test)]
#[path = "warm_session_tests.rs"]
pub(crate) mod tests;
