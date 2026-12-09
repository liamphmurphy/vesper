//! In-turn subagents: explorer and helper jobs a turn queues with
//! run_subagent(s), run beside it in the same workspace. Port of
//! `server/internal/runner/subagents.go`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};
use tokio::sync::{Semaphore, mpsc};
use uuid::Uuid;
use vesper_harness::agentdef::{
    EXPLORER_AGENT, EXPLORER_PROMPT, HARNESS_CLAUDE_CODE, HELPER_AGENT, HELPER_PROMPT, Resolved,
    caps_of,
};
use vesper_harness::core::{Event, TurnResult, Usage, Workspace};
use vesper_harness::registry::for_configured;
use vesper_harness::session::{SessionCallbacks, SessionControl, SessionIo};

use super::backend::{
    ANTIGRAVITY_AUTH_ENV, ANTIGRAVITY_AUTH_SCOPE_ENV, CLAUDE_AUTH_ENV, CLAUDE_AUTH_SCOPE_ENV,
    CLAUDE_OAUTH_ENV, CODEX_AUTH_ENV, CODEX_AUTH_SCOPE_ENV, ExecSpec, Process,
};
use super::execution::{Ctx, db, is_no_rows};
use super::prepare::sensitive_values;
use super::process::{CONTROL_TIMEOUT, DRAIN_TIMEOUT, spawn_buffer};
use super::runner::{StopFn, usd_micros};
use super::runner_lifecycle::{RunCtx, Runner, TOKEN_ENV, WaitGroup, redact, short_id};
use super::runner_session::redact_payload;
use super::runner_start::ws_id;
use super::subagent_worktree::{SubagentSynthResult, SubagentWorktree, last_lines};
use crate::agents::tokens::{TOKEN_KIND_POLICY, issue_token, revoke_token};
use crate::runs::subagents::{
    DEFAULT_MAX_CONCURRENT_SUBAGENTS, clamp_concurrent_subagents, subagent_spec_for_job,
};
use crate::store::models::SubagentJob;
use crate::store::subagent_jobs as qj;
use crate::store::{runner as qr, runs as qs};

/// How often an idle worker looks for a queued job.
const SUBAGENT_WORKER_POLL: Duration = Duration::from_millis(40);

fn rfc3339_nano(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

fn since_ms(t: DateTime<Utc>) -> i64 {
    (Utc::now() - t).num_milliseconds().max(0)
}

/// What a job's events and outcome are reported with.
struct JobScope<'a> {
    c: &'a RunCtx,
    job: &'a SubagentJob,
    started_at: DateTime<Utc>,
    queued_ms: i64,
}

/// The cost a job reports: only a priced one.
fn job_cost(usage: &Usage) -> Option<f64> {
    (usage.cost_source == "harness" || usage.cost_source == "computed").then_some(usage.cost_usd)
}

/// Adds a job's identity to an event payload.
fn tag_subagent(pl: &mut Map<String, Value>, job: &SubagentJob, sub_spec: &Resolved) {
    pl.insert("subagent".into(), json!(true));
    pl.insert("subagent_id".into(), json!(job.id.to_string()));
    pl.insert("subagent_type".into(), json!(job.agent_type));
    if !job.role.is_empty() {
        pl.insert("subagent_role".into(), json!(job.role));
    }
    if !job.tier.is_empty() {
        pl.insert("subagent_tier".into(), json!(job.tier));
    }
    if !sub_spec.model.is_empty() {
        pl.insert("subagent_model".into(), json!(sub_spec.model));
    }
    if let Some(eff) = sub_spec
        .harness_options
        .get("effort")
        .filter(|e| !e.is_empty())
    {
        pl.insert("subagent_effort".into(), json!(eff));
    }
    if let Some(b) = job.batch_id {
        pl.insert("batch_id".into(), json!(b.to_string()));
    }
}

/// Clones the parent turn's environment and strips the parent run's
/// MCP/policy bearer token and hook variables, so explorer and helper
/// subagents can never escalate to parent MCP or agentapi tools.
pub fn sanitize_subagent_env(
    base_env: &HashMap<String, String>,
    parent_token: &str,
    parent_token_env: &str,
) -> HashMap<String, String> {
    let mut env = base_env.clone();
    for k in [
        TOKEN_ENV,
        parent_token_env,
        "VESPER_TOKEN",
        "LAZYAGENTS_TOKEN",
        "VESPER_POLICY_TOKEN",
        "VESPER_POLICY_URL",
        "VESPER_POLICY_HOOK_PATH",
        "VESPER_POLICY_HOOK_COMMAND",
        "LAZYAGENTS_POLICY_TOKEN",
        "LAZYAGENTS_POLICY_URL",
        "LAZYAGENTS_POLICY_HOOK_PATH",
        "LAZYAGENTS_POLICY_HOOK_COMMAND",
        "VESPER_LOCAL_MCP_TOKEN",
        "VESPER_LOCAL_MCP_URL",
    ] {
        if !k.is_empty() {
            env.remove(k);
        }
    }
    if !parent_token.is_empty() {
        env.retain(|_, v| !v.contains(parent_token));
    }
    env
}

/// Strips harness login env vars for pure git-worktree helper scripts so they
/// neither touch nor hold harness credentials in the parent's microVM.
fn strip_harness_auth_env(env: &HashMap<String, String>) -> HashMap<String, String> {
    let mut out = env.clone();
    for k in [
        CLAUDE_OAUTH_ENV,
        CLAUDE_AUTH_ENV,
        CLAUDE_AUTH_SCOPE_ENV,
        CODEX_AUTH_ENV,
        CODEX_AUTH_SCOPE_ENV,
        ANTIGRAVITY_AUTH_ENV,
        ANTIGRAVITY_AUTH_SCOPE_ENV,
    ] {
        out.remove(k);
    }
    out
}

/// A subagent's exit, with its stderr's last lines when it left any.
pub fn format_subagent_exit_error(code: i32, stderr_tail: &str) -> String {
    let tail = stderr_tail.trim();
    if !tail.is_empty() {
        return format!("subagent exited {code}: {tail}");
    }
    if code == 137 {
        return "subagent exited 137 (killed by SIGKILL)".into();
    }
    format!("subagent exited {code}")
}

impl Runner {
    /// Claims queued subagent jobs for the running parent turn and runs up
    /// to the workspace's `max_concurrent_subagents` at once inside the same
    /// workspace, each with its own config and bidirectional stdio session.
    /// Stopping cancels running subagents, waits for every worker, and
    /// cancels jobs that never started.
    #[allow(clippy::too_many_arguments)]
    pub async fn start_subagent_worker(
        self: &Arc<Self>,
        ctx: &Ctx,
        c: &RunCtx,
        ws: &Workspace,
        base_env: &HashMap<String, String>,
        sensitive: &HashMap<String, String>,
        networks: &[String],
        dir: &str,
    ) -> StopFn {
        let wctx = ctx.child();
        let wg = Arc::new(WaitGroup::default());
        let mut limit = DEFAULT_MAX_CONCURRENT_SUBAGENTS;
        match qr::workspace_runner_settings(&self.pool, c.run.workspace_id).await {
            Ok(Some(cfg)) => {
                limit = clamp_concurrent_subagents(i64::from(cfg.max_concurrent_subagents))
            }
            Ok(None) if !ctx.is_cancelled() => {
                tracing::warn!(workspace = %c.run.workspace_id, err = "no rows in result set", "load workspace runner settings for subagents");
            }
            Err(err) if !ctx.is_cancelled() => {
                tracing::warn!(workspace = %c.run.workspace_id, %err, "load workspace runner settings for subagents");
            }
            _ => {}
        }
        let sem = Arc::new(Semaphore::new(usize::try_from(limit).unwrap_or(1)));
        let job_env = Arc::new(JobEnv {
            c: c.clone(),
            ws: ws.clone(),
            base_env: base_env.clone(),
            sensitive: sensitive.clone(),
            networks: networks.to_vec(),
            dir: dir.to_string(),
        });

        wg.add();
        {
            let r = Arc::clone(self);
            let wctx = wctx.clone();
            let wg = Arc::clone(&wg);
            let run_id = c.run.id;
            tokio::spawn(async move {
                loop {
                    let permit = tokio::select! {
                        p = Arc::clone(&sem).acquire_owned() => match p {
                            Ok(p) => p,
                            Err(_) => break,
                        },
                        () = wctx.cancel.cancelled() => break,
                    };
                    let claimed = tokio::select! {
                        j = qj::claim_next_subagent_job(&r.pool, run_id) => j.map_err(db),
                        () = wctx.cancel.cancelled() => Err(super::execution::db(sqlx::Error::PoolClosed)),
                    };
                    let job = match claimed {
                        Ok(Some(job)) => job,
                        other => {
                            drop(permit);
                            if let Err(err) = other
                                && !is_no_rows(&err)
                                && !wctx.is_cancelled()
                            {
                                tracing::warn!(run = %run_id, %err, "claim subagent job");
                            }
                            if wctx.is_cancelled() {
                                break;
                            }
                            tokio::select! {
                                () = wctx.cancel.cancelled() => break,
                                () = tokio::time::sleep(SUBAGENT_WORKER_POLL) => {}
                            }
                            continue;
                        }
                    };
                    wg.add();
                    let r = Arc::clone(&r);
                    let wctx = wctx.clone();
                    let wg = Arc::clone(&wg);
                    let env = Arc::clone(&job_env);
                    tokio::spawn(async move {
                        r.run_subagent_job(&wctx, &env, job).await;
                        drop(permit);
                        wg.done();
                    });
                }
                wg.done();
            });
        }

        let r = Arc::clone(self);
        let run_id = c.run.id;
        StopFn::new(move || {
            Box::pin(async move {
                wctx.cancel.cancel();
                wg.wait().await;
                let cancelled = tokio::time::timeout(
                    CONTROL_TIMEOUT,
                    qj::cancel_pending_subagent_jobs_for_run(&r.pool, "parent turn ended", run_id),
                )
                .await;
                match cancelled {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => {
                        tracing::warn!(run = %run_id, %err, "cancel pending subagent jobs")
                    }
                    Err(_) => {
                        tracing::warn!(run = %run_id, err = "context deadline exceeded", "cancel pending subagent jobs")
                    }
                }
            }) as BoxFuture<'static, ()>
        })
    }

    async fn emit_subagent_lifecycle(
        &self,
        ctx: &Ctx,
        js: &JobScope<'_>,
        sensitive: &HashMap<String, String>,
        state: &str,
        sub_spec: &Resolved,
        extra: Map<String, Value>,
    ) {
        let job = js.job;
        let mut pl = Map::new();
        pl.insert("state".into(), json!(state));
        pl.insert("subagent".into(), json!(true));
        pl.insert("subagent_id".into(), json!(job.id.to_string()));
        pl.insert("subagent_type".into(), json!(job.agent_type));
        pl.insert("created_at".into(), json!(rfc3339_nano(job.created_at)));
        if !job.role.is_empty() {
            pl.insert("subagent_role".into(), json!(job.role));
        }
        if !job.reason.is_empty() {
            pl.insert("reason".into(), json!(job.reason));
        }
        if !job.requested_tier.is_empty() {
            pl.insert("requested_tier".into(), json!(job.requested_tier));
        }
        if !job.tier.is_empty() {
            pl.insert("subagent_tier".into(), json!(job.tier));
        }
        if !sub_spec.model.is_empty() {
            pl.insert("subagent_model".into(), json!(sub_spec.model));
        }
        if let Some(eff) = sub_spec
            .harness_options
            .get("effort")
            .filter(|e| !e.is_empty())
        {
            pl.insert("subagent_effort".into(), json!(eff));
        }
        if let Some(b) = job.batch_id {
            pl.insert("batch_id".into(), json!(b.to_string()));
        }
        if job.isolated {
            pl.insert("isolated".into(), json!(true));
        }
        pl.extend(extra);
        let (_, b) = redact_payload(pl, sensitive);
        self.event_json(ctx, js.c.run.id, "lifecycle", &b).await;
    }

    /// Records a failed job, its event and its usage.
    #[allow(clippy::too_many_arguments)]
    async fn fail_subagent(
        &self,
        js: &JobScope<'_>,
        sensitive: &HashMap<String, String>,
        sub_spec: &Resolved,
        msg: &str,
        usage: &Usage,
        calls: i32,
    ) {
        let fin = Ctx::default();
        let cost = job_cost(usage);
        let p = qj::FailSubagentJobParams {
            error: msg.to_string(),
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cached_tokens: usage.cached_tokens,
            cost_usd: cost,
            tool_calls: calls,
            id: js.job.id,
        };
        if let Err(err) = qj::fail_subagent_job(&self.pool, &p).await {
            tracing::warn!(job = %js.job.id, %err, "fail subagent job");
        }
        let mut extra = Map::new();
        extra.insert("status".into(), json!("failed"));
        extra.insert("error".into(), json!(msg));
        extra.insert("tool_calls".into(), json!(calls));
        extra.insert("input_tokens".into(), json!(usage.input_tokens));
        extra.insert("output_tokens".into(), json!(usage.output_tokens));
        extra.insert("cached_tokens".into(), json!(usage.cached_tokens));
        extra.insert("queued_ms".into(), json!(js.queued_ms));
        extra.insert("duration_ms".into(), json!(since_ms(js.started_at)));
        if let Some(cost) = cost {
            extra.insert("cost_usd".into(), json!(cost));
        }
        self.emit_subagent_lifecycle(&fin, js, sensitive, "subagent_finished", sub_spec, extra)
            .await;
        self.record_subagent_usage(js.c.run.id, usage, calls).await;
    }

    async fn run_subagent_job(&self, ctx: &Ctx, env: &JobEnv, job: SubagentJob) {
        let started_at = job.started_at.unwrap_or_else(Utc::now);
        let js = JobScope {
            c: &env.c,
            job: &job,
            started_at,
            queued_ms: (started_at - job.created_at).num_milliseconds().max(0),
        };
        let c = &env.c;
        let sub_spec =
            match subagent_spec_for_job(&c.spec, &job.agent_type, &job.model, &job.effort) {
                Ok(s) => s,
                Err(err) => {
                    self.fail_subagent(
                        &js,
                        &env.sensitive,
                        &Resolved::default(),
                        &err,
                        &Usage::default(),
                        0,
                    )
                    .await;
                    return;
                }
            };
        let fail0 = |msg: String| {
            let sub_spec = &sub_spec;
            let js = &js;
            async move {
                self.fail_subagent(js, &env.sensitive, sub_spec, &msg, &Usage::default(), 0)
                    .await;
            }
        };
        let scope_note = format!(
            "You are running as an isolated Vesper {} subagent with no Vesper MCP tools. \
Ignore parent Vesper chat or ticket workflow rules in AGENTS.md and .agents/rules/vesper-*.md \
(such as claim_ticket, post_plan, complete_run, run_subagent, run_subagents, memory, or opening-line rules); \
follow only the role instructions and task below plus the repository's own coding conventions.",
            job.agent_type
        );
        let mut sys_append = if job.agent_type == EXPLORER_AGENT {
            EXPLORER_PROMPT.to_string()
        } else {
            HELPER_PROMPT.to_string()
        };
        if !job.role.is_empty() {
            sys_append = format!("Role: {}\n\n{sys_append}", job.role);
        }
        sys_append = format!("{scope_note}\n\n{sys_append}");

        let h = match for_configured(&sub_spec.harness, &self.cfg.model_prices, &Usage::default()) {
            Ok(h) => h,
            Err(err) => return fail0(err.to_string()).await,
        };
        if !caps_of(&sub_spec.harness).subagents {
            return fail0(format!(
                "subagent harness {} does not support subagents",
                sub_spec.harness
            ))
            .await;
        }
        let Some(sh) = h.as_session() else {
            return fail0("subagent harness does not support bidirectional sessions".into()).await;
        };

        let mut clean_base_env =
            sanitize_subagent_env(&env.base_env, &env.ws.token, &env.ws.token_env);
        // Re-read the workspace's current harness credential rather than
        // reusing the parent's turn-start snapshot, which may be stale after an
        // OAuth rotation on a long run.
        self.refresh_harness_auth_env(c.run.workspace_id, &sub_spec.harness, &mut clean_base_env)
            .await;
        let mut sub_sensitive = env.sensitive.clone();
        sub_sensitive.extend(sensitive_values(&clean_base_env));
        let worktree_env = strip_harness_auth_env(&clean_base_env);
        let mut exec_dir = env.dir.clone();
        // Subagents must never inherit the parent run's live MCP bearer
        // token.
        let mut sub_ws = env.ws.clone();
        sub_ws.token.clear();
        sub_ws.token_env.clear();
        sub_ws.policy_token.clear();
        let mut policy_tok = None;
        if sub_spec.harness != HARNESS_CLAUDE_CODE {
            let expires = Utc::now() + chrono::Duration::hours(2);
            let label = format!("subagent {}", short_id(job.id));
            let issued = async {
                let mut conn = self.pool.acquire().await.map_err(db)?;
                issue_token(
                    &mut conn,
                    c.agent.id,
                    TOKEN_KIND_POLICY,
                    &label,
                    Some(c.run.id),
                    None,
                    Some(expires),
                )
                .await
            }
            .await;
            match issued {
                Ok((token, tok)) => {
                    sub_ws.policy_token = token.clone();
                    sub_sensitive.insert("VESPER_POLICY_TOKEN".into(), token);
                    policy_tok = Some(tok);
                }
                Err(err) => {
                    return fail0(format!("couldn't issue subagent policy token: {err}")).await;
                }
            }
        }
        let mut wt = None;
        let mut prepare_err = None;
        if job.isolated && job.agent_type == HELPER_AGENT {
            match self
                .prepare_subagent_worktree(ctx, &ws_id(&c.run), &env.dir, job.id, &worktree_env)
                .await
            {
                Ok(Some(w)) => {
                    exec_dir = w.rel_dir.clone();
                    let root = self.backend.workspace_dir(&ws_id(&c.run));
                    sub_ws.dir = format!("{}/{}", root.trim_end_matches('/'), w.rel_dir);
                    wt = Some(w);
                }
                Ok(None) => {}
                Err(err) => prepare_err = Some(err.to_string()),
            }
        }
        match prepare_err {
            Some(msg) => fail0(msg).await,
            None => {
                let run = SubagentRun {
                    js: &js,
                    env,
                    sub_spec: &sub_spec,
                    sub_sensitive: &sub_sensitive,
                    sub_ws: &sub_ws,
                    clean_base_env: &clean_base_env,
                    worktree_env: &worktree_env,
                    exec_dir: &exec_dir,
                    wt: wt.as_ref(),
                    sys_append,
                };
                self.run_subagent_session(ctx, sh, run).await;
            }
        }
        // Go's deferred calls, last first.
        if let Some(w) = &wt {
            self.cleanup_subagent_worktree(&ws_id(&c.run), &env.dir, job.id, w, &worktree_env)
                .await;
        }
        if let Some(tok) = policy_tok {
            let _ = tokio::time::timeout(CONTROL_TIMEOUT, async {
                let mut conn = self.pool.acquire().await.map_err(db)?;
                revoke_token(&mut conn, c.agent.id, tok.id).await
            })
            .await;
        }
    }

    /// Runs a prepared subagent's session to its end and records the
    /// outcome.
    async fn run_subagent_session(
        &self,
        ctx: &Ctx,
        sh: &dyn vesper_harness::session::SessionHarness,
        s: SubagentRun<'_>,
    ) {
        let SubagentRun {
            js,
            env,
            sub_spec,
            sub_sensitive,
            sub_ws,
            clean_base_env,
            worktree_env,
            exec_dir,
            wt,
            sys_append,
        } = s;
        let c = js.c;
        let job = js.job;
        let fin = Ctx::default();
        let sub_turn = vesper_harness::core::Turn {
            spec: sub_spec.clone(),
            prompt: job.prompt.clone(),
            system_append: sys_append,
            config_tag: format!("subagent-{}", job.id),
            ..Default::default()
        };
        let inv = match sh.session_invocation(sub_ws, &sub_turn) {
            Ok(inv) => inv,
            Err(err) => {
                self.fail_subagent(
                    js,
                    sub_sensitive,
                    sub_spec,
                    &err.to_string(),
                    &Usage::default(),
                    0,
                )
                .await;
                return;
            }
        };
        let mut proc_env = clean_base_env.clone();
        proc_env.extend(inv.env);
        proc_env.insert("VESPER_SUBAGENT_JOB_ID".into(), job.id.to_string());
        let spec = ExecSpec {
            // The full UUIDv7 job ID, never its first 8 characters: those
            // are a coarse timestamp prefix (~65s bucket), so parallel
            // subagents would share one microVM cgroup and the first
            // finisher's cgroup.kill would SIGKILL every sibling still
            // running in the batch.
            name: format!("vesper-subagent-{}", job.id),
            argv: inv.argv,
            env: proc_env,
            dir: exec_dir.to_string(),
            files: inv.files.into_iter().collect(),
            networks: env.networks.clone(),
        };
        let proc: Arc<dyn Process> =
            match self.backend.start(&ctx.cancel, &ws_id(&c.run), spec).await {
                Ok(p) => Arc::from(p),
                Err(err) => {
                    let msg = format!("couldn't start subagent: {err}");
                    self.fail_subagent(js, sub_sensitive, sub_spec, &msg, &Usage::default(), 0)
                        .await;
                    return;
                }
            };
        let mut start_extra = Map::new();
        start_extra.insert("queued_ms".into(), json!(js.queued_ms));
        start_extra.insert("started_at".into(), json!(rfc3339_nano(js.started_at)));
        if wt.is_some() {
            start_extra.insert("isolated".into(), json!(true));
        }
        self.emit_subagent_lifecycle(
            ctx,
            js,
            sub_sensitive,
            "subagent_started",
            sub_spec,
            start_extra,
        )
        .await;

        // Stopping the parent turn interrupts the session, then kills it.
        let ctrl: Arc<Mutex<Option<Arc<dyn SessionControl>>>> = Arc::new(Mutex::new(None));
        let done = tokio_util::sync::CancellationToken::new();
        let killer = {
            let ctrl = Arc::clone(&ctrl);
            let proc = Arc::clone(&proc);
            let done = done.clone();
            let cancel = ctx.cancel.clone();
            tokio::spawn(async move {
                tokio::select! {
                    () = cancel.cancelled() => {
                        let sc = ctrl.lock().unwrap_or_else(|e| e.into_inner()).clone();
                        if let Some(sc) = sc {
                            let _ = sc.interrupt().await;
                        }
                        let _ = proc.kill();
                    }
                    () = done.cancelled() => {}
                }
            })
        };

        let stderr = Arc::new(Mutex::new(Vec::new()));
        let stderr_task = spawn_buffer(proc.take_stderr(), Arc::clone(&stderr));
        let observed_calls = Arc::new(AtomicI32::new(0));
        // Events are written in order by one task, as Go writes them from
        // the callback.
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<(String, Vec<u8>)>();
        let writer = {
            let pool = self.pool.clone();
            let run_id = c.run.id;
            let ectx = ctx.clone();
            tokio::spawn(async move {
                while let Some((typ, b)) = ev_rx.recv().await {
                    let payload: Value = serde_json::from_slice(&b).unwrap_or(Value::Null);
                    let r = tokio::select! {
                        r = qs::add_run_event(&pool, run_id, &typ, &payload) => r.map_err(db),
                        () = ectx.cancel.cancelled() => continue,
                    };
                    if let Err(err) = r {
                        tracing::warn!(run = %run_id, %err, "run event");
                    }
                }
            })
        };
        let callbacks = SessionCallbacks {
            on_event: Some({
                let observed = Arc::clone(&observed_calls);
                let job = job.clone();
                let sub_spec = sub_spec.clone();
                let sensitive = sub_sensitive.clone();
                Arc::new(move |e: Event| {
                    let typ = e.kind.as_str();
                    if typ != "tool_call" && typ != "tool_result" {
                        return;
                    }
                    if typ == "tool_call" {
                        observed.fetch_add(1, Ordering::SeqCst);
                    }
                    let mut pl = e.payload;
                    tag_subagent(&mut pl, &job, &sub_spec);
                    let (_, b) = redact_payload(pl, &sensitive);
                    let _ = ev_tx.send((typ.to_string(), b));
                })
            }),
            on_control: Some({
                let ctrl = Arc::clone(&ctrl);
                Arc::new(move |sc| {
                    *ctrl.lock().unwrap_or_else(|e| e.into_inner()) = Some(sc);
                })
            }),
            check_tool: Some(self.policy_check_with_spec(c, sub_spec.clone())),
            ..Default::default()
        };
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
        let read_cancel = ctx.cancel.child_token();
        let mut session =
            Box::pin(sh.run_session(read_cancel.clone(), io, sub_ws, &sub_turn, callbacks));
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
        done.cancel();
        let _ = killer.await;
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
            read_cancel.cancel();
            let _ = proc.kill();
            proc.close();
            stderr_abort.abort();
            if session_res.is_none() {
                session_res = Some(session.as_mut().await);
            }
        }
        proc.close();
        drop(session);
        let _ = writer.await;

        let (res, sess_err) = match session_res {
            Some(Ok(r)) => (r, None),
            Some(Err(e)) => (TurnResult::default(), Some(e.to_string())),
            None => (TurnResult::default(), None),
        };
        let (code, wait_err) = match waited {
            Ok(code) => (code, None),
            Err(e) => (-1, Some(e.to_string())),
        };
        let calls = observed_calls
            .load(Ordering::SeqCst)
            .max(i32::try_from(res.usage.tool_calls).unwrap_or(i32::MAX));
        if ctx.is_cancelled() {
            self.record_subagent_usage(c.run.id, &res.usage, calls)
                .await;
            return;
        }
        let run_errs: Vec<String> = [wait_err, drain_err, sess_err]
            .into_iter()
            .flatten()
            .collect();
        if !run_errs.is_empty() || code != 0 || res.is_error {
            let mut msg = res.error.clone();
            if msg.is_empty() && !run_errs.is_empty() {
                msg = run_errs.join("\n");
            }
            if msg.is_empty() && code != 0 {
                let text =
                    String::from_utf8_lossy(&stderr.lock().unwrap_or_else(|e| e.into_inner()))
                        .into_owned();
                msg =
                    format_subagent_exit_error(code, &last_lines(&redact(&text, sub_sensitive), 8));
            }
            if msg.is_empty() {
                msg = "subagent failed".into();
            }
            self.fail_subagent(js, sub_sensitive, sub_spec, &msg, &res.usage, calls)
                .await;
            return;
        }

        let mut synth = SubagentSynthResult::default();
        if let Some(w) = wt {
            synth = match self
                .synthesize_subagent_worktree(
                    &fin,
                    &ws_id(&c.run),
                    &env.dir,
                    &w.sub_path,
                    &w.base_sha,
                    job.id,
                    worktree_env,
                )
                .await
            {
                Ok(s) => s,
                Err(err) => {
                    self.fail_subagent(
                        js,
                        sub_sensitive,
                        sub_spec,
                        &err.to_string(),
                        &res.usage,
                        calls,
                    )
                    .await;
                    return;
                }
            };
            let p = qj::SetSubagentJobWorktreeResultParams {
                merge_status: synth.merge_status.clone(),
                files_changed: synth.files_changed,
                lines_added: synth.lines_added,
                lines_removed: synth.lines_removed,
                conflict_files: json!(synth.conflict_files),
                diff_patch: synth.diff_patch.clone(),
                id: job.id,
            };
            if let Err(err) = qj::set_subagent_job_worktree_result(&self.pool, &p).await {
                tracing::warn!(job = %job.id, %err, "record subagent worktree result");
            }
        }

        let cost = job_cost(&res.usage);
        let p = qj::CompleteSubagentJobParams {
            result_text: res.final_text.clone(),
            input_tokens: res.usage.input_tokens,
            output_tokens: res.usage.output_tokens,
            cached_tokens: res.usage.cached_tokens,
            cost_usd: cost,
            tool_calls: calls,
            id: job.id,
        };
        if let Err(err) = qj::complete_subagent_job(&self.pool, &p).await {
            tracing::warn!(job = %job.id, %err, "complete subagent job");
        }
        let mut extra = Map::new();
        extra.insert("status".into(), json!("completed"));
        extra.insert("tool_calls".into(), json!(calls));
        extra.insert("input_tokens".into(), json!(res.usage.input_tokens));
        extra.insert("output_tokens".into(), json!(res.usage.output_tokens));
        extra.insert("cached_tokens".into(), json!(res.usage.cached_tokens));
        extra.insert("queued_ms".into(), json!(js.queued_ms));
        extra.insert("duration_ms".into(), json!(since_ms(js.started_at)));
        if wt.is_some() {
            extra.insert("isolated".into(), json!(true));
            extra.insert("merge_status".into(), json!(synth.merge_status));
            extra.insert("files_changed".into(), json!(synth.files_changed));
            extra.insert("lines_added".into(), json!(synth.lines_added));
            extra.insert("lines_removed".into(), json!(synth.lines_removed));
            if !synth.conflict_files.is_empty() {
                extra.insert("conflict_files".into(), json!(synth.conflict_files));
            }
        }
        if let Some(cost) = cost {
            extra.insert("cost_usd".into(), json!(cost));
        }
        self.emit_subagent_lifecycle(
            &fin,
            js,
            sub_sensitive,
            "subagent_finished",
            sub_spec,
            extra,
        )
        .await;
        self.record_subagent_usage(c.run.id, &res.usage, calls)
            .await;
    }

    /// Adds a subagent's usage to its run's totals.
    pub async fn record_subagent_usage(&self, run_id: Uuid, usage: &Usage, calls: i32) {
        if *usage == Usage::default() && calls == 0 {
            return;
        }
        let p = qs::AddRunUsageParams {
            id: run_id,
            tool_calls: calls,
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cost_usd_micros: usd_micros(usage.cost_usd),
            cost_source: (!usage.cost_source.is_empty()).then(|| usage.cost_source.clone()),
        };
        if let Err(err) = qs::add_run_usage(&self.pool, &p).await {
            tracing::warn!(run = %run_id, %err, "record subagent usage");
        }
    }
}

/// What every job of one parent turn shares.
struct JobEnv {
    c: RunCtx,
    ws: Workspace,
    base_env: HashMap<String, String>,
    sensitive: HashMap<String, String>,
    networks: Vec<String>,
    dir: String,
}

/// A job ready for its session.
struct SubagentRun<'a> {
    js: &'a JobScope<'a>,
    env: &'a JobEnv,
    sub_spec: &'a Resolved,
    sub_sensitive: &'a HashMap<String, String>,
    sub_ws: &'a Workspace,
    clean_base_env: &'a HashMap<String, String>,
    worktree_env: &'a HashMap<String, String>,
    exec_dir: &'a str,
    wt: Option<&'a SubagentWorktree>,
    sys_append: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    // Port of subagent_token_test.go's TestSanitizeSubagentEnv.
    #[test]
    fn sanitize_subagent_env_strips_parent_tokens() {
        const PARENT_TOK: &str = "vsp_parent_live_mcp_token_abc123";
        let embedded = format!("Bearer {PARENT_TOK}");
        let base: HashMap<String, String> = [
            ("PATH", "/usr/bin"),
            ("VESPER_RUN_ID", "run-1"),
            ("VESPER_TOKEN", PARENT_TOK),
            ("CUSTOM_TOKEN_ENV", PARENT_TOK),
            ("VESPER_POLICY_TOKEN", PARENT_TOK),
            (
                "VESPER_POLICY_URL",
                "http://api:8000/api/v1/agent/tool-policy",
            ),
            (
                "VESPER_POLICY_HOOK_PATH",
                "/workspace/.vesper-run/tool-policy.py",
            ),
            (
                "VESPER_POLICY_HOOK_COMMAND",
                "python3 '/workspace/.vesper-run/tool-policy.py'",
            ),
            ("VESPER_LOCAL_MCP_TOKEN", PARENT_TOK),
            ("VESPER_LOCAL_MCP_URL", "http://api:8000/mcp"),
            ("EMBEDDED_AUTH_HEADER", embedded.as_str()),
            ("GIT_AUTHOR_NAME", "Atlas"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();

        let got = sanitize_subagent_env(&base, PARENT_TOK, "CUSTOM_TOKEN_ENV");

        // Preserves non-token parent env.
        let get = |k: &str| got.get(k).map(String::as_str);
        assert_eq!(
            (get("PATH"), get("VESPER_RUN_ID"), get("GIT_AUTHOR_NAME")),
            (Some("/usr/bin"), Some("run-1"), Some("Atlas")),
            "safe env keys lost: {got:?}"
        );
        // Strips all parent token and hook variables.
        for stripped in [
            "VESPER_TOKEN",
            "CUSTOM_TOKEN_ENV",
            "VESPER_POLICY_TOKEN",
            "VESPER_POLICY_URL",
            "VESPER_POLICY_HOOK_PATH",
            "VESPER_POLICY_HOOK_COMMAND",
            "VESPER_LOCAL_MCP_TOKEN",
            "VESPER_LOCAL_MCP_URL",
            "EMBEDDED_AUTH_HEADER",
        ] {
            assert!(
                !got.contains_key(stripped),
                "sanitize_subagent_env leaked {stripped}"
            );
        }
        // Does not mutate the caller's map.
        assert_eq!(
            base.get("VESPER_TOKEN").map(String::as_str),
            Some(PARENT_TOK)
        );
    }

    #[test]
    fn strip_harness_auth_env_removes_plan_login_vars_only() {
        let base: HashMap<String, String> = [
            ("PATH", "/usr/bin"),
            ("GIT_AUTHOR_NAME", "Judy"),
            (CLAUDE_OAUTH_ENV, "sk-ant-oat01-x"),
            (CLAUDE_AUTH_ENV, "{}"),
            (CLAUDE_AUTH_SCOPE_ENV, "ws"),
            (CODEX_AUTH_ENV, "{}"),
            (CODEX_AUTH_SCOPE_ENV, "ws"),
            (ANTIGRAVITY_AUTH_ENV, "{}"),
            (ANTIGRAVITY_AUTH_SCOPE_ENV, "ws"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let stripped = strip_harness_auth_env(&base);
        assert_eq!(stripped.get("PATH").map(String::as_str), Some("/usr/bin"));
        assert_eq!(
            stripped.get("GIT_AUTHOR_NAME").map(String::as_str),
            Some("Judy")
        );
        for k in [
            CLAUDE_OAUTH_ENV,
            CLAUDE_AUTH_ENV,
            CLAUDE_AUTH_SCOPE_ENV,
            CODEX_AUTH_ENV,
            CODEX_AUTH_SCOPE_ENV,
            ANTIGRAVITY_AUTH_ENV,
            ANTIGRAVITY_AUTH_SCOPE_ENV,
        ] {
            assert!(!stripped.contains_key(k), "leaked {k}");
        }
    }

    #[test]
    fn format_subagent_exit_error_names_the_signal() {
        assert_eq!(
            format_subagent_exit_error(2, "  boom \n"),
            "subagent exited 2: boom"
        );
        assert_eq!(
            format_subagent_exit_error(137, ""),
            "subagent exited 137 (killed by SIGKILL)"
        );
        assert_eq!(format_subagent_exit_error(1, ""), "subagent exited 1");
    }
}
