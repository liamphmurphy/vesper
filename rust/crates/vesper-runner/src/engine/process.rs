//! Process capture, draining and supervision (pause, cancel, runtime
//! limits, mid-turn steers). Port of `server/internal/runner/process.go`.
//!
//! Go closes a stream whose reader is stuck past the drain timeout (the
//! process's optional `io.Closer`); a Rust reader task owns its stream, so
//! it's aborted instead, keeping what it had read.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use vesper_harness::core::HarnessError;
use vesper_harness::session::SessionControl;

use super::backend::{Process, ProcessReader};
use super::execution::{Ctx, control as db_control};
use super::runner_lifecycle::{RunCtx, Runner};
use crate::runs::chat_steer::format_steer_delivery;
use crate::runs::is_chat_purpose;
use crate::store::models::ChatSteer;
use crate::store::{chat as qc, runs as qs};

/// Bounds one control-plane database call.
pub const CONTROL_TIMEOUT: Duration = Duration::from_secs(3);
/// How long trailing output may take to arrive after exit.
pub const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
/// Retained output per stream (the pipe is always consumed in full).
const CAPTURE_LIMIT: usize = 1 << 20;
/// The longest line handed to a streaming callback.
pub const MAX_STREAM_LINE_BYTES: usize = 4096;
/// How long hook- or MCP-based steer delivery gets to claim a pending steer
/// before the supervisor falls back to an interrupt-and-resume.
pub const EXTERNAL_STEER_GRACE: Duration = Duration::from_secs(3);

/// A callback for each completed output line.
pub type LineFn = Arc<dyn Fn(&str) + Send + Sync>;
/// Hands the supervisor the live session's protocol control, once there is one.
pub type ControlFn = Arc<dyn Fn() -> Option<Arc<dyn SessionControl>> + Send + Sync>;

/// Emits each completed line (split on \n or \r, capped) of a stream to
/// `on_line`, serialized across streams by a shared lock (Go
/// `lineEmitWriter`).
struct LineEmitter {
    on_line: Option<LineFn>,
    mu: Arc<Mutex<()>>,
    buf: Vec<u8>,
}

impl LineEmitter {
    fn emit(&mut self) {
        let Some(f) = &self.on_line else { return };
        let line = String::from_utf8_lossy(&self.buf).into_owned();
        self.buf.clear();
        let _g = self.mu.lock().unwrap_or_else(|e| e.into_inner());
        f(&line);
    }

    fn write(&mut self, p: &[u8]) {
        if self.on_line.is_none() {
            return;
        }
        for &b in p {
            if b == b'\n' || b == b'\r' {
                if !self.buf.is_empty() {
                    self.emit();
                }
                continue;
            }
            self.buf.push(b);
            if self.buf.len() >= MAX_STREAM_LINE_BYTES {
                self.emit();
            }
        }
    }

    fn flush(&mut self) {
        if !self.buf.is_empty() {
            self.emit();
        }
    }
}

/// Reads a stream to its end into `out`, keeping the first MiB, and
/// reports a read error.
fn spawn_capture(
    rd: Option<ProcessReader>,
    out: Arc<Mutex<Vec<u8>>>,
    mut emit: LineEmitter,
) -> JoinHandle<Option<String>> {
    tokio::spawn(async move {
        let mut rd = rd?;
        let mut chunk = vec![0u8; 32 << 10];
        let err = loop {
            match rd.read(&mut chunk).await {
                Ok(0) => break None,
                Ok(n) => {
                    {
                        let mut out = out.lock().unwrap_or_else(|e| e.into_inner());
                        let left = CAPTURE_LIMIT.saturating_sub(out.len());
                        out.extend_from_slice(&chunk[..n.min(left)]);
                    }
                    emit.write(&chunk[..n]);
                }
                Err(e) => break Some(e.to_string()),
            }
        };
        emit.flush();
        err
    })
}

/// Reads a stream to its end into `out`, keeping the first MiB (Go's
/// `io.Copy` into a `captureWriter`), and reports a read error.
pub(crate) fn spawn_buffer(
    rd: Option<ProcessReader>,
    out: Arc<Mutex<Vec<u8>>>,
) -> JoinHandle<Option<String>> {
    let emit = LineEmitter {
        on_line: None,
        mu: Arc::new(Mutex::new(())),
        buf: Vec::new(),
    };
    spawn_capture(rd, out, emit)
}

/// Lets trailing output arrive after exit, but cuts the readers off (and
/// kills the process) if a detached child or a lost attach connection keeps
/// the streams open. Returns each reader's result (`None` for one that was
/// cut off) and the drain error.
pub async fn drain_process<T>(
    proc: &dyn Process,
    readers: Vec<JoinHandle<T>>,
    cancel_reads: Option<&tokio_util::sync::CancellationToken>,
) -> (Vec<Option<T>>, Option<String>) {
    let aborts: Vec<_> = readers.iter().map(JoinHandle::abort_handle).collect();
    let all = futures_util::future::join_all(readers);
    tokio::pin!(all);
    let mut err = None;
    let results = match tokio::time::timeout(DRAIN_TIMEOUT, &mut all).await {
        Ok(r) => r,
        Err(_) => {
            err = Some("process output did not close after exit".to_string());
            if let Some(c) = cancel_reads {
                c.cancel();
            }
            let _ = proc.kill();
            proc.close();
            for a in &aborts {
                a.abort();
            }
            all.await
        }
    };
    proc.close();
    (results.into_iter().map(Result::ok).collect(), err)
}

/// Runs `proc` to its end, returning stdout then stderr, the exit code and
/// any error. Cancelling `ctx` kills it.
pub async fn capture_process(ctx: &Ctx, proc: &dyn Process) -> (String, i32, Option<String>) {
    capture_process_streaming(ctx, proc, None).await
}

/// [`capture_process`], handing each completed output line to `on_line`.
pub async fn capture_process_streaming(
    ctx: &Ctx,
    proc: &dyn Process,
    on_line: Option<LineFn>,
) -> (String, i32, Option<String>) {
    let mu = Arc::new(Mutex::new(()));
    let outs = [
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(Mutex::new(Vec::new())),
    ];
    let readers = vec![
        spawn_capture(
            proc.take_stdout(),
            Arc::clone(&outs[0]),
            LineEmitter {
                on_line: on_line.clone(),
                mu: Arc::clone(&mu),
                buf: Vec::new(),
            },
        ),
        spawn_capture(
            proc.take_stderr(),
            Arc::clone(&outs[1]),
            LineEmitter {
                on_line,
                mu,
                buf: Vec::new(),
            },
        ),
    ];
    let waited = {
        let wait = proc.wait();
        tokio::pin!(wait);
        tokio::select! {
            r = &mut wait => r,
            () = ctx.cancel.cancelled() => {
                let _ = proc.kill();
                wait.await
            }
        }
    };
    let (code, mut errs) = match waited {
        Ok(c) => (c, Vec::new()),
        Err(e) => (-1, vec![e.to_string()]),
    };
    let (read_errs, drain_err) = drain_process(proc, readers, None).await;
    errs.extend(drain_err);
    errs.extend(read_errs.into_iter().flatten().flatten());
    let mut text = String::new();
    for out in &outs {
        text.push_str(&String::from_utf8_lossy(
            &out.lock().unwrap_or_else(|e| e.into_inner()),
        ));
    }
    let err = if errs.is_empty() {
        None
    } else {
        Some(errs.join("\n"))
    };
    (text, code, err)
}

struct PendingSteer {
    steer: ChatSteer,
    fallback_if_deferred: bool,
}

/// What a supervised process ended with.
#[derive(Debug, Default)]
pub struct Supervised {
    /// The runtime limit killed it.
    pub expired: bool,
    /// A stream error killed it.
    pub stream_err: Option<String>,
}

/// The two supervisor tasks; [`Supervisor::stop`] joins them.
pub struct Supervisor {
    done: tokio_util::sync::CancellationToken,
    poller: JoinHandle<()>,
    killer: JoinHandle<Supervised>,
}

impl Supervisor {
    /// Joins both tasks and reports runtime expiry and stream errors.
    pub async fn stop(self) -> Supervised {
        self.done.cancel();
        let out = self.killer.await.unwrap_or_default();
        let _ = self.poller.await;
        out
    }
}

/// Go's `streamError`.
pub fn stream_error(stream: &str, err: &str) -> String {
    format!("harness {stream}: {err}")
}

impl Runner {
    /// Watches a process: polls the run's state separately from the timers,
    /// so database backpressure never stops the runtime deadline or shutdown
    /// from killing it. `runtime` zero means no limit.
    pub fn supervise(
        self: &Arc<Self>,
        ctx: &Ctx,
        c: &RunCtx,
        proc: Arc<dyn Process>,
        runtime: Duration,
        stream_errors: Option<mpsc::Receiver<String>>,
        control: Option<ControlFn>,
    ) -> Supervisor {
        let sctx = ctx.child();
        let done = tokio_util::sync::CancellationToken::new();
        let (states_tx, mut states) = mpsc::channel::<String>(1);
        let (steers_tx, mut steers) = mpsc::channel::<PendingSteer>(1);
        let chat = is_chat_purpose(&c.run.purpose);
        let poller = {
            let r = Arc::clone(self);
            let sctx = sctx.clone();
            let c = c.clone();
            let control = control.clone();
            tokio::spawn(async move {
                r.poll_supervised(&sctx, &c, states_tx, steers_tx, control)
                    .await;
            })
        };
        let killer = {
            let r = Arc::clone(self);
            let sctx = sctx.clone();
            let done = done.clone();
            let c = c.clone();
            tokio::spawn(async move {
                let mut out = Supervised::default();
                let mut stream_errors = stream_errors;
                let deadline = async {
                    if runtime.is_zero() {
                        std::future::pending::<()>().await;
                    }
                    tokio::time::sleep(runtime).await;
                };
                tokio::pin!(deadline);
                let mut grace: Option<std::pin::Pin<Box<tokio::time::Sleep>>> = None;
                loop {
                    let grace_fut = async {
                        match grace.as_mut() {
                            Some(g) => g.as_mut().await,
                            None => std::future::pending().await,
                        }
                    };
                    let stream_err = async {
                        match stream_errors.as_mut() {
                            Some(rx) => rx.recv().await,
                            None => std::future::pending().await,
                        }
                    };
                    tokio::select! {
                        () = done.cancelled() => break,
                        () = sctx.cancel.cancelled() => {
                            let _ = proc.kill();
                            break;
                        }
                        Some(err) = stream_err => {
                            out.stream_err = Some(err);
                            let _ = proc.kill();
                            break;
                        }
                        () = &mut deadline => {
                            out.expired = true;
                            let _ = proc.kill();
                            break;
                        }
                        () = grace_fut => {
                            let _ = proc.kill();
                            break;
                        }
                        Some(item) = steers.recv() => {
                            if r.deliver_chat_steer(&sctx, &c, item.steer, control.as_ref(), item.fallback_if_deferred).await {
                                let _ = proc.kill();
                                break;
                            }
                        }
                        Some(state) = states.recv() => {
                            if state == "failed" || state == "cancelled" || (state == "paused" && chat) {
                                let _ = proc.kill();
                                break;
                            }
                            if state == "paused" && grace.is_none() {
                                let mut interrupted = false;
                                if let Some(ctrl) = control.as_ref().and_then(|f| f()) {
                                    let _ = ctrl.interrupt().await;
                                    interrupted = true;
                                }
                                if !interrupted {
                                    let _ = proc.interrupt();
                                }
                                let g = r.cfg.grace.max(Duration::from_millis(1));
                                grace = Some(Box::pin(tokio::time::sleep(g)));
                            }
                        }
                    }
                }
                sctx.cancel.cancel();
                out
            })
        };
        Supervisor {
            done,
            poller,
            killer,
        }
    }

    async fn poll_supervised(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        states: mpsc::Sender<String>,
        steers: mpsc::Sender<PendingSteer>,
        control: Option<ControlFn>,
    ) {
        let chat = is_chat_purpose(&c.run.purpose);
        let interval = if chat {
            Duration::from_millis(300)
        } else {
            Duration::from_secs(1)
        };
        let mut t = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
        t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = ctx.cancel.cancelled() => return,
                _ = t.tick() => {}
            }
            let Ok(Some(run)) =
                db_control(ctx, qs::get_run(&self.pool, c.run.id, c.run.workspace_id)).await
            else {
                continue;
            };
            tokio::select! {
                r = states.send(run.state.clone()) => if r.is_err() { return },
                () = ctx.cancel.cancelled() => return,
            }
            if !(chat && run.state == "running") {
                continue;
            }
            let Some(ctrl) = control.as_ref().and_then(|f| f()) else {
                continue;
            };
            let external = ctrl.external_steer_delivery();
            let mut claim = !external;
            if external {
                let stale = db_control(
                    ctx,
                    sqlx::query_scalar::<_, bool>(
                        "
								SELECT EXISTS(
									SELECT 1 FROM chat_steers
									WHERE run_id = $1 AND state = 'pending'
									  AND created_at <= now() - ($2 * interval '1 millisecond')
								)",
                    )
                    .bind(c.run.id)
                    .bind(i64::try_from(EXTERNAL_STEER_GRACE.as_millis()).unwrap_or(i64::MAX))
                    .fetch_one(&self.pool),
                )
                .await;
                claim = matches!(stale, Ok(true));
            }
            if !claim {
                continue;
            }
            if let Ok(Some(steer)) =
                db_control(ctx, qc::claim_next_chat_steer(&self.pool, c.run.id)).await
            {
                let item = PendingSteer {
                    steer,
                    fallback_if_deferred: external,
                };
                tokio::select! {
                    r = steers.send(item) => if r.is_err() { return },
                    () = ctx.cancel.cancelled() => return,
                }
            }
        }
    }

    /// Injects a claimed mid-turn steer into the live session, falling back
    /// to an interrupt/next-turn handoff when the session can't take it.
    /// Reports whether the process should be killed to complete a fallback.
    pub async fn deliver_chat_steer(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        steer: ChatSteer,
        control: Option<&ControlFn>,
        fallback_if_deferred: bool,
    ) -> bool {
        let Some(ctrl) = control.and_then(|f| f()) else {
            return self.fallback_chat_steer(c, &steer).await;
        };
        let delivered = format_steer_delivery(&steer);
        match ctrl.steer(&delivered).await {
            Ok(()) => {
                let mut payload = json!({
                    "state": "chat_steered",
                    "steer_id": steer.id,
                    "body": steer.body,
                });
                if let Some(fp) = steer.file_path.as_deref().filter(|f| !f.is_empty()) {
                    payload["file_path"] = json!(fp);
                }
                if let Some(n) = steer.line_number {
                    payload["line_number"] = json!(n);
                }
                self.event(&ctx.without_cancel(), c.run.id, "lifecycle", payload)
                    .await;
                false
            }
            Err(HarnessError::SteerDeferred) => {
                if fallback_if_deferred {
                    return self.fallback_chat_steer(c, &steer).await;
                }
                let _ = tokio::time::timeout(
                    Duration::from_secs(5),
                    qc::mark_chat_steer_state(&self.pool, steer.id, "pending"),
                )
                .await;
                false
            }
            Err(HarnessError::SteerUnsupported) => self.fallback_chat_steer(c, &steer).await,
            Err(err) => {
                tracing::warn!(run = %c.run.id, steer = %steer.id, %err, "steer chat session");
                self.fallback_chat_steer(c, &steer).await
            }
        }
    }

    async fn fallback_chat_steer(&self, c: &RunCtx, steer: &ChatSteer) -> bool {
        let svc = self.runs_service();
        let attempt = tokio::time::timeout(Duration::from_secs(5), async {
            let mut tx = self.pool.begin().await.map_err(|e| e.to_string())?;
            let kill = svc
                .fallback_chat_steer_to_interrupt(
                    &mut tx,
                    steer.session_id,
                    steer.run_id,
                    steer.id,
                    steer.message_id,
                    0,
                )
                .await
                .map_err(|e| e.to_string())?;
            tx.commit().await.map_err(|e| e.to_string())?;
            Ok::<bool, String>(kill)
        })
        .await;
        match attempt {
            Ok(Ok(kill)) => kill,
            other => {
                let err = match other {
                    Ok(Err(e)) => e,
                    _ => "context deadline exceeded".to_string(),
                };
                tracing::warn!(run = %c.run.id, steer = %steer.id, %err, "fallback chat steer");
                let _ = tokio::time::timeout(
                    Duration::from_secs(5),
                    qc::mark_chat_steer_state(&self.pool, steer.id, "pending"),
                )
                .await;
                false
            }
        }
    }
}

#[cfg(test)]
#[path = "process_tests.rs"]
mod tests;
