//! A turn of a running run: claimed by `tick`, run through the harness and
//! settled. Port of `server/internal/runner/runner.go`.
//!
//! Partial port. The turn calls into runner files ported in a later Phase 1c
//! commit through stubs on [`Runner`], each in a file named after the Go file
//! it comes from. A stub returns "not ported" (`Err`), nothing (`None`,
//! `false`, a no-op) or a no-op [`StopFn`]:
//!
//! - `services.rs`: `start_turn_environment` (no-op stop), `gate_turn`
//!   (None), `wait_turn_environment` (no networks, no failure).
//! - `checkpoint.rs`: `checkpoint` (Err: a workspace is never discarded
//!   before its work is saved), `run_script` (Err),
//!   `record_recovered_chat_checkpoints`.
//! - `repomap.rs`: `wants_repo_map` (false), `base_commit_script` (Err),
//!   `take_base_commit` (None).
//! - `local_turn.rs`: `finish_local_turn`.
//! - `workflow_images.rs`: `run_workflow_gemini_image_step`,
//!   `workflow_turn_images` (Err), `finish_workflow_image_step` (Err).
//! - `chat_images.rs`: `image_followup` (Err), `run_chat_image_jobs` (no
//!   job ran).
//! - `chat_references.rs`: `chat_turn_references` (None).
//! - `chat_repositories.rs`: `chat_repository_bases`,
//!   `chat_test_environment_script` (None), `chat_repository_code_changes`
//!   (no changes), `chat_repository_branches` (none).
//! - `autorag.rs`: `chat_auto_rag_prompt` (None).
//! - `codechanges_run.rs`: `workspace_base` (None).
//! - `code_review.rs`: `watch_code_review` (no-op stop), `save_code_reviews`,
//!   `without_push_credentials`, `chat_setup_credentials_done` (Err).
//! - `push_staging.rs`: `stage_push_requests` (none staged).
//! - `pr_gates.rs`: `start_pr_gates_worker` (no-op stop),
//!   `consecutive_pr_gate_remediations` (Err), `plan_pr_gate_remediation`
//!   (none planned).
//! - `codegraph_worker.rs`: `start_code_graph_worker` (no-op stop).
//! - `videos.rs`: `start_video_sync` (no-op stop; the turn stops it where Go
//!   finishes it with `finishVideoSync`).
//! - `playgrounds.rs`: `turn_playground` (no networks), `serve_playgrounds`,
//!   `tick_playgrounds`, `sweep_playgrounds`, `stop_run_playgrounds`.
//! - `dev_workspace.rs`:
//!   `init_dev_workspaces`, `tick_dev_workspace`. `step_into_run.rs`:
//!   `init_chat_dev_sessions`, `tick_chat_dev_session`. `vm_deps.rs`:
//!   `sync_nixpkgs_rev_from_db`, `refresh_nixpkgs_async`,
//!   `tick_vm_dependencies`, `tick_runner_cache_jobs`,
//!   `refresh_nixpkgs_pins`, `prune_nix_cache_lru`. `war_room.rs`:
//!   `tick_war_rooms`, `war_rooms_in_flight` (false),
//!   `recover_war_room_sessions`. `skill_mining.rs`: `process_skill_mining`,
//!   `recover_skill_mining_jobs`, `enqueue_friction_skill_mining`.
//!   `mail_triage.rs`: `process_mail_triage`.
//!   `chat_suggestions.rs`: `refresh_chat_suggestions` (all no-ops).
//!
//! Left out of the turn until their files are ported:
//! - the warm-session branches (`warm_session.go`): without it Go's
//!   `warmSessionEligible` is false for every turn;
//! - the test-environment recipe steps (`loadTestEnv`, `inferTestEnv`,
//!   `learnTestEnv`), which need the unported `testenv` package; with no
//!   recipe known, a coding chat's turn environment starts where every other
//!   turn's does;
//! - `runCtx.turnEnv`, `prGateCache` and `remediationAttempt`, which only
//!   the unported files read.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use futures_util::future::BoxFuture;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{
    HARNESS_CLAUDE_CODE, HARNESS_CODEX, HARNESS_LOCAL, OPTION_IMAGE_ENGINE,
    OPTION_IMAGE_GENERATION, caps_of, subagents_on,
};
use vesper_harness::core::{Harness, Turn, TurnResult, Usage, Workspace, usage_limit};
use vesper_harness::gocompat::go_parse_duration;
use vesper_harness::instructions::instruction_files;
use vesper_harness::registry::for_configured;
use vesper_harness::session::{
    PersistentSessionHarness, PolicyFn, SessionCallbacks, SessionIo, StrCallback,
};
use vesper_harness::skills::{SKILLS_EXCLUDE_FILE, merge_skills};

use super::backend::{ExecSpec, Process};
use super::chat::ChatTurnCode;
use super::chat_images::ChatImages;
use super::execution::{Ctx, control, db};
use super::pr_gates::PrGateTier2Cache;
use super::prepare::ContextFile;
use super::process::CONTROL_TIMEOUT;
use super::rollover::plan_step_prompt;
use super::runner_lifecycle::{PURPOSE_WORKFLOW, RunCtx, Runner, TOKEN_ENV, redact, short_id};
use super::runner_session::{SessionOutcome, session_gone};
use super::runner_start::{allowed_scope, child_dir, ws_id};
use super::skill_telemetry::SkillReadTracker;
use super::stream::ChatDeltaStreamer;
use super::testenv::take_test_files;
use super::warm_session::{
    WarmSession, drain_stderr, harness_start_failure, tail_string, warm_session_eligible,
    warm_session_fingerprint,
};
use crate::agents::tokens::{issue_token, revoke_token};
use crate::localmodel::Service as LocalModels;
use crate::runs::chat_images::TRIGGER_IMAGE_FOLLOWUP;
use crate::runs::chat_personas::chat_speaker_id;
use crate::runs::image_engine::ENGINE_GEMINI;
use crate::runs::pr_gates::TRIGGER_PR_GATE_REMEDIATION;
use crate::runs::{PURPOSE_CHAT, VERB_RUN_CANCELLED, VERB_RUN_FAILED, is_chat_purpose};
use crate::store::models::RunTurn;
use crate::store::{artifacts as qa, chat as qc, runner as qr, runs as qs};

/// Why a stub of a later Phase 1c file can't do its work yet.
pub(crate) fn not_ported(what: &str) -> AppError {
    AppError::internal(format!("runner: {what} is not ported yet"))
}

/// Stops a turn's background worker (Go's returned `func()`). Some stops
/// wait for their worker, so stopping is async.
pub struct StopFn(Option<Box<dyn FnOnce() -> BoxFuture<'static, ()> + Send>>);

impl StopFn {
    pub fn new(f: impl FnOnce() -> BoxFuture<'static, ()> + Send + 'static) -> StopFn {
        StopFn(Some(Box::new(f)))
    }

    /// A worker that never started.
    pub fn noop() -> StopFn {
        StopFn(None)
    }

    pub async fn stop(self) {
        if let Some(f) = self.0 {
            f().await;
        }
    }
}

/// Runs Go's deferred stops, last registered first.
async fn run_deferred(stops: Vec<StopFn>) {
    for s in stops.into_iter().rev() {
        s.stop().await;
    }
}

/// Finds the session's running usage totals in the latest of `turns`
/// before `seq` that recorded them (Go `sessionBaseline`; `None` is its
/// `false`).
pub fn session_baseline(
    turns: &[RunTurn],
    seq: i32,
    harness_name: &str,
    session: &str,
) -> Option<Usage> {
    for t in turns.iter().rev() {
        if t.seq >= seq || t.usage.is_null() {
            continue;
        }
        let Ok(mut usage) = serde_json::from_value::<Usage>(t.usage.clone()) else {
            continue;
        };
        let modern = t.usage.get("cache_reported_input_tokens").is_some();
        if !modern && usage.session_input_tokens > 0 {
            usage.session_cache_known = true; // legacy Codex stored explicit cached counters
        }
        if usage.session_id == session {
            return Some(usage);
        }
        // Older Codex turns stored cumulative usage without a session marker.
        if harness_name == HARNESS_CODEX
            && usage.session_id.is_empty()
            && usage.cost_source != "harness"
            && usage.input_tokens > 0
        {
            return Some(Usage {
                session_id: session.to_string(),
                session_input_tokens: usage.input_tokens,
                session_output_tokens: usage.output_tokens,
                session_cached_tokens: usage.cached_tokens,
                session_cache_known: true,
                ..Usage::default()
            });
        }
        // Older Claude turns stored the session's total_cost_usd as the
        // turn's cost.
        if harness_name == HARNESS_CLAUDE_CODE
            && usage.session_id.is_empty()
            && usage.cost_source == "harness"
            && usage.cost_usd > 0.0
        {
            return Some(Usage {
                session_id: session.to_string(),
                session_cost_usd: usage.cost_usd,
                ..Usage::default()
            });
        }
    }
    None
}

/// Go's `time.ParseDuration`, with an error as zero (the turn ignores it).
fn parse_duration(s: &str) -> Duration {
    match go_parse_duration(s) {
        Some(ns) if ns > 0 => Duration::from_nanos(u64::try_from(ns).unwrap_or(u64::MAX)),
        _ => Duration::ZERO,
    }
}

/// Go's `int64(usd * 1e6)`.
pub(crate) fn usd_micros(usd: f64) -> i64 {
    (usd * 1e6) as i64
}

pub(crate) fn millis(d: Duration) -> i64 {
    i64::try_from(d.as_millis()).unwrap_or(i64::MAX)
}

/// What [`Runner::turn`] knows once its harness and token are ready.
struct Prepared {
    c: RunCtx,
    h: Box<dyn Harness>,
    env: HashMap<String, String>,
    handoff: String,
    plan_rollover: bool,
    remaining: Duration,
    claimed: Instant,
    queue_wait_ms: i64,
    token: String,
    /// The token's row, which a parked warm session revokes once it closes.
    token_id: Uuid,
}

impl Runner {
    async fn finish_turn_empty(&self, turn: &RunTurn) {
        let _ = qr::finish_turn(&self.pool, turn.id, None, None, &json!({})).await;
    }

    /// Runs one claimed turn.
    pub async fn turn(self: &Arc<Self>, ctx: &Ctx, turn: RunTurn) {
        let claimed = Instant::now();
        let queue_wait_ms = (Utc::now() - turn.started_at).num_milliseconds().max(0);
        let mut c = match self.load(turn.run_id).await {
            Ok(c) => c,
            Err(err) => {
                tracing::error!(run = %turn.run_id, %err, "load run");
                return;
            }
        };
        let chat = is_chat_purpose(&c.run.purpose);
        if c.run.state != "running" {
            if chat && c.run.state == "paused" {
                self.finish_chat_turn(
                    ctx,
                    &c,
                    &turn,
                    &Default::default(),
                    130,
                    None,
                    None,
                    ChatTurnCode::default(),
                    ChatImages::default(),
                )
                .await;
                return;
            }
            self.finish_turn_empty(&turn).await;
            return;
        }

        if chat && c.run.workspace_volume.is_some() {
            // Started on the other backend: nothing of it is here to continue.
            let has = self
                .backend
                .has_workspace(&ctx.cancel, &ws_id(&c.run))
                .await;
            if matches!(has, Ok(false)) && self.restart_chat_segment(ctx, &c, &turn, 0, None).await
            {
                return;
            }
        }

        // Ticket/planning budgets accumulate harness time. Chat runtime is
        // per invocation, and long conversations have no cumulative turn
        // limit.
        let max_runtime = parse_duration(&c.spec.budget.max_runtime);
        let mut used = Duration::ZERO;
        if !chat {
            let act = match qr::run_active_seconds(&self.pool, c.run.id).await {
                Ok(act) => act,
                Err(err) => {
                    tracing::error!(run = %c.run.id, label = %c.label, turn = turn.seq, %err, "budget");
                    return;
                }
            };
            let mt = c.spec.budget.max_turns;
            if mt > 0 && i64::from(act.turns) > mt {
                self.finish_turn_empty(&turn).await;
                let msg = format!("Stopped: reached the {mt}-turn limit.");
                self.end(ctx, &c, "cancelled", &msg, VERB_RUN_CANCELLED)
                    .await;
                return;
            }
            used = Duration::try_from_secs_f64(act.seconds).unwrap_or_default();
            if !max_runtime.is_zero() && used >= max_runtime {
                self.finish_turn_empty(&turn).await;
                let msg = format!(
                    "Stopped: reached the {} runtime limit.",
                    c.spec.budget.max_runtime
                );
                self.end(ctx, &c, "cancelled", &msg, VERB_RUN_CANCELLED)
                    .await;
                return;
            }
        }
        // Go passes maxRuntime-used, negative without a limit; the
        // supervisor treats zero as none the same way.
        let remaining = max_runtime.saturating_sub(used);

        if c.run.purpose == PURPOSE_WORKFLOW
            && c.spec
                .harness_options
                .get(OPTION_IMAGE_ENGINE)
                .map(String::as_str)
                == Some(ENGINE_GEMINI)
        {
            self.run_workflow_gemini_image_step(ctx, &c, &turn).await;
            return;
        }

        // A plan step asked this run to continue in a fresh session: drop
        // the session before the usage baseline, so this turn is billed from
        // zero. It's recorded once the prompt is built
        // (take_plan_step_rollover), so a turn that stops before then rolls
        // over next time instead.
        let plan_rollover = c.run.rollover_requested;
        if plan_rollover {
            c.run.harness_session_id = None;
        }
        // Enforce local-only privacy locks before any harness selection or
        // cloud fallback.
        if chat && let Ok(Some(sess)) = qc::chat_session_for_run(&self.pool, Some(c.run.id)).await {
            let lm = LocalModels::new(self.pool.clone());
            if let Err(verr) = lm
                .validate_harness_for_scope(
                    c.run.workspace_id,
                    &c.spec.harness,
                    sess.space_id,
                    chat_speaker_id(&sess),
                    Some(sess.id),
                )
                .await
            {
                self.fail_chat(ctx, &c, &verr.to_string()).await;
                return;
            }
        }
        // Skip a harness another run already found exhausted instead of
        // burning a failing turn on it.
        let handoff = match self.select_harness(ctx, &mut c, &turn).await {
            Ok(h) => h,
            Err(err) => {
                tracing::warn!(run = %c.run.id, %err, "avoid limited harness");
                String::new()
            }
        };
        let mut baseline = Usage::default();
        if caps_of(&c.spec.harness).cumulative_session_usage
            && let Some(session) = c.run.harness_session_id.clone()
        {
            // CLIs with cumulative session usage report totals for the
            // whole session when resumed; the parser subtracts the previous
            // turn's totals.
            let turns = match qs::list_turns(&self.pool, c.run.id).await {
                Ok(t) => t,
                Err(err) => {
                    tracing::error!(run = %c.run.id, %err, "load usage baseline");
                    return;
                }
            };
            baseline =
                session_baseline(&turns, turn.seq, &c.spec.harness, &session).unwrap_or_default();
        }
        let h = match for_configured(&c.spec.harness, &self.cfg.model_prices, &baseline) {
            Ok(h) => h,
            Err(err) => {
                self.end(ctx, &c, "failed", &err.to_string(), VERB_RUN_FAILED)
                    .await;
                return;
            }
        };
        let mut plan = match self.plan_secrets(ctx, c.run.workspace_id, &c.spec).await {
            Ok(p) => p,
            Err(err) => {
                if chat {
                    self.fail_chat(ctx, &c, "Could not load chat credentials.")
                        .await;
                    return;
                }
                tracing::error!(run = %c.run.id, %err, "secrets");
                return;
            }
        };
        if chat {
            plan = match self.chat_secret_plan(plan, &c.spec) {
                Ok(p) => p,
                Err(err) => {
                    self.fail_chat(ctx, &c, &err.to_string()).await;
                    return;
                }
            };
        }
        let mut env = match self.secret_env(ctx, c.run.workspace_id, &plan).await {
            Ok(env) => env,
            Err(err) => {
                let msg = format!("Couldn't decrypt secrets: {err}");
                self.end(ctx, &c, "failed", &msg, VERB_RUN_FAILED).await;
                return;
            }
        };
        if chat
            && !allowed_scope(&c.spec, "repo:write")
            && let Err(err) = self.scrub_chat_git_env(&mut env, "")
        {
            self.fail_chat(ctx, &c, &err.to_string()).await;
            return;
        }
        if chat && let Err(err) = qr::fail_stale_chat_image_jobs(&self.pool, c.run.id).await {
            // A runner that died mid image step left its job running, which
            // would keep granting the step's allowances to this turn.
            tracing::warn!(run = %c.run.id, %err, "stale image jobs");
        }
        // A token for this turn only; revoked when the turn ends.
        let expires = Utc::now() + chrono::Duration::hours(24);
        let label = format!("run {} turn {}", short_id(c.run.id), turn.seq);
        let issued = async {
            let mut conn = self.pool.acquire().await.map_err(db)?;
            issue_token(
                &mut conn,
                c.agent.id,
                "run",
                &label,
                Some(c.run.id),
                None,
                Some(expires),
            )
            .await
        }
        .await;
        let (token, tok) = match issued {
            Ok(t) => t,
            Err(err) => {
                if chat {
                    self.fail_chat(ctx, &c, "Could not issue a chat turn token.")
                        .await;
                    return;
                }
                tracing::error!(run = %c.run.id, %err, "token");
                return;
            }
        };
        // Go's deferred calls: run once the turn is done, last first.
        let mut deferred = Vec::new();
        let p = Prepared {
            c,
            h,
            env,
            handoff,
            plan_rollover,
            remaining,
            claimed,
            queue_wait_ms,
            token,
            token_id: tok.id,
        };
        // Boxed: the turn's future is too large for a thread's stack.
        let keep_token = Box::pin(self.run_turn(ctx, &turn, p, &mut deferred)).await;
        run_deferred(deferred).await;
        if keep_token {
            // A parked warm session uses it: closing that revokes it.
            return;
        }
        let revoked = tokio::time::timeout(CONTROL_TIMEOUT, async {
            let mut conn = self.pool.acquire().await.map_err(db)?;
            revoke_token(&mut conn, tok.agent_id, tok.id).await
        })
        .await;
        if let Ok(Err(err)) = revoked {
            tracing::warn!(run = %turn.run_id, %err, "revoke turn token");
        }
    }

    /// The turn once its harness and token are ready. What Go defers goes on
    /// `deferred`. Returns whether a parked warm session took over the
    /// turn's token (Go's `keepToken`).
    async fn run_turn(
        self: &Arc<Self>,
        ctx: &Ctx,
        turn: &RunTurn,
        p: Prepared,
        deferred: &mut Vec<StopFn>,
    ) -> bool {
        let Prepared {
            mut c,
            h,
            mut env,
            handoff,
            plan_rollover,
            remaining,
            claimed,
            queue_wait_ms,
            token,
            token_id,
        } = p;
        let chat = is_chat_purpose(&c.run.purpose);
        let coding_chat = c.run.purpose == PURPOSE_CHAT && allowed_scope(&c.spec, "repo:write");
        let mut environment = None;
        if coding_chat
            && c.chat_repo_at_start
                .as_deref()
                .is_some_and(|r| !r.is_empty())
        {
            // A repository without a recipe yet gets one inferred from this
            // setup's output, so only a known recipe's services start
            // alongside it.
            let repo = self.test_env_repo(ctx, &c).await;
            if self.load_test_env(ctx, &c, &repo).await.1 {
                let te = self.start_turn_environment(ctx, &c, turn);
                deferred.push(te.stopper());
                environment = Some(te);
            }
            let Ok(script) = self.chat_setup_script(ctx, &c).await else {
                self.fail_chat(ctx, &c, "Could not prepare attached repositories.")
                    .await;
                return false;
            };
            let done = match self.chat_setup_credentials_done(&c) {
                Ok(d) => d,
                Err(err) => {
                    let msg = format!("Could not prepare attached repositories: {err}");
                    self.fail_chat(ctx, &c, &msg).await;
                    return false;
                }
            };
            let test_env = self
                .chat_test_environment_script(ctx, &c)
                .await
                .unwrap_or_default();
            let script = format!("{script}\n{done}{test_env}");
            let output = match self
                .run_script(ctx, c.run.id, "chat-repositories", &script, &env)
                .await
            {
                Ok(o) => o,
                Err(err) => {
                    let msg = format!("Could not prepare attached repositories: {err}");
                    self.fail_chat(ctx, &c, &msg).await;
                    return false;
                }
            };
            let (_, test_files) = take_test_files(&output);
            self.infer_test_env(ctx, &c, &repo, test_files.as_ref())
                .await;
            self.record_recovered_chat_checkpoints(ctx, c.run.id, &output)
                .await;
        }
        let mut ctx_files = Vec::new();
        let mut prompt = turn.input_message.clone();
        if !handoff.is_empty() {
            prompt = handoff.clone();
        }
        if plan_rollover {
            if handoff.is_empty() {
                prompt = plan_step_prompt(&prompt);
            }
            self.take_plan_step_rollover(ctx, &c).await;
        }
        // A zip's files: delivered, but not listed in ## Context.
        let mut unpacked_files = HashMap::new();
        if chat {
            // The files this turn's message attached, listed in its prompt.
            let Ok((ref_files, ref_prompt)) = self.chat_turn_context(ctx, &c.run, turn).await
            else {
                self.fail_chat(ctx, &c, "Could not load the message's attached context.")
                    .await;
                return false;
            };
            ctx_files.extend(ref_files);
            prompt.push_str(&ref_prompt);
            let (att_files, unpacked, att_prompt) =
                match self.chat_turn_attachments(ctx, turn).await {
                    Ok(r) => r,
                    Err(err) => {
                        tracing::warn!(run = %c.run.id, %err, "chat attachments");
                        self.fail_chat(ctx, &c, "Could not load the message's attached files.")
                            .await;
                        return false;
                    }
                };
            ctx_files.extend(att_files);
            unpacked_files = unpacked;
            prompt.push_str(&att_prompt);
            if let Some(rag) = self.chat_auto_rag_prompt(ctx, &c, turn).await {
                prompt.push_str(&rag);
            }
            if turn.trigger == TRIGGER_IMAGE_FOLLOWUP {
                // The images (and failures) the previous turn's
                // generate_image calls made.
                match self.image_followup(ctx, turn).await {
                    Ok((img_files, img_prompt)) => {
                        ctx_files.extend(img_files);
                        prompt.push_str(&img_prompt);
                    }
                    Err(err) => {
                        tracing::warn!(run = %c.run.id, %err, "image follow-up");
                        self.fail_chat(ctx, &c, "Could not load the generated images.")
                            .await;
                        return false;
                    }
                }
            }
        }
        // Reference images aren't context files: they stay out of the
        // AGENTS.md list.
        let mut files: HashMap<String, Vec<u8>> = HashMap::new();
        if chat && let Some((ref_files, ref_prompt)) = self.chat_turn_references(ctx, &c).await {
            // Automatic follow-ups can't make images, so they don't need
            // reference hints.
            if turn.trigger != TRIGGER_IMAGE_FOLLOWUP && turn.trigger != TRIGGER_PR_GATE_REMEDIATION
            {
                prompt.push_str(&ref_prompt);
            }
            files.extend(ref_files);
        }
        files.extend(unpacked_files);
        if chat {
            // The space's sources; its instructions list them, not
            // ## Context.
            match self.space_source_files(ctx, &c.run).await {
                Ok(space_files) => files.extend(space_files),
                Err(err) => {
                    tracing::warn!(run = %c.run.id, %err, "space sources");
                    self.fail_chat(ctx, &c, "Could not load the space's sources.")
                        .await;
                    return false;
                }
            }
        }
        let mut paths = Vec::with_capacity(ctx_files.len());
        for f in &ctx_files {
            paths.push(f.path.clone());
            files.insert(f.path.clone(), f.body.clone());
        }
        let session = c.run.harness_session_id.clone().unwrap_or_default();
        let mut input_images = Vec::new();
        let mut input_paths = Vec::new();
        if c.run.purpose == PURPOSE_WORKFLOW {
            match self.workflow_turn_images(ctx, &c).await {
                Ok((img_files, img_paths, inline)) => {
                    files.extend(img_files);
                    input_paths = img_paths;
                    input_images = inline;
                }
                Err(failure) => {
                    self.finish_turn_empty(turn).await;
                    self.end(ctx, &c, "failed", &failure.to_string(), VERB_RUN_FAILED)
                        .await;
                    return false;
                }
            }
        }
        let dir = child_dir(&c.run);
        let mut ws_dir = self.backend.workspace_dir(&ws_id(&c.run));
        if !dir.is_empty() {
            ws_dir = format!("{}/{dir}", ws_dir.trim_end_matches('/'));
        }
        let (section, skills) = match self.agents_section_with_pool(ctx, &c, &paths).await {
            Ok(r) => r,
            Err((fail_msg, err)) => {
                tracing::warn!(run = %c.run.id, %err, "agents section");
                self.fail_chat(ctx, &c, &fail_msg).await;
                return false;
            }
        };
        c.skill_reads = Some(Arc::new(SkillReadTracker::default()));
        // A chat's feature playbooks and learned active_skills reach the
        // harness for this turn only; the run's stored spec keeps the
        // persona's own.
        let mut turn_spec = c.spec.clone();
        if !skills.is_empty() {
            turn_spec.skills = merge_skills(&[&c.spec.skills, &skills]);
        }
        if c.spec.harness == HARNESS_LOCAL {
            self.finish_local_turn(
                ctx,
                &c,
                turn,
                &section,
                &prompt,
                &token,
                &env,
                remaining,
                claimed,
                queue_wait_ms,
            )
            .await;
            return false;
        }
        let warm_eligible = warm_session_eligible(self, &c, h.as_ref(), &turn_spec, &handoff, turn);
        let mut warm_fp = String::new();
        if warm_eligible {
            // Fingerprint before session_invocation adds per-turn token files
            // so identical consecutive turns reuse the parked harness process.
            warm_fp = warm_session_fingerprint(&turn_spec, &dir, &section, &files, &env);
        }
        let Some(sh) = h.as_session() else {
            self.end(
                ctx,
                &c,
                "failed",
                "harness does not support bidirectional sessions",
                VERB_RUN_FAILED,
            )
            .await;
            return false;
        };
        self.capture_pre_turn_checkpoint(ctx, &c, turn, &ws_dir)
            .await;
        let ws = Workspace {
            dependency_cache_dir: self.caps.dependency_cache_dir.clone(),
            dir: ws_dir,
            mcp_url: self.cfg.mcp_url.clone(),
            token: token.clone(),
            token_env: TOKEN_ENV.to_string(),
            container_sandbox: self.backend.isolates(),
            ..Workspace::default()
        };
        let h_turn = Turn {
            spec: turn_spec.clone(),
            prompt,
            session_id: session.clone(),
            images: input_paths,
            inline_images: input_images,
            ..Turn::default()
        };
        let inv = match sh.session_invocation(&ws, &h_turn) {
            Ok(inv) => inv,
            Err(err) => {
                self.end(ctx, &c, "failed", &err.to_string(), VERB_RUN_FAILED)
                    .await;
                return false;
            }
        };
        files.extend(inv.files);
        let (placed, exclude) = instruction_files(&c.spec.harness, &section);
        files.extend(placed);
        if !exclude.is_empty() {
            files
                .entry(SKILLS_EXCLUDE_FILE.to_string())
                .or_default()
                .extend(format!("{}\n", exclude.join("\n")).into_bytes());
        }
        env.extend(inv.env);
        // Only secrets and the token are scrubbed from events, not every env
        // value (the ticket key is in env too).
        let sensitive = match self.sensitive_env(&env) {
            Ok(s) => s,
            Err(err) => {
                self.end(ctx, &c, "failed", &err.to_string(), VERB_RUN_FAILED)
                    .await;
                return false;
            }
        };
        env.insert("VESPER_RUN_ID".into(), c.run.id.to_string());
        env.insert("VESPER_TICKET".into(), c.label.clone());
        if !chat || allowed_scope(&c.spec, "repo:write") {
            // After sensitive_env: the person's name and email aren't
            // secrets to scrub from the transcript.
            match self.run_commit_env(ctx, &c).await {
                Ok(ident) => env.extend(ident),
                Err(err) => {
                    if chat {
                        self.fail_chat(ctx, &c, "Could not load the chat's commit author.")
                            .await;
                    } else {
                        let msg = format!("Could not load the commit author: {err}");
                        self.end(ctx, &c, "failed", &msg, VERB_RUN_FAILED).await;
                    }
                    return false;
                }
            }
        }
        let mut argv = match self.turn_wrapper() {
            Ok(w) => w,
            Err(err) => {
                self.end(ctx, &c, "failed", &err.to_string(), VERB_RUN_FAILED)
                    .await;
                return false;
            }
        };
        argv.extend(inv.argv);

        // A coding chat's turn is reported as what changed since this
        // commit, remembered here rather than in a file the agent could edit.
        let mut code_base = None;
        let mut repository_bases = None;
        if coding_chat {
            code_base = self.workspace_base(ctx, &ws_id(&c.run)).await;
            repository_bases = self.chat_repository_bases(ctx, &c).await;
        }
        let environment = match environment {
            Some(te) => te,
            None => {
                let te = self.start_turn_environment(ctx, &c, turn);
                deferred.push(te.stopper());
                te
            }
        };
        c.turn_env = Some(Arc::clone(&environment));
        let mut networks = Vec::new();
        if let Some((gate_env, close_gate)) = self.gate_turn(ctx, &c, turn, &environment).await {
            deferred.push(close_gate);
            env.extend(gate_env);
        } else {
            let (nets, failure) = environment.wait(&mut env).await;
            networks = nets;
            if !failure.is_empty() {
                if ctx.is_cancelled() {
                    return false; // shutting down: the turn re-runs on the next runner start
                }
                if chat {
                    self.fail_chat(ctx, &c, &failure).await;
                    return false;
                }
                self.finish_turn_empty(turn).await;
                self.end(ctx, &c, "failed", &failure, VERB_RUN_FAILED).await;
                return false;
            }
        }
        networks.extend(self.turn_playground(ctx, &c, &env, &sensitive).await);
        let turn_env = if coding_chat {
            // Pushing waits for the person: the persona asks with
            // request_push.
            match self.without_push_credentials(&env) {
                Ok(e) => e,
                Err(err) => {
                    self.fail_chat(ctx, &c, &err.to_string()).await;
                    return false;
                }
            }
        } else {
            env.clone()
        };
        // Sessions report their id from a synchronous callback; the write
        // runs beside the turn with Go's control timeout.
        let on_session: StrCallback = {
            let r = Arc::clone(self);
            let run_id = c.run.id;
            let ctx = ctx.clone();
            Arc::new(move |s: &str| {
                let r = Arc::clone(&r);
                let ctx = ctx.clone();
                let s = s.to_string();
                tokio::spawn(async move {
                    let _ = control(&ctx, qr::set_run_session(&r.pool, run_id, Some(&s))).await;
                });
            })
        };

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
        if let Some(s) = c.streamer.clone() {
            deferred.push(StopFn::new(move || {
                Box::pin(async move { s.close() }) as BoxFuture<'static, ()>
            }));
        }
        // Set when the harness starts (again, when a dead warm session is
        // retried cold).
        let harness_start = Arc::new(Mutex::new(None::<Instant>));
        let on_text: StrCallback = {
            let first = Arc::clone(&first_text_ms);
            let started = Arc::clone(&harness_start);
            let streamer = c.streamer.clone();
            Arc::new(move |delta: &str| {
                if delta.is_empty() {
                    return;
                }
                let started = *started.lock().unwrap_or_else(|e| e.into_inner());
                let since = started.map_or(0, |t| millis(t.elapsed()));
                let _ = first.compare_exchange(-1, since, Ordering::SeqCst, Ordering::SeqCst);
                if let Some(s) = &streamer {
                    s.push(delta);
                }
            })
        };

        let stop_videos = if c.run.purpose == PURPOSE_CHAT {
            // A coding chat may render videos during the turn; their files
            // are copied while it works so the chat can follow along.
            self.start_video_sync(ctx, &c, &sensitive).await
        } else {
            StopFn::noop()
        };
        let (review_cache, stop_review) = self.watch_code_review(ctx, &c, &sensitive).await;
        let stop_subagents = if subagents_on(&turn_spec) {
            self.start_subagent_worker(ctx, &c, &ws, &turn_env, &sensitive, &networks, &dir)
                .await
        } else {
            StopFn::noop()
        };
        let stop_code_graph = self.start_code_graph_worker(ctx, &c, &turn_env, &dir).await;
        c.pr_gate_cache = Some(Arc::new(PrGateTier2Cache::default()));
        let stop_pr_gates = self.start_pr_gates_worker(ctx, &c, &dir).await;

        let policy = self.policy_check(&c);
        let mut warm_ran: Option<(Arc<dyn Process>, SessionOutcome, Instant, i64)> = None;
        if warm_eligible && let Some(reused) = self.warm_sessions.take(c.run.id, &warm_fp) {
            self.event(
                ctx,
                c.run.id,
                "lifecycle",
                json!({"state": "turn_started", "turn": turn.seq, "trigger": turn.trigger,
                    "harness": c.spec.harness, "resume": !session.is_empty(), "warm_session": true,
                    "instruction_bytes": section.len(), "skills": turn_spec.skills.len()}),
            )
            .await;
            let started = Instant::now();
            *harness_start.lock().unwrap_or_else(|e| e.into_inner()) = Some(started);
            let setup_ms = millis(started.duration_since(claimed));
            let (w_out, saw_activity) = Box::pin(self.run_warm_turn(
                ctx,
                &c,
                &reused,
                &h_turn,
                remaining,
                Some(Arc::clone(&policy)),
                Some(Arc::clone(&on_session)),
                Some(Arc::clone(&on_text)),
                true,
            ))
            .await;
            if w_out.err.is_some() && !saw_activity {
                // The parked process exited between turns before handling
                // this prompt; retry cold.
                reused.close().await;
            } else {
                let keep = w_out.err.is_none()
                    && !w_out.res.is_error
                    && !w_out.res.usage_limited
                    && reused.alive();
                warm_ran = Some((Arc::clone(&reused.proc), w_out, started, setup_ms));
                if keep {
                    self.warm_sessions
                        .put(Arc::clone(&reused), self.cfg.warm_session_ttl);
                } else {
                    reused.close().await;
                }
            }
        }

        let used_warm_session = warm_ran.is_some();
        let mut keep_token = false;
        let (proc, out, started, setup_ms) = match warm_ran {
            Some(ran) => ran,
            None => {
                // instruction_bytes and skills feed get_run's efficiency
                // summary: what each harness had to read before its first
                // tool call.
                self.event(
                    ctx,
                    c.run.id,
                    "lifecycle",
                    json!({"state": "turn_started", "turn": turn.seq, "trigger": turn.trigger,
                        "harness": c.spec.harness, "resume": !session.is_empty(), "warm_session": false,
                        "instruction_bytes": section.len(), "skills": turn_spec.skills.len()}),
                )
                .await;
                // A parked warm process must outlive this turn's context;
                // WarmSession::close owns cancelling it on eviction or
                // shutdown. Until then this guard cancels it when the turn
                // returns, as Go's deferred procCancel does.
                let mut proc_cancel = CancelOnDrop(None);
                let start_cancel = if warm_eligible {
                    let t = CancellationToken::new();
                    proc_cancel.0 = Some(t.clone());
                    t
                } else {
                    ctx.cancel.clone()
                };
                let spec = ExecSpec {
                    name: format!("vesper-turn-{}-{}", c.run.id, turn.seq),
                    argv,
                    env: turn_env,
                    dir: dir.clone(),
                    files,
                    networks,
                };
                let proc: Arc<dyn Process> = match self
                    .backend
                    .start(&start_cancel, &ws_id(&c.run), spec)
                    .await
                {
                    Ok(p) => Arc::from(p),
                    Err(err) => {
                        drop(proc_cancel);
                        stop_pr_gates.stop().await;
                        stop_code_graph.stop().await;
                        stop_subagents.stop().await;
                        stop_review.stop().await;
                        stop_videos.stop().await;
                        self.finish_turn_empty(turn).await;
                        let msg = format!("Couldn't start the harness: {err}");
                        self.end(ctx, &c, "failed", &msg, VERB_RUN_FAILED).await;
                        return false;
                    }
                };
                // The first turn delivers context files: each counts as one
                // read (§6.5).
                if turn.trigger == "start" || (chat && turn.seq == 1) {
                    self.record_context_reads(&c, turn, &ctx_files).await;
                }
                let started = Instant::now();
                *harness_start.lock().unwrap_or_else(|e| e.into_inner()) = Some(started);
                let setup_ms = millis(started.duration_since(claimed));
                let out = match h.as_persistent() {
                    Some(psh) if warm_eligible => {
                        let (out, kept) = Box::pin(self.open_warm_turn(
                            ctx,
                            &c,
                            psh,
                            Arc::clone(&proc),
                            &mut proc_cancel,
                            &ws,
                            &h_turn,
                            &sensitive,
                            remaining,
                            policy,
                            on_session,
                            on_text,
                            WarmIdentity {
                                fingerprint: warm_fp,
                                agent_id: c.agent.id,
                                token_id,
                            },
                        ))
                        .await;
                        keep_token = kept;
                        out
                    }
                    _ => {
                        Box::pin(self.run_session(
                            ctx,
                            &c,
                            sh,
                            Arc::clone(&proc),
                            &ws,
                            &h_turn,
                            &sensitive,
                            remaining,
                            Some(policy),
                            Some(on_session),
                            Some(on_text),
                            true,
                        ))
                        .await
                    }
                };
                drop(proc_cancel);
                (proc, out, started, setup_ms)
            }
        };
        let mut res = out.res;
        let raw = out.raw;
        let code = out.code;
        let wait_err = out.err;
        // Flush any buffered deltas and send the terminal done frame before
        // post-turn work commits chat.updated, so clients never receive a
        // late done frame after they already reconciled the finished turn.
        if let Some(s) = &c.streamer {
            s.close();
        }
        stop_pr_gates.stop().await;
        stop_code_graph.stop().await;
        stop_subagents.stop().await;
        stop_review.stop().await;
        let harness_dur = started.elapsed();
        self.add_timing(c.run.id, Duration::ZERO, harness_dur).await;
        if chat {
            let total_ms = (Utc::now() - turn.started_at).num_milliseconds().max(0);
            let effort = c
                .spec
                .harness_options
                .get("effort")
                .cloned()
                .unwrap_or_default();
            let ft_ms = first_text_ms.load(Ordering::SeqCst);
            let harness_ms = millis(harness_dur);
            tracing::info!(run = %c.run.id, turn = turn.seq, harness = %c.spec.harness,
                model = %c.spec.model, effort = %effort, resume = !session.is_empty(),
                warm_session = used_warm_session, queue_wait_ms, setup_ms, first_text_ms = ft_ms, harness_ms,
                total_ms, "chat_turn_timing");
            self.event(
                ctx,
                c.run.id,
                "lifecycle",
                json!({
                    "state": "turn_timing",
                    "turn": turn.seq,
                    "harness": c.spec.harness,
                    "model": c.spec.model,
                    "effort": effort,
                    "resume": !session.is_empty(),
                    "warm_session": used_warm_session,
                    "queue_wait_ms": queue_wait_ms,
                    "setup_ms": setup_ms,
                    "first_text_ms": ft_ms,
                    "harness_ms": harness_ms,
                    "total_ms": total_ms,
                }),
            )
            .await;
        }
        self.learn_test_env(ctx, &c, proc.as_ref()).await;
        self.flush_skill_usage(ctx, &c).await;
        stop_videos.stop().await;
        // Some CLI failures only reach stderr, without a JSON error event.
        let raw_text = String::from_utf8_lossy(&raw).into_owned();
        let mut limit_msg = format!("{} {}", res.error, res.final_text);
        if code != 0 && !res.usage_limited {
            for line in raw_text.split('\n') {
                if let Some(l) = line.strip_prefix("[stderr] ")
                    && usage_limit(line)
                {
                    res.usage_limited = true;
                    limit_msg = l.to_string();
                    break;
                }
            }
        }
        if res.usage_limited {
            self.mark_provider_limited(ctx, &c, &limit_msg).await;
        }
        self.record_usage(ctx, &c, &res.rate_limits).await;
        if code != 0 && res.error.is_empty() && chat {
            // A session the CLI can't resume is reported on stderr only.
            for line in raw_text.split('\n') {
                if let Some(l) = line.strip_prefix("[stderr] ")
                    && session_gone(line)
                {
                    res.error = l.to_string();
                    break;
                }
            }
        }
        let log_key = self.save_log(c.run.id, turn.seq, raw).await;
        if chat {
            if !ctx.is_cancelled() {
                if !session.is_empty()
                    && (code != 0 || res.is_error)
                    && session_gone(&res.error)
                    && self
                        .restart_chat_segment(ctx, &c, turn, code, log_key.as_deref())
                        .await
                {
                    return keep_token;
                }
                let mut images = ChatImages::default();
                if !caps_of(&c.spec.harness).chat_inline_image_gen
                    && wait_err.is_none()
                    && code == 0
                    && !res.is_error
                    && !res.usage_limited
                {
                    images = self.run_chat_image_jobs(ctx, &c, turn, &token).await;
                }
                if ctx.is_cancelled() {
                    return keep_token; // shutting down: the turn re-runs on the next runner start
                }
                let changes = self
                    .chat_repository_code_changes(
                        ctx,
                        &c,
                        repository_bases.as_ref(),
                        code_base.as_deref(),
                        &sensitive,
                        &res,
                        code,
                        wait_err.as_deref(),
                    )
                    .await;
                let mut staged_pushes = Vec::new();
                if allowed_scope(&c.spec, "repo:write") {
                    match self
                        .consecutive_pr_gate_remediations(ctx, c.run.id, turn.seq)
                        .await
                    {
                        Ok(n) => c.remediation_attempt = n,
                        Err(err) => {
                            tracing::warn!(run = %c.run.id, %err, "count pr gate remediations")
                        }
                    }
                    self.save_code_reviews(ctx, &c, &sensitive, false, review_cache.as_deref())
                        .await;
                    staged_pushes = self.stage_push_requests(ctx, &c).await;
                }
                let work = ChatTurnCode {
                    changes,
                    repository_branches: self.chat_repository_branches(ctx, &c).await,
                    staged_pushes,
                    ..ChatTurnCode::default()
                };
                self.finish_chat_turn(
                    ctx,
                    &c,
                    turn,
                    &res,
                    code,
                    wait_err.as_deref(),
                    log_key.as_deref(),
                    work,
                    images,
                )
                .await;
            }
            return keep_token;
        }
        if ctx.is_cancelled() {
            // Shutting down killed the harness: leave the turn claimed so
            // the next runner's recover re-runs it. Finishing it here would
            // strand the run.
            return keep_token;
        }
        let usage = serde_json::to_value(&res.usage).unwrap_or_else(|_| json!({}));
        if let Err(err) =
            qr::finish_turn(&self.pool, turn.id, Some(code), log_key.as_deref(), &usage).await
        {
            tracing::error!(run = %c.run.id, %err, "finish turn");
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
                tracing::error!(run = %c.run.id, %err, "record usage");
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
            return keep_token; // shut down after the turn finished: recover's resume_stranded continues the run
        }
        if c.run.purpose == PURPOSE_WORKFLOW
            && c.spec
                .harness_options
                .get(OPTION_IMAGE_GENERATION)
                .map(String::as_str)
                == Some("true")
            && let Err(failure) = self
                .finish_workflow_image_step(ctx, &c, &res, code, wait_err.as_deref(), &sensitive)
                .await
        {
            self.end(ctx, &c, "failed", &failure.to_string(), VERB_RUN_FAILED)
                .await;
            return keep_token;
        }
        self.after_turn(ctx, c.run.id, &res, &limit_msg, code, wait_err.as_deref())
            .await;
        keep_token
    }
}

/// Cancels a warm-eligible process's own context when dropped, unless a
/// parked session took it over (Go's deferred `procCancel`).
struct CancelOnDrop(Option<CancellationToken>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(t) = self.0.take() {
            t.cancel();
        }
    }
}

/// What a warm session opened for this turn is parked under.
struct WarmIdentity {
    fingerprint: String,
    agent_id: Uuid,
    token_id: Uuid,
}

impl Runner {
    /// Opens a persistent session on a freshly started process and runs the
    /// turn on it, parking it afterwards when it's healthy (Go's
    /// `PersistentSessionHarness` branch of `runTurn`). Returns the turn's
    /// outcome and whether the parked (or closed) session now owns the
    /// turn's token.
    #[allow(clippy::too_many_arguments)]
    async fn open_warm_turn(
        self: &Arc<Self>,
        ctx: &Ctx,
        c: &RunCtx,
        psh: &dyn PersistentSessionHarness,
        proc: Arc<dyn Process>,
        proc_cancel: &mut CancelOnDrop,
        ws: &Workspace,
        h_turn: &Turn,
        sensitive: &HashMap<String, String>,
        remaining: Duration,
        policy: PolicyFn,
        on_session: StrCallback,
        on_text: StrCallback,
        id: WarmIdentity,
    ) -> (SessionOutcome, bool) {
        // stderr is read from the start (see StderrTail), and the handshake
        // is supervised like a turn: stopping the chat, the runtime limit or
        // shutdown kills a harness that never finishes starting.
        let stderr = drain_stderr(proc.as_ref());
        let init_raw = Arc::new(Mutex::new(Vec::<u8>::new()));
        let sup = self.supervise(ctx, c, Arc::clone(&proc), remaining, None, None);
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
        let callbacks = SessionCallbacks {
            on_session: Some(Arc::clone(&on_session)),
            on_raw: Some({
                let init_raw = Arc::clone(&init_raw);
                Arc::new(move |line: &[u8]| {
                    let mut b = init_raw.lock().unwrap_or_else(|e| e.into_inner());
                    if b.len() < 1 << 20 {
                        b.extend_from_slice(line);
                        b.push(b'\n');
                    }
                })
            }),
            ..SessionCallbacks::default()
        };
        let opened = psh
            .open_session(ctx.cancel.clone(), io, ws, h_turn, callbacks)
            .await;
        let _ = sup.stop().await;
        let sess = match opened {
            Ok(sess) => sess,
            Err(open_err) => {
                let _ = proc.kill();
                if let Some(t) = proc_cancel.0.take() {
                    t.cancel();
                }
                let mut code = proc.wait().await.unwrap_or(1);
                stderr.wait(Duration::from_secs(2)).await;
                proc.close();
                if code == 0 {
                    code = 1;
                }
                let stderr_bytes = stderr.take();
                let mut raw =
                    std::mem::take(&mut *init_raw.lock().unwrap_or_else(|e| e.into_inner()));
                raw.extend_from_slice(&stderr_bytes);
                let res = TurnResult {
                    error: harness_start_failure(&c.spec.harness, &stderr_bytes, sensitive),
                    ..TurnResult::default()
                };
                if !ctx.is_cancelled() {
                    tracing::warn!(run = %c.run.id, harness = %c.spec.harness, exit_code = code,
                        err = %open_err, stderr = %redact(&tail_string(&stderr_bytes, 4 << 10), sensitive),
                        "harness session did not start");
                }
                let out = SessionOutcome {
                    res,
                    raw,
                    code,
                    err: Some(open_err.to_string()),
                };
                return (out, false);
            }
        };
        let warm = WarmSession::new(
            c.run.id,
            id.fingerprint,
            Arc::clone(&proc),
            proc_cancel.0.take(),
            sess,
            Some(stderr),
            id.agent_id,
            id.token_id,
            sensitive.clone(),
            Some(self.revoke_token_fn()),
        );
        let (out, _) = self
            .run_warm_turn(
                ctx,
                c,
                &warm,
                h_turn,
                remaining,
                Some(policy),
                Some(on_session),
                Some(on_text),
                true,
            )
            .await;
        if out.err.is_none() && !out.res.is_error && !out.res.usage_limited && warm.alive() {
            self.warm_sessions.put(warm, self.cfg.warm_session_ttl);
        } else {
            warm.close().await;
        }
        (out, true)
    }
}

impl Runner {
    /// Records each delivered context file that came from a page as one read
    /// by the run's agent (Go's `artifacts.RecordRead` loop in `runTurn`).
    /// A chat's delivered context sits just before the turn, so it isn't
    /// cited as something the assistant looked up (see `runs.ChatCitations`).
    /// Like Go, a page that can't be read or recorded is skipped.
    pub(super) async fn record_context_reads(
        &self,
        c: &RunCtx,
        turn: &RunTurn,
        files: &[ContextFile],
    ) {
        let at = if is_chat_purpose(&c.run.purpose) {
            turn.started_at - chrono::Duration::milliseconds(1)
        } else {
            Utc::now()
        };
        let viewer = crate::pageview::from().user_id;
        for f in files.iter().filter(|f| !f.artifact_id.is_nil()) {
            let artifact =
                qa::get_artifact(&self.pool, f.artifact_id, c.run.workspace_id, viewer).await;
            let Ok(Some(artifact)) = artifact else {
                continue;
            };
            let Some(version) = artifact.current_version_id else {
                continue;
            };
            if let Err(err) = qa::insert_artifact_read(
                &self.pool,
                version,
                None,
                c.agent.id,
                Some(c.run.id),
                Some(at),
            )
            .await
            {
                tracing::debug!(run = %c.run.id, artifact = %artifact.id, %err, "record context read");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    fn turn(seq: i32, usage: Value) -> RunTurn {
        RunTurn {
            id: uuid::Uuid::nil(),
            run_id: uuid::Uuid::nil(),
            seq,
            trigger: String::new(),
            input_message: String::new(),
            started_at: Utc::now(),
            ended_at: None,
            exit_code: None,
            status: String::new(),
            process_started_at: None,
            log_key: None,
            usage,
            effort: None,
            effort_level: None,
            effort_reasons: Vec::new(),
            execution_token: None,
            execution_expires_at: None,
            spoken: false,
        }
    }

    #[test]
    fn session_baseline_takes_the_latest_matching_turn() {
        let turns = vec![
            turn(
                1,
                json!({"session_id": "s", "session_input_tokens": 10, "cache_reported_input_tokens": 0}),
            ),
            turn(
                2,
                json!({"session_id": "s", "session_input_tokens": 20, "cache_reported_input_tokens": 0}),
            ),
            turn(3, json!({"session_id": "s", "session_input_tokens": 30})),
        ];
        let got = session_baseline(&turns, 3, HARNESS_CODEX, "s").unwrap();
        assert_eq!(got.session_input_tokens, 20);
        assert!(!got.session_cache_known);
        // A legacy row without cache_reported_input_tokens knew its cache.
        let got = session_baseline(&turns, 4, HARNESS_CODEX, "s").unwrap();
        assert!(got.session_cache_known);
        assert!(session_baseline(&turns, 1, HARNESS_CODEX, "s").is_none());
    }

    #[test]
    fn session_baseline_reads_legacy_rows() {
        let codex = vec![turn(
            1,
            json!({"input_tokens": 5, "output_tokens": 2, "cached_tokens": 1}),
        )];
        let got = session_baseline(&codex, 2, HARNESS_CODEX, "new").unwrap();
        assert_eq!(
            (
                got.session_id.as_str(),
                got.session_input_tokens,
                got.session_output_tokens
            ),
            ("new", 5, 2)
        );
        assert!(got.session_cache_known);
        assert!(session_baseline(&codex, 2, HARNESS_CLAUDE_CODE, "new").is_none());
        let claude = vec![turn(1, json!({"cost_usd": 0.5, "cost_source": "harness"}))];
        let got = session_baseline(&claude, 2, HARNESS_CLAUDE_CODE, "new").unwrap();
        assert_eq!(got.session_cost_usd, 0.5);
        assert!(session_baseline(&[turn(1, Value::Null)], 2, HARNESS_CODEX, "").is_none());
    }
}
